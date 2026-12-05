use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, locale_of, tr,
    ui::{kv_section, notice_card, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HostBridge,
    HostEffect, IconToken, ImageFormatKind, Justify, ListItem, Locale, MediaSource, PageFitMode,
    PageFlowItem, PluginView, RenderContext, SidebarSlot, StatusItem, SurfaceStyle, TabItem,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::{
        BlendMode, ClipPath, Context as InterpContext, Device, DrawMode, DrawProps, Image,
        ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask, font::GlyphRun,
        hayro_cmap::BfString, interpret_page,
    },
    hayro_syntax::{
        Pdf,
        object::{Array, Dict, Name, ObjRef, Object, String as PdfString},
        page::Page,
    },
    kurbo::{Affine, BezPath, Rect},
    render,
    vello_cpu::color::palette::css::WHITE,
};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};
use serde::{Deserialize, Serialize};

const MAX_PDF_BYTES: u64 = 128 * 1024 * 1024;
const WINDOW_PAGES: usize = 16;
const TARGET_MAX_EDGE_PX: f32 = 1680.0;
const MAX_OUTLINE_ITEMS: usize = 300;
const MAX_PAGE_TEXT_CHARS: usize = 16_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfSession {
    #[serde(default = "default_nav_tab")]
    pub nav_tab: String,
    /// 0-based page window index (`window_idx * WINDOW_PAGES` is the first rendered 0-based page).
    #[serde(default)]
    pub window_idx: usize,
}

fn default_nav_tab() -> String {
    "thumbs".to_string()
}

impl Default for PdfSession {
    fn default() -> Self {
        Self {
            nav_tab: default_nav_tab(),
            window_idx: 0,
        }
    }
}

struct PdfOutlineItem {
    title: String,
    page_number: usize,
    level: u8,
}

struct PdfPagePreview {
    page_number: usize,
    width: u32,
    height: u32,
    png_bytes: Vec<u8>,
    extracted_text: String,
}

pub fn dispatch_pdf(
    _probe: &FileProbe,
    session: &mut PdfSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "nav_tab" => {
            if let Some(tab) = payload {
                session.nav_tab = tab.to_string();
            }
        }
        "window" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.window_idx = idx;
            }
        }
        "jump_page" => {
            if let Some(page_num) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.window_idx = page_num.saturating_sub(1) / WINDOW_PAGES;
            }
        }
        other => bail!("unknown pdf event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
}

fn format_page_caption(locale: Locale, num: usize, total: usize) -> String {
    match locale {
        Locale::ZhCn => format!("第 {num} / {total} 页"),
        Locale::ZhTw => format!("第 {num} / {total} 頁"),
        Locale::Ja => format!("{num} / {total} ページ"),
        Locale::En => format!("Page {num} / {total}"),
    }
}

fn format_page_count(locale: Locale, total: usize) -> String {
    match locale {
        Locale::ZhCn => format!("{total} 页"),
        Locale::ZhTw => format!("{total} 頁"),
        Locale::Ja => format!("{total} ページ"),
        Locale::En => format!("{total} {}", if total == 1 { "page" } else { "pages" }),
    }
}

pub fn open_pdf(
    probe: &FileProbe,
    session: &PdfSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("pdf plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("PDF decode cancelled");
    }
    let locale = locale_of(ctx);

    if probe.file_size > MAX_PDF_BYTES {
        let lim = format_bytes(MAX_PDF_BYTES);
        let notice = match locale {
            Locale::ZhCn => format!("PDF 超出 {lim} 即时预览上限 — 按 Enter 使用默认阅读器打开。"),
            Locale::ZhTw => format!("PDF 超出 {lim} 即時預覽上限 — 按 Enter 使用預設閱讀器開啟。"),
            Locale::Ja => format!(
                "PDF が即時プレビューの上限 {lim} を超えています — Enter で既定のアプリで開きます。"
            ),
            Locale::En => format!(
                "PDF exceeds {lim} instant-preview limit — press Enter to open in your default PDF reader."
            ),
        };
        let body = notice_card(IconToken::File, &probe.file_name, notice, UiTone::Warning);
        let mut view = PluginView::new("dev.glimpse.pdf", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::File);
        view.subtitle = Some(format!("PDF · {}", format_bytes(probe.file_size)));
        return Ok(view);
    }

    let bytes = fs::read(&probe.path)
        .with_context(|| format!("failed to read PDF: {}", probe.path.display()))?;
    let looks_encrypted = bytes.windows(8).any(|w| w == b"/Encrypt");
    let pdf = match Pdf::new(Arc::new(bytes)) {
        Ok(pdf) => pdf,
        Err(err) => {
            let err_msg = format!("{err:?}");
            if looks_encrypted || err_msg.to_ascii_lowercase().contains("decrypt") {
                let body = notice_card(
                    IconToken::Info,
                    tr(
                        locale,
                        "此 PDF 已加密保护",
                        "此 PDF 已加密保護",
                        "この PDF はパスワード保護されています",
                        "This PDF is password-protected",
                    ),
                    tr(
                        locale,
                        "纯 Rust 预览器暂不支持解密受密码保护的 PDF，请按 Enter 使用默认 PDF 阅读器输入密码打开。",
                        "純 Rust 預覽器暫不支援解密受密碼保護的 PDF，請按 Enter 使用預設 PDF 閱讀器輸入密碼開啟。",
                        "暗号化された PDF は直接描画できません。Enter キーで既定の PDF リーダーから開いてください。",
                        "Encrypted PDFs require a password to unlock. Press Enter to open in your default PDF reader.",
                    ),
                    UiTone::Warning,
                );
                let mut view = PluginView::new("dev.glimpse.pdf", probe.file_name.clone(), body);
                view.title_icon = Some(IconToken::File);
                view.subtitle = Some(format!(
                    "PDF · {} · {}",
                    common_str(locale, CommonKey::Encrypted),
                    format_bytes(probe.file_size)
                ));
                return Ok(view);
            }
            bail!("failed to parse PDF: {err_msg}");
        }
    };

    let outlines = extract_pdf_outlines(&pdf);
    let all_pages = pdf.pages();
    let page_count = all_pages.len();
    let total_windows = page_count.div_ceil(WINDOW_PAGES).max(1);
    let window_idx = session.window_idx.min(total_windows - 1);
    let win_start = window_idx * WINDOW_PAGES;
    let win_end = (win_start + WINDOW_PAGES).min(page_count);
    let render_count = win_end.saturating_sub(win_start);

    let cache = RenderCache::new();
    let interp_cache = InterpreterCache::new();
    let interp_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    let mut pages = Vec::with_capacity(render_count);
    let mut window_text = String::new();
    for offset in 0..render_count {
        if cancel.is_cancelled() {
            bail!("PDF page rendering cancelled");
        }
        let abs_idx = win_start + offset;
        let page = &all_pages[abs_idx];
        let (raw_w, raw_h) = page.render_dimensions();
        let max_dim = raw_w.max(raw_h).max(1.0);
        let scale = (TARGET_MAX_EDGE_PX / max_dim).clamp(1.0, 2.25);
        let pixmap_settings = PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        };

        let pixmap = render(
            page,
            &cache,
            &interp_settings,
            &render_settings,
            &pixmap_settings,
        );
        let width = u32::from(pixmap.width());
        let height = u32::from(pixmap.height());

        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(&mut png_bytes);
        encoder
            .write_image(
                pixmap.data_as_u8_slice(),
                width,
                height,
                ColorType::Rgba8.into(),
            )
            .context("failed to encode rendered PDF page as PNG")?;

        let extracted_text = extract_page_text(page, pdf.xref(), &interp_cache, &interp_settings);
        if !extracted_text.is_empty() {
            if !window_text.is_empty() {
                window_text.push_str("\n\n");
            }
            window_text.push_str(&extracted_text);
        }

        pages.push(PdfPagePreview {
            page_number: abs_idx + 1,
            width,
            height,
            png_bytes,
            extracted_text,
        });
    }

    let first_dims = pages.first().map(|p| (p.width, p.height));
    let mut blobs = HashMap::with_capacity(pages.len());
    let mut page_flow_items = Vec::with_capacity(pages.len());
    let mut thumb_items = Vec::with_capacity(pages.len());

    for (local_idx, page) in pages.into_iter().enumerate() {
        let blob_id = format!("page_{}", page.page_number);
        blobs.insert(blob_id.clone(), page.png_bytes);
        let caption = format_page_caption(locale, page.page_number, page_count);
        let searchable_text = if page.extracted_text.is_empty() {
            caption.clone()
        } else {
            format!("{caption}\n{}", page.extracted_text)
        };

        page_flow_items.push(PageFlowItem {
            id: format!("pdf-page-{}", page.page_number),
            source: MediaSource::Blob {
                blob_id: blob_id.clone(),
                format: ImageFormatKind::Png,
            },
            width: page.width,
            height: page.height,
            label: Some(caption),
            searchable_text,
        });

        thumb_items.push(ListItem {
            id: format!("pdf-thumb-{}", page.page_number),
            depth: 0,
            selected: false,
            searchable_text: format!("Page {}", page.page_number),
            on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                list_id: "pdf-pages".to_string(),
                index: local_idx,
            })),
            content: UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 4.0,
                align: Align::Center,
                justify: Justify::Center,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: true,
                max_width: None,
                children: vec![
                    UiNode::MediaStage {
                        id: format!("pdf-th-{}", page.page_number),
                        source: MediaSource::Blob {
                            blob_id,
                            format: ImageFormatKind::Png,
                        },
                        width: Some(page.width),
                        height: Some(page.height),
                        interactive: false,
                        max_height: Some(124.0),
                        caption: None,
                        on_click: None,
                    },
                    UiNode::Text {
                        text: format!("{}", page.page_number),
                        size: TextSize::Xs,
                        weight: TextWeight::Medium,
                        tone: UiTone::Muted,
                        monospace: true,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            },
        });
    }

    let body = UiNode::PageFlow {
        id: "pdf-pages".to_string(),
        pages: page_flow_items,
        default_fit: PageFitMode::Auto,
        sync_thumb_list_id: (render_count > 1).then(|| "pdf-thumbs-list".to_string()),
        empty_message: Some(
            tr(
                locale,
                "此 PDF 没有可渲染的页面",
                "此 PDF 沒有可渲染的頁面",
                "レンダリング可能なページがありません",
                "PDF contains no renderable pages",
            )
            .to_string(),
        ),
    };

    let thumbs_list = UiNode::VirtualList {
        id: "pdf-thumbs-list".to_string(),
        items: thumb_items,
        fixed_item_height: None,
        empty_message: Some(tr(locale, "无页面", "無頁面", "ページなし", "No pages").to_string()),
        max_content_width: None,
        padding_x: Some(8.0),
        padding_y: Some(8.0),
        item_gap: Some(8.0),
    };

    let sidebar_body = if outlines.is_empty() {
        thumbs_list
    } else {
        let outline_items: Vec<ListItem> = outlines
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let target_zero = item.page_number.saturating_sub(1);
                let action = if target_zero >= win_start && target_zero < win_end {
                    EventTarget::host(HostEffect::ScrollListTo {
                        list_id: "pdf-pages".to_string(),
                        index: target_zero - win_start,
                    })
                } else {
                    EventTarget::plugin_with("jump_page", item.page_number.to_string())
                };
                ListItem {
                    id: format!("pdf-bm-{i}"),
                    depth: item.level.min(5),
                    selected: false,
                    searchable_text: item.title.clone(),
                    on_click: Some(action),
                    content: UiNode::Stack {
                        direction: Direction::Row,
                        gap: 6.0,
                        padding: 2.0,
                        align: Align::Center,
                        justify: Justify::Between,
                        surface: SurfaceStyle::None,
                        border: false,
                        rounded: false,
                        fill: true,
                        max_width: None,
                        children: vec![
                            UiNode::Text {
                                text: item.title.clone(),
                                size: TextSize::Xs,
                                weight: TextWeight::Normal,
                                tone: UiTone::Default,
                                monospace: false,
                                font_family: None,
                                selectable: false,
                                truncate: true,
                            },
                            UiNode::Text {
                                text: format!("p.{}", item.page_number),
                                size: TextSize::Xs,
                                weight: TextWeight::Normal,
                                tone: UiTone::Muted,
                                monospace: true,
                                font_family: None,
                                selectable: false,
                                truncate: true,
                            },
                        ],
                    },
                }
            })
            .collect();

        let outline_list = UiNode::VirtualList {
            id: "pdf-outline-list".to_string(),
            items: outline_items,
            fixed_item_height: Some(28.0),
            empty_message: Some(
                tr(locale, "无书签", "無書籤", "しおりなし", "No bookmarks").to_string(),
            ),
            max_content_width: None,
            padding_x: Some(8.0),
            padding_y: Some(6.0),
            item_gap: Some(1.0),
        };

        let active_tab = if session.nav_tab == "outline" {
            "outline"
        } else {
            "thumbs"
        };
        UiNode::Tabs {
            id: "pdf-nav-tabs".to_string(),
            active: active_tab.to_string(),
            tabs: vec![
                TabItem {
                    id: "thumbs".to_string(),
                    label: tr(locale, "页面", "頁面", "ページ", "Pages").to_string(),
                    icon: Some(IconToken::LayoutGrid),
                    on_select: Some(EventTarget::plugin_with("nav_tab", "thumbs")),
                    body: thumbs_list,
                },
                TabItem {
                    id: "outline".to_string(),
                    label: tr(locale, "目录", "目錄", "目次", "Outline").to_string(),
                    icon: Some(IconToken::TableOfContents),
                    on_select: Some(EventTarget::plugin_with("nav_tab", "outline")),
                    body: outline_list,
                },
            ],
        }
    };

    let pages_label = format_page_count(locale, page_count);
    let subtitle = format!("PDF · {pages_label} · {}", format_bytes(probe.file_size));

    let mut view = PluginView::new("dev.glimpse.pdf", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(subtitle);
    view.session_state = serde_json::to_string(&PdfSession {
        nav_tab: session.nav_tab.clone(),
        window_idx,
    })
    .ok();
    view.blobs = blobs;
    if render_count > 0 {
        view.default_copy = Some(DefaultCopy::BlobImage {
            blob_id: format!("page_{}", win_start + 1),
            format: ImageFormatKind::Png,
        });
    }
    if render_count > 1 || !outlines.is_empty() {
        view.left_sidebar = Some(SidebarSlot {
            id: "pdf-nav".to_string(),
            title: Some(
                tr(
                    locale,
                    "PDF 导航",
                    "PDF 導覽",
                    "PDF ナビゲーション",
                    "PDF Navigation",
                )
                .to_string(),
            ),
            default_width: 172.0,
            min_width: 136.0,
            max_width: 280.0,
            default_open: true,
            body: Box::new(sidebar_body),
        });
    }

    if total_windows > 1 {
        view.header_items.push(pagination_header_stepper(
            "pdf-window",
            window_idx,
            total_windows,
            format!("{}–{} / {}", win_start + 1, win_end, page_count),
            "window",
            Some(
                tr(
                    locale,
                    "每段 16 页懒加载翻段",
                    "每段 16 頁懶載入翻段",
                    "16 ページ単位の遅延読み込み",
                    "Lazy-load 16-page window",
                )
                .to_string(),
            ),
        ));
    }

    if !window_text.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "pdf-copy-text".to_string(),
            icon: Some(IconToken::Copy),
            custom_svg: None,
            label: Some(common_str(locale, CommonKey::CopyText).to_string()),
            tooltip: Some(
                tr(
                    locale,
                    "复制当前页段正文文本",
                    "複製目前頁段正文文字",
                    "現在のページのテキストをコピー",
                    "Copy extracted text from current pages",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::CopyText {
                text: window_text,
                toast: Some(common_str(locale, CommonKey::Copied).to_string()),
            }),
        });
    }

    if render_count > 1 {
        view.header_items.push(HeaderItem::Button {
            id: "pdf-dual-page".to_string(),
            icon: Some(IconToken::Columns2),
            custom_svg: None,
            label: None,
            tooltip: Some(
                tr(
                    locale,
                    "切换单页 / 双页并排阅读",
                    "切換單頁 / 雙頁並排閱讀",
                    "単ページ / 見開き表示を切替",
                    "Toggle Single / Dual-Page Spread",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::PageFlowToggleDualPage {
                flow_id: "pdf-pages".to_string(),
            }),
        });
    }

    view.header_items.push(HeaderItem::Button {
        id: "pdf-fit-width".to_string(),
        icon: Some(IconToken::ArrowLeftRight),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "适合宽度",
                "適合寬度",
                "幅に合わせる",
                "Fit to width",
            )
            .to_string(),
        ),
        active: render_count > 1,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::PageFlowSetFit {
            flow_id: "pdf-pages".to_string(),
            mode: PageFitMode::FitWidth,
        }),
    });
    view.header_items.push(HeaderItem::Button {
        id: "pdf-fit-page".to_string(),
        icon: Some(IconToken::Maximize),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "适合页面",
                "適合頁面",
                "ページ全体を表示",
                "Fit whole page",
            )
            .to_string(),
        ),
        active: render_count <= 1,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::PageFlowSetFit {
            flow_id: "pdf-pages".to_string(),
            mode: PageFitMode::FitPage,
        }),
    });
    view.header_items.push(HeaderItem::Stepper {
        id: "pdf-zoom".to_string(),
        label: "100%".to_string(),
        tooltip: Some(
            tr(
                locale,
                "重置缩放 (Ctrl+0)",
                "重設縮放 (Ctrl+0)",
                "倍率をリセット (Ctrl+0)",
                "Reset zoom (Ctrl+0)",
            )
            .to_string(),
        ),
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: "pdf-pages".to_string(),
            delta: -1,
        }),
        on_reset: Some(EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: "pdf-pages".to_string(),
            delta: 0,
        })),
        on_inc: EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: "pdf-pages".to_string(),
            delta: 1,
        }),
    });

    let mut pages_st = StatusItem::left("pdf-pages", pages_label);
    pages_st.priority = 10;
    view.status_items.push(pages_st);
    if total_windows > 1 {
        let mut win_st = StatusItem::left(
            "pdf-win",
            format!("p.{}–{} / {}", win_start + 1, win_end, page_count),
        );
        win_st.priority = 20;
        view.status_items.push(win_st);
    }

    let pdf_doc = tr(
        locale,
        "PDF 文档",
        "PDF 文件",
        "PDF ドキュメント",
        "PDF Document",
    );
    let mut fields = vec![
        (common_str(locale, CommonKey::Format), pdf_doc.to_string()),
        (common_str(locale, CommonKey::Pages), page_count.to_string()),
        (
            common_str(locale, CommonKey::FileSize),
            format_bytes(probe.file_size),
        ),
    ];
    if !outlines.is_empty() {
        fields.push((
            tr(locale, "书签数", "書籤數", "しおり数", "Bookmarks"),
            outlines.len().to_string(),
        ));
    }
    if let Some((w, h)) = first_dims {
        fields.push((
            tr(
                locale,
                "渲染页面尺寸",
                "渲染頁面尺寸",
                "描画ページサイズ",
                "Rendered Page Size",
            ),
            format!("{w} × {h} px"),
        ));
    }
    view.inspector_sections
        .push(kv_section("pdf-details", pdf_doc, 20, fields));

    Ok(view)
}

/// Lightweight `hayro-interpret` `Device` collecting Unicode text per page with line/space awareness.
struct TextCollectorDevice {
    out: String,
    last_x: Option<f64>,
    last_y: Option<f64>,
}

impl TextCollectorDevice {
    fn new() -> Self {
        Self {
            out: String::new(),
            last_x: None,
            last_y: None,
        }
    }
}

impl<'a> Device<'a> for TextCollectorDevice {
    fn draw_path(&mut self, _path: &BezPath, _props: DrawProps<'a>, _draw_mode: &DrawMode) {}
    fn push_clip_path(&mut self, _clip_path: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _opacity: f32,
        _mask: Option<SoftMask<'a>>,
        _blend_mode: BlendMode,
    ) {
    }
    fn draw_image(&mut self, _image: Image<'a, '_>, _props: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        _draw_mode: &DrawMode,
    ) {
        for (idx, glyph) in glyph_run.glyphs().iter().enumerate() {
            if self.out.len() >= MAX_PAGE_TEXT_CHARS {
                return;
            }
            let Some(uni) = glyph.as_unicode() else {
                continue;
            };
            let full = props.transform * glyph.transform();
            let coeffs = full.as_coeffs();
            let font_size = coeffs[0].hypot(coeffs[1]).max(6.0);
            let x = coeffs[4];
            let y = coeffs[5];
            if let (Some(lx), Some(ly)) = (self.last_x, self.last_y) {
                let dy = (y - ly).abs();
                let dx = x - lx;
                if dy > font_size * 0.5 && !self.out.ends_with('\n') {
                    self.out.push('\n');
                } else if idx == 0 && dx > font_size * 1.2 && !self.out.ends_with([' ', '\n']) {
                    self.out.push(' ');
                }
            }
            match uni {
                BfString::Char(c) if !c.is_control() || c == '\t' => self.out.push(c),
                BfString::String(s) => {
                    for c in s.chars() {
                        if !c.is_control() || c == '\t' {
                            self.out.push(c);
                        }
                    }
                }
                _ => {}
            }
            self.last_x = Some(x);
            self.last_y = Some(y);
        }
    }
}

fn extract_page_text<'a>(
    page: &Page<'a>,
    xref: &'a hayro::hayro_syntax::xref::XRef,
    cache: &InterpreterCache<'a>,
    settings: &InterpreterSettings,
) -> String {
    let (w, h) = page.render_dimensions();
    let bbox = Rect::new(0.0, 0.0, f64::from(w), f64::from(h));
    let mut ctx = InterpContext::new(Affine::IDENTITY, bbox, cache, xref, settings.clone());
    let mut dev = TextCollectorDevice::new();
    interpret_page(page, &mut ctx, &mut dev);
    dev.out.trim().to_string()
}

/// Pure-Rust PDF `/Outlines` bookmark tree extractor using `hayro-syntax`.
fn extract_pdf_outlines(pdf: &Pdf) -> Vec<PdfOutlineItem> {
    let xref = pdf.xref();
    let Some(root) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Vec::new();
    };
    let Some(outlines_dict) = root.get::<Dict<'_>>(b"Outlines") else {
        return Vec::new();
    };
    let Some(first_ref) = outlines_dict.get_ref(b"First") else {
        return Vec::new();
    };

    let mut page_map: HashMap<ObjRef, usize> = HashMap::new();
    if let Some(pages_ref) = root.get_ref(b"Pages") {
        let mut next_page = 1usize;
        let mut visited_pages = HashSet::new();
        collect_page_refs(
            xref,
            pages_ref,
            &mut next_page,
            &mut page_map,
            &mut visited_pages,
        );
    }

    let mut items = Vec::new();
    let mut visited = HashSet::new();
    walk_outline_siblings(
        xref,
        Some(first_ref),
        0,
        &page_map,
        &mut visited,
        &mut items,
    );
    items
}

fn collect_page_refs(
    xref: &hayro::hayro_syntax::xref::XRef,
    node_ref: ObjRef,
    next_page: &mut usize,
    page_map: &mut HashMap<ObjRef, usize>,
    visited: &mut HashSet<ObjRef>,
) {
    if !visited.insert(node_ref) {
        return;
    }
    let Some(dict) = xref.get::<Dict<'_>>(node_ref.into()) else {
        return;
    };
    let node_type = dict.get::<Name<'_>>(b"Type");
    if node_type.as_deref() == Some(b"Page".as_slice()) {
        page_map.insert(node_ref, *next_page);
        *next_page += 1;
        return;
    }
    if let Some(kids) = dict.get::<Array<'_>>(b"Kids") {
        for raw_kid in kids.raw_iter() {
            if let Some(kid_ref) = raw_kid.as_obj_ref() {
                collect_page_refs(xref, kid_ref, next_page, page_map, visited);
            }
        }
    }
}

fn walk_outline_siblings(
    xref: &hayro::hayro_syntax::xref::XRef,
    mut current: Option<ObjRef>,
    level: u8,
    page_map: &HashMap<ObjRef, usize>,
    visited: &mut HashSet<ObjRef>,
    out: &mut Vec<PdfOutlineItem>,
) {
    while let Some(item_ref) = current {
        if out.len() >= MAX_OUTLINE_ITEMS || !visited.insert(item_ref) {
            break;
        }
        let Some(dict) = xref.get::<Dict<'_>>(item_ref.into()) else {
            break;
        };

        if let Some(title_str) = dict.get::<PdfString<'_>>(b"Title") {
            let title = decode_pdf_text_string(title_str.as_bytes());
            if !title.is_empty() {
                let page_number = resolve_outline_page(&dict, page_map).unwrap_or(1);
                out.push(PdfOutlineItem {
                    title,
                    page_number,
                    level,
                });
            }
        }

        if let Some(child_ref) = dict.get_ref(b"First") {
            walk_outline_siblings(
                xref,
                Some(child_ref),
                level.saturating_add(1),
                page_map,
                visited,
                out,
            );
        }

        current = dict.get_ref(b"Next");
    }
}

fn resolve_outline_page(dict: &Dict<'_>, page_map: &HashMap<ObjRef, usize>) -> Option<usize> {
    if let Some(dest) = dict.get::<Array<'_>>(b"Dest")
        && let Some(page) = dest_array_to_page(&dest, page_map)
    {
        return Some(page);
    }
    if let Some(action) = dict.get::<Dict<'_>>(b"A")
        && let Some(dest) = action.get::<Array<'_>>(b"D")
        && let Some(page) = dest_array_to_page(&dest, page_map)
    {
        return Some(page);
    }
    None
}

fn dest_array_to_page(dest: &Array<'_>, page_map: &HashMap<ObjRef, usize>) -> Option<usize> {
    let first = dest.raw_iter().next()?;
    if let Some(page_ref) = first.as_obj_ref()
        && let Some(&page_num) = page_map.get(&page_ref)
    {
        return Some(page_num);
    }
    if let hayro::hayro_syntax::object::MaybeRef::NotRef(Object::Number(n)) = first {
        let idx = n.as_f32().max(0.0) as usize;
        return Some(idx + 1);
    }
    None
}

fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&units).trim().to_string();
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).trim().to_string();
    }
    String::from_utf8_lossy(bytes).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_n_page_pdf(n: usize, text: Option<&str>) -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();

        // 1: Catalog
        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        // 2: Pages (kids start at obj 5)
        let kids: String = (0..n).map(|i| format!("{} 0 R ", 5 + i)).collect();
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!("2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {n} >>\nendobj\n").as_bytes(),
        );

        // 3: Font
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
        );

        // 4: Content stream
        let stream = match text {
            Some(t) => format!("BT /F1 18 Tf 20 60 Td ({t}) Tj ET\n"),
            None => "0.1 0.4 0.9 rg 20 20 160 80 re f\n".to_string(),
        };
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "4 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
                stream.len(),
                stream
            )
            .as_bytes(),
        );

        // 5..(5+n): Pages
        for i in 0..n {
            offsets.push(pdf.len());
            pdf.extend_from_slice(
                format!(
                    "{} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Resources << /Font << /F1 3 0 R >> >> /Contents 4 0 R >>\nendobj\n",
                    5 + i
                )
                .as_bytes(),
            );
        }

        let xref_offset = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                5 + n
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn extracts_searchable_text_and_paginates_20_page_pdf_in_16_page_windows() {
        let dir = std::env::temp_dir().join(format!("glimpse-pdf-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("twenty.pdf");
        fs::write(&path, build_n_page_pdf(20, Some("Hello Glimpse"))).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let ctx = RenderContext::default();
        let host = HostBridge::noop();

        // Window 0: pages 1..=16 + extracted text in searchable_text!
        let v0 = open_pdf(
            &probe,
            &PdfSession::default(),
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        match &v0.body {
            UiNode::PageFlow { pages, .. } => {
                assert_eq!(pages.len(), 16);
                assert!(
                    pages[0].searchable_text.contains("Hello Glimpse"),
                    "got: {}",
                    pages[0].searchable_text
                );
            }
            other => panic!("expected PageFlow, got {other:?}"),
        }
        assert!(
            v0.header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Stepper { id, .. } if id == "pdf-window"))
        );
        assert!(v0.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button {
                id,
                action: EventTarget::Host { effect: HostEffect::PageFlowToggleDualPage { flow_id } },
                ..
            } if id == "pdf-dual-page" && flow_id == "pdf-pages"
        )));

        // Window 1: pages 17..=20 (4 pages)!
        let v1 = open_pdf(
            &probe,
            &PdfSession {
                window_idx: 1,
                ..Default::default()
            },
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        match &v1.body {
            UiNode::PageFlow { pages, .. } => {
                assert_eq!(pages.len(), 4);
                assert_eq!(pages[0].id, "pdf-page-17");
                assert_eq!(pages[3].id, "pdf-page-20");
            }
            other => panic!("expected PageFlow, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_friendly_notice_for_encrypted_pdf() {
        let dir = std::env::temp_dir().join(format!("glimpse-pdf-enc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("locked.pdf");
        fs::write(
            &path,
            b"%PDF-1.7\n1 0 obj << /Encrypt 2 0 R >> endobj\n%%EOF",
        )
        .unwrap();
        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_pdf(
            &probe,
            &PdfSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.subtitle.as_deref().unwrap_or("").contains("Encrypted"));
        let _ = fs::remove_dir_all(&dir);
    }
}
