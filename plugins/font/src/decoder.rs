use std::fs;

use anyhow::{Context, Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, locale_of, tr,
    ui::{kv_section, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, FontAsset, HostBridge, HostEffect,
    IconToken, Justify, Locale, PluginView, RenderContext, StatusItem, SurfaceStyle, TabItem,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};
use ttf_parser::{Face, fonts_in_collection, name_id};

const MAX_FONT_BYTES: u64 = 48 * 1024 * 1024;
const MAX_EMBED_FONT_BYTES: usize = 24 * 1024 * 1024;
const GLYPHS_PER_PAGE: usize = 128;
const GLYPH_COLS: usize = 8;
const DEFAULT_SAMPLE_LATIN: &str = "The quick brown fox jumps over the lazy dog 0123456789";
const DEFAULT_SAMPLE_CJK: &str = "天地玄黄 宇宙洪荒 · The quick brown fox 0123456789";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontSession {
    #[serde(default)]
    pub sample_text: String,
    #[serde(default = "default_tab")]
    pub tab: String,
    #[serde(default)]
    pub face_index: u32,
    #[serde(default)]
    pub glyph_page: usize,
}

fn default_tab() -> String {
    "waterfall".to_string()
}

impl Default for FontSession {
    fn default() -> Self {
        Self {
            sample_text: String::new(),
            tab: default_tab(),
            face_index: 0,
            glyph_page: 0,
        }
    }
}

pub fn dispatch_font(
    _probe: &FileProbe,
    session: &mut FontSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "sample" => {
            session.sample_text = payload.unwrap_or_default().to_string();
        }
        "tab" => {
            session.tab = if payload == Some("glyphs") {
                "glyphs".to_string()
            } else {
                "waterfall".to_string()
            };
        }
        "face" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<u32>().ok()) {
                session.face_index = idx;
                session.glyph_page = 0;
            }
        }
        "glyph_page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.glyph_page = p;
            }
        }
        other => bail!("unknown font event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
}

pub fn open_font(
    probe: &FileProbe,
    session: &FontSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("font plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("font decode cancelled");
    }
    if probe.file_size > MAX_FONT_BYTES {
        bail!("font file exceeds {} limit", format_bytes(MAX_FONT_BYTES));
    }
    let locale = locale_of(ctx);

    let raw_data = fs::read(&probe.path)
        .with_context(|| format!("failed to read font: {}", probe.path.display()))?;

    let (sfnt_data, format_label) =
        decode_web_font_if_needed(&raw_data, probe.extension.as_deref())?;

    let face_count = fonts_in_collection(&sfnt_data).unwrap_or(1).max(1);
    let active_face = session.face_index.min(face_count - 1);
    let face = Face::parse(&sfnt_data, active_face)
        .map_err(|err| anyhow::anyhow!("failed to parse font face #{active_face}: {err}"))?;

    let family = find_name(&face, name_id::TYPOGRAPHIC_FAMILY)
        .or_else(|| find_name(&face, name_id::FAMILY))
        .unwrap_or_else(|| probe.file_name.clone());
    let subfamily = find_name(&face, name_id::TYPOGRAPHIC_SUBFAMILY)
        .or_else(|| find_name(&face, name_id::SUBFAMILY))
        .unwrap_or_else(|| "Regular".to_string());
    let full_name =
        find_name(&face, name_id::FULL_NAME).unwrap_or_else(|| format!("{family} {subfamily}"));
    let version = find_name(&face, name_id::VERSION);
    let designer = find_name(&face, name_id::DESIGNER);
    let copyright = find_name(&face, name_id::COPYRIGHT_NOTICE);

    let glyph_count = face.number_of_glyphs();
    let weight = face.weight().to_number();
    let is_italic = face.is_italic() || face.is_oblique();
    let is_monospace = face.is_monospaced();
    let has_cjk = face.glyph_index('中').is_some() || face.glyph_index('永').is_some();

    let embedded_family = (sfnt_data.len() <= MAX_EMBED_FONT_BYTES).then(|| family.clone());
    let sample = if session.sample_text.trim().is_empty() {
        if has_cjk {
            DEFAULT_SAMPLE_CJK.to_string()
        } else {
            DEFAULT_SAMPLE_LATIN.to_string()
        }
    } else {
        session.sample_text.clone()
    };

    let glyphs_label = match locale {
        Locale::ZhCn => format!("{glyph_count} 个字形"),
        Locale::ZhTw => format!("{glyph_count} 個字形"),
        Locale::Ja => format!("{glyph_count} グリフ"),
        Locale::En => format!("{glyph_count} glyphs"),
    };

    let waterfall_body = build_waterfall_body(
        &full_name,
        &subfamily,
        weight,
        &glyphs_label,
        is_monospace,
        is_italic,
        has_cjk,
        embedded_family.as_deref(),
        &sample,
        &session.sample_text,
        locale,
    );

    let codepoints = collect_unicode_codepoints(&face);
    let total_glyph_pages = codepoints.len().div_ceil(GLYPHS_PER_PAGE).max(1);
    let active_glyph_page = session.glyph_page.min(total_glyph_pages - 1);
    let glyph_body = build_glyph_map_body(
        &codepoints,
        active_glyph_page,
        embedded_family.as_deref(),
        locale,
    );

    let active_tab = if session.tab == "glyphs" {
        "glyphs"
    } else {
        "waterfall"
    };
    let body = UiNode::Tabs {
        id: "font-tabs".to_string(),
        active: active_tab.to_string(),
        tabs: vec![
            TabItem {
                id: "waterfall".to_string(),
                label: tr(locale, "字号瀑布流", "字級瀑布流", "サンプル", "Specimen").to_string(),
                icon: Some(IconToken::Type),
                on_select: Some(EventTarget::plugin_with("tab", "waterfall")),
                body: waterfall_body,
            },
            TabItem {
                id: "glyphs".to_string(),
                label: format!(
                    "{} ({})",
                    tr(locale, "字形表", "字形表", "グリフ一覧", "Glyph Map"),
                    codepoints.len()
                ),
                icon: Some(IconToken::LayoutGrid),
                on_select: Some(EventTarget::plugin_with("tab", "glyphs")),
                body: glyph_body,
            },
        ],
    };

    let mut view = PluginView::new("dev.glimpse.font", full_name, body);
    view.title_icon = Some(IconToken::Type);
    view.subtitle = Some(format!(
        "{subfamily} · {glyphs_label} · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(&FontSession {
        sample_text: session.sample_text.clone(),
        tab: active_tab.to_string(),
        face_index: active_face,
        glyph_page: active_glyph_page,
    })
    .ok();

    if face_count > 1 {
        view.header_items.push(pagination_header_stepper(
            "font-face",
            active_face as usize,
            face_count as usize,
            format!(
                "{} {} / {face_count}",
                tr(locale, "字面", "字面", "フェイス", "Face"),
                active_face + 1
            ),
            "face",
            Some(
                tr(
                    locale,
                    "切换字体集合 (.ttc/.otc) 中的子字面",
                    "切換字型集合 (.ttc/.otc) 中的子字面",
                    "フォントコレクション内のフェイスを切替",
                    "Switch face inside TTC/OTC collection",
                )
                .to_string(),
            ),
        ));
    }

    if active_tab == "glyphs" && total_glyph_pages > 1 {
        view.header_items.push(pagination_header_stepper(
            "font-glyph-page",
            active_glyph_page,
            total_glyph_pages,
            format!("{} / {total_glyph_pages}", active_glyph_page + 1),
            "glyph_page",
            Some(
                tr(
                    locale,
                    "字形表分页（每页 128 字形）",
                    "字形表分頁（每頁 128 字形）",
                    "グリフページ切替 (128 件/頁)",
                    "Glyph Map page (128 glyphs/page)",
                )
                .to_string(),
            ),
        ));
    }

    if let Some(fam) = embedded_family {
        view.font_assets.push(FontAsset {
            family: fam,
            blob_id: "font".to_string(),
        });
        view.blobs.insert("font".to_string(), sfnt_data);
    }

    let mut fmt_st = StatusItem::left("font-fmt", format_label);
    fmt_st.priority = 10;
    let mut glyph_st = StatusItem::left("font-glyphs", glyphs_label);
    glyph_st.priority = 20;
    view.status_items.push(fmt_st);
    view.status_items.push(glyph_st);

    let mut fields = vec![
        (
            common_str(locale, CommonKey::Format),
            format_label.to_string(),
        ),
        (
            tr(locale, "字体家族", "字型家族", "ファミリー", "Family"),
            family,
        ),
        (tr(locale, "样式", "樣式", "スタイル", "Style"), subfamily),
        (
            tr(locale, "字重", "字重", "ウェイト", "Weight"),
            weight.to_string(),
        ),
        (
            tr(locale, "字形数", "字形數", "グリフ数", "Glyphs"),
            glyph_count.to_string(),
        ),
        (
            tr(
                locale,
                "Unicode 映射",
                "Unicode 映射",
                "Unicode マップ",
                "Mapped Codepoints",
            ),
            codepoints.len().to_string(),
        ),
        (
            tr(locale, "字宽类型", "字寬類型", "文字幅", "Spacing"),
            if is_monospace {
                tr(locale, "等宽", "等寬", "等幅", "Monospace").to_string()
            } else {
                tr(
                    locale,
                    "比例字宽",
                    "比例字寬",
                    "プロポーショナル",
                    "Proportional",
                )
                .to_string()
            },
        ),
        (
            tr(locale, "中日韩支持", "CJK 支援", "CJK 対応", "CJK Support"),
            if has_cjk {
                tr(locale, "支持", "支援", "対応", "Yes").to_string()
            } else {
                tr(
                    locale,
                    "拉丁 / 基础字符",
                    "拉丁 / 基本字元",
                    "ラテン / 基本文字",
                    "Latin / Basic",
                )
                .to_string()
            },
        ),
        (
            common_str(locale, CommonKey::FileSize),
            format_bytes(probe.file_size),
        ),
    ];
    if face_count > 1 {
        fields.push((
            tr(
                locale,
                "集合字面数",
                "集合字面數",
                "収録フェイス数",
                "Collection Faces",
            ),
            face_count.to_string(),
        ));
    }
    if let Some(v) = version {
        fields.push((tr(locale, "版本", "版本", "バージョン", "Version"), v));
    }
    if let Some(d) = designer {
        fields.push((tr(locale, "设计师", "設計師", "デザイナー", "Designer"), d));
    }
    if let Some(c) = copyright {
        fields.push((tr(locale, "版权", "版權", "著作権", "Copyright"), c));
    }
    view.inspector_sections.push(kv_section(
        "font-details",
        tr(locale, "字体", "字型", "フォント", "Font Face"),
        20,
        fields,
    ));

    Ok(view)
}

fn decode_web_font_if_needed(raw: &[u8], ext: Option<&str>) -> Result<(Vec<u8>, &'static str)> {
    if raw.starts_with(b"wOF2") || ext == Some("woff2") {
        let sfnt = wuff::decompress_woff2(raw)
            .map_err(|err| anyhow::anyhow!("failed to decompress WOFF2 font: {err:?}"))?;
        return Ok((sfnt, "Web Open Font Format 2 (WOFF2)"));
    }
    if raw.starts_with(b"wOFF") || ext == Some("woff") {
        let sfnt = wuff::decompress_woff1(raw)
            .map_err(|err| anyhow::anyhow!("failed to decompress WOFF font: {err:?}"))?;
        return Ok((sfnt, "Web Open Font Format (WOFF)"));
    }
    let label = match ext {
        Some("otf") => "OpenType Font (OTF)",
        Some("ttc" | "otc") => "Font Collection (TTC/OTC)",
        _ => "TrueType Font (TTF)",
    };
    Ok((raw.to_vec(), label))
}

#[allow(clippy::too_many_arguments)]
fn build_waterfall_body(
    full_name: &str,
    subfamily: &str,
    weight: u16,
    glyphs_label: &str,
    is_monospace: bool,
    is_italic: bool,
    has_cjk: bool,
    embedded_family: Option<&str>,
    sample: &str,
    sample_input_val: &str,
    locale: Locale,
) -> UiNode {
    let mut badges = vec![
        UiNode::Badge {
            text: subfamily.to_string(),
            tone: UiTone::Accent,
        },
        UiNode::Badge {
            text: format!(
                "{} {weight}",
                tr(locale, "字重", "字重", "ウェイト", "Weight")
            ),
            tone: UiTone::Default,
        },
        UiNode::Badge {
            text: glyphs_label.to_string(),
            tone: UiTone::Muted,
        },
        UiNode::Badge {
            text: if is_monospace {
                tr(locale, "等宽", "等寬", "等幅", "Monospace").to_string()
            } else {
                tr(
                    locale,
                    "比例字宽",
                    "比例字寬",
                    "プロポーショナル",
                    "Proportional",
                )
                .to_string()
            },
            tone: UiTone::Muted,
        },
    ];
    if is_italic {
        badges.push(UiNode::Badge {
            text: tr(locale, "斜体", "斜體", "イタリック", "Italic").to_string(),
            tone: UiTone::Muted,
        });
    }
    if has_cjk {
        badges.push(UiNode::Badge {
            text: "CJK".to_string(),
            tone: UiTone::Accent,
        });
    }

    let font_fam = embedded_family.map(ToString::to_string);
    let header_card = UiNode::Stack {
        direction: Direction::Column,
        gap: 10.0,
        padding: 16.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: true,
        rounded: true,
        fill: false,
        max_width: None,
        children: vec![
            UiNode::Text {
                text: full_name.to_string(),
                size: TextSize::H1,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: font_fam.clone(),
                selectable: true,
                truncate: true,
            },
            UiNode::Stack {
                direction: Direction::Row,
                gap: 6.0,
                padding: 0.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: badges,
            },
            UiNode::Input {
                id: "font-sample-input".to_string(),
                value: sample_input_val.to_string(),
                placeholder: tr(
                    locale,
                    "输入自定义预览文本并按 Enter…",
                    "輸入自訂預覽文字並按 Enter…",
                    "カスタムプレビュー文字列を入力して Enter…",
                    "Type custom preview text and press Enter…",
                )
                .to_string(),
                on_change: None,
                on_submit: Some(EventTarget::plugin("sample")),
            },
        ],
    };

    let waterfall_sizes: &[(&str, TextSize)] = &[
        ("12px", TextSize::Xs),
        ("14px", TextSize::Sm),
        ("16px", TextSize::Md),
        ("18px", TextSize::Lg),
        ("20px", TextSize::Xl),
        ("24px", TextSize::H2),
        ("30px", TextSize::H1),
    ];
    let mut waterfall_rows = Vec::with_capacity(waterfall_sizes.len() * 2);
    for (idx, &(lbl, sz)) in waterfall_sizes.iter().enumerate() {
        if idx > 0 {
            waterfall_rows.push(UiNode::Divider);
        }
        waterfall_rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 12.0,
            padding: 4.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Text {
                    text: lbl.to_string(),
                    size: TextSize::Xs,
                    weight: TextWeight::Medium,
                    tone: UiTone::Muted,
                    monospace: true,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
                UiNode::Text {
                    text: sample.to_string(),
                    size: sz,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: font_fam.clone(),
                    selectable: true,
                    truncate: false,
                },
            ],
        });
    }

    let waterfall_card = UiNode::Stack {
        direction: Direction::Column,
        gap: 6.0,
        padding: 16.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: true,
        rounded: true,
        fill: false,
        max_width: None,
        children: waterfall_rows,
    };

    let mut specimen_lines = vec![
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        "abcdefghijklmnopqrstuvwxyz",
        "0123456789  !@#$%^&*()_+-=[]{}|;:',.<>?/",
    ];
    if has_cjk {
        specimen_lines.push("永和九年，岁在癸丑，暮春之初，会于会稽山阴之兰亭。");
    }
    let specimen_card = UiNode::Stack {
        direction: Direction::Column,
        gap: 8.0,
        padding: 16.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Secondary,
        border: true,
        rounded: true,
        fill: false,
        max_width: None,
        children: specimen_lines
            .into_iter()
            .map(|line| UiNode::Text {
                text: line.to_string(),
                size: TextSize::Lg,
                weight: TextWeight::Normal,
                tone: UiTone::Default,
                monospace: false,
                font_family: font_fam.clone(),
                selectable: true,
                truncate: false,
            })
            .collect(),
    };

    UiNode::Scroll {
        id: "font-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 14.0,
            padding: 20.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: Some(860.0),
            children: vec![header_card, waterfall_card, specimen_card],
        }),
    }
}

fn collect_unicode_codepoints(face: &Face<'_>) -> Vec<char> {
    let mut cps = Vec::new();
    if let Some(cmap) = face.tables().cmap {
        for sub in cmap.subtables {
            if sub.is_unicode() {
                sub.codepoints(|cp| {
                    if let Some(ch) = char::from_u32(cp)
                        && !ch.is_control()
                        && sub.glyph_index(cp).is_some()
                    {
                        cps.push(ch);
                    }
                });
            }
        }
    }
    cps.sort_unstable();
    cps.dedup();
    cps
}

fn build_glyph_map_body(
    codepoints: &[char],
    page: usize,
    embedded_family: Option<&str>,
    locale: Locale,
) -> UiNode {
    if codepoints.is_empty() {
        return UiNode::muted_text(tr(
            locale,
            "此字体未包含 Unicode 字符映射表",
            "此字型未包含 Unicode 字元對應表",
            "Unicode 文字マップがありません",
            "No Unicode character map found in this font",
        ));
    }
    let start = page * GLYPHS_PER_PAGE;
    let end = (start + GLYPHS_PER_PAGE).min(codepoints.len());
    let slice = &codepoints[start..end];
    let font_fam = embedded_family.map(ToString::to_string);
    let copied_toast = common_str(locale, CommonKey::Copied).to_string();

    let mut rows = Vec::new();
    for chunk in slice.chunks(GLYPH_COLS) {
        let cells: Vec<UiNode> = chunk
            .iter()
            .map(|&ch| {
                let code = format!("U+{:04X}", ch as u32);
                let glyph_str = ch.to_string();
                UiNode::Stack {
                    direction: Direction::Column,
                    gap: 4.0,
                    padding: 8.0,
                    align: Align::Center,
                    justify: Justify::Center,
                    surface: SurfaceStyle::Card,
                    border: true,
                    rounded: true,
                    fill: true,
                    max_width: Some(96.0),
                    children: vec![
                        UiNode::Text {
                            text: glyph_str.clone(),
                            size: TextSize::H2,
                            weight: TextWeight::Normal,
                            tone: UiTone::Default,
                            monospace: false,
                            font_family: font_fam.clone(),
                            selectable: true,
                            truncate: false,
                        },
                        UiNode::Button {
                            id: format!("cp-{:x}", ch as u32),
                            label: Some(code),
                            icon: None,
                            custom_svg: None,
                            tooltip: Some(common_str(locale, CommonKey::Copy).to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::host(HostEffect::CopyText {
                                text: glyph_str,
                                toast: Some(copied_toast.clone()),
                            }),
                        },
                    ],
                }
            })
            .collect();
        rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: cells,
        });
    }

    UiNode::Scroll {
        id: "font-glyphs-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 8.0,
            padding: 16.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: Some(880.0),
            children: rows,
        }),
    }
}

fn find_name(face: &Face<'_>, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == id && n.is_unicode())
        .find_map(|n| n.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_woff2_gracefully_without_panicking() {
        let res = decode_web_font_if_needed(b"wOF2corrupted", Some("woff2"));
        assert!(res.is_err());
    }
}
