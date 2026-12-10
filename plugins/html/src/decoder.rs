use anyhow::{Result, bail};
use glimpse_plugin_common::{
    highlight_initial_lines,
    html_util::decode_entities as decode_html_entities,
    io::read_bounded,
    richtext::styled_lines_to_inline_spans,
    slice_first_lines,
    ui::{outline_sidebar, source_toolbar_items},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HighlightResponse, HostBridge, HostEffect, IconToken, InspectorField,
    InspectorSection, Justify, ListItem, Locale, MediaSource, PluginView, RenderContext,
    SegmentOption, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, WebFrameSource,
    cap, format_bytes, spans_plain_text,
};
use serde::{Deserialize, Serialize};

use crate::{
    dom::{HtmlBlock, parse_html_to_blocks},
    mhtml::extract_html_from_mhtml,
    shortcuts::{decode_lnk_shortcut, decode_url_shortcut},
};

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct HtmlStrings {
    pub(crate) win_shortcut: &'static str,
    pub(crate) win_shortcut_type: &'static str,
    pub(crate) win_shortcut_unresolved: &'static str,
    pub(crate) net_shortcut: &'static str,
    pub(crate) net_shortcut_type: &'static str,
    pub(crate) net_shortcut_no_url: &'static str,
    pub(crate) open_browser: &'static str,
    pub(crate) url_copied: &'static str,
    pub(crate) outline: &'static str,
    pub(crate) no_headings: &'static str,
    pub(crate) empty_doc: &'static str,
    pub(crate) mode_fast: &'static str,
    pub(crate) mode_fast_tip: &'static str,
    pub(crate) mode_webview: &'static str,
    pub(crate) mode_webview_tip: &'static str,
    pub(crate) mode_source: &'static str,
    pub(crate) mode_source_tip: &'static str,
    pub(crate) truncated: &'static str,
    pub(crate) inspector_title: &'static str,
    pub(crate) prop_title: &'static str,
    pub(crate) prop_type: &'static str,
    pub(crate) prop_target: &'static str,
    pub(crate) prop_size: &'static str,
    pub(crate) prop_blocks: &'static str,
}

pub(crate) fn html_strings(locale: Locale) -> HtmlStrings {
    match locale {
        Locale::ZhCn => HtmlStrings {
            win_shortcut: "Windows 快捷方式",
            win_shortcut_type: "Windows 快捷方式 (.lnk)",
            win_shortcut_unresolved: "Windows 快捷方式 (.lnk) — 无法在本地解析目标路径。",
            net_shortcut: "网页快捷方式",
            net_shortcut_type: "网页快捷方式 (.url)",
            net_shortcut_no_url: "网页快捷方式 (.url) 中未包含 URL= 条目。",
            open_browser: "在浏览器中打开",
            url_copied: "链接已复制",
            outline: "目录大纲",
            no_headings: "无标题",
            empty_doc: "空白 HTML 文档",
            mode_fast: "极速阅读",
            mode_fast_tip: "原生 GPUI 极速阅读模式（零 WebView）",
            mode_webview: "WebView",
            mode_webview_tip: "完整浏览器引擎渲染",
            mode_source: "源码",
            mode_source_tip: "原始 HTML 源码",
            truncated: "已截断",
            inspector_title: "HTML 文档",
            prop_title: "标题",
            prop_type: "类型",
            prop_target: "目标",
            prop_size: "大小",
            prop_blocks: "内容块",
        },
        Locale::ZhTw => HtmlStrings {
            win_shortcut: "Windows 捷徑",
            win_shortcut_type: "Windows 捷徑 (.lnk)",
            win_shortcut_unresolved: "Windows 捷徑 (.lnk) — 無法在本機解析目標路徑。",
            net_shortcut: "網際網路捷徑",
            net_shortcut_type: "網際網路捷徑 (.url)",
            net_shortcut_no_url: "網際網路捷徑 (.url) 未包含 URL= 項目。",
            open_browser: "在瀏覽器中開啟",
            url_copied: "網址已複製",
            outline: "目錄大綱",
            no_headings: "無標題",
            empty_doc: "空白 HTML 文件",
            mode_fast: "極速閱讀",
            mode_fast_tip: "原生 GPUI 極速閱讀（零 WebView）",
            mode_webview: "WebView",
            mode_webview_tip: "完整瀏覽器引擎渲染",
            mode_source: "原始碼",
            mode_source_tip: "原始 HTML 程式碼",
            truncated: "已截斷",
            inspector_title: "HTML 文件",
            prop_title: "標題",
            prop_type: "類型",
            prop_target: "目標",
            prop_size: "大小",
            prop_blocks: "內容區塊",
        },
        Locale::Ja => HtmlStrings {
            win_shortcut: "Windows ショートカット",
            win_shortcut_type: "Windows ショートカット (.lnk)",
            win_shortcut_unresolved: "Windows ショートカット (.lnk) — 参照先パスをローカルで解決できませんでした。",
            net_shortcut: "インターネットショートカット",
            net_shortcut_type: "インターネットショートカット (.url)",
            net_shortcut_no_url: "インターネットショートカット (.url) に URL= が含まれていません。",
            open_browser: "ブラウザで開く",
            url_copied: "URL をコピーしました",
            outline: "目次",
            no_headings: "見出しなし",
            empty_doc: "空の HTML ドキュメント",
            mode_fast: "高速表示",
            mode_fast_tip: "ネイティブ GPUI 高速プレビュー（WebView なし）",
            mode_webview: "WebView",
            mode_webview_tip: "フルブラウザエンジンでレンダリング",
            mode_source: "ソース",
            mode_source_tip: "HTML ソースコード",
            truncated: "切り詰め済み",
            inspector_title: "HTML ドキュメント",
            prop_title: "タイトル",
            prop_type: "種類",
            prop_target: "参照先",
            prop_size: "サイズ",
            prop_blocks: "ブロック数",
        },
        Locale::En => HtmlStrings {
            win_shortcut: "Windows Shortcut",
            win_shortcut_type: "Windows Shortcut (.lnk)",
            win_shortcut_unresolved: "Windows Shell Link (.lnk) — target path could not be resolved locally.",
            net_shortcut: "Internet Shortcut",
            net_shortcut_type: "Internet Shortcut (.url)",
            net_shortcut_no_url: "Internet Shortcut (.url) does not contain a URL= entry.",
            open_browser: "Open in Browser",
            url_copied: "URL copied",
            outline: "Outline",
            no_headings: "No headings",
            empty_doc: "Empty HTML document",
            mode_fast: "Fast",
            mode_fast_tip: "Instant native GPUI preview (0 WebView)",
            mode_webview: "WebView",
            mode_webview_tip: "Full browser engine rendering",
            mode_source: "Source",
            mode_source_tip: "Raw HTML source",
            truncated: "Truncated",
            inspector_title: "HTML Document",
            prop_title: "Title",
            prop_type: "Type",
            prop_target: "Target",
            prop_size: "Size",
            prop_blocks: "Blocks",
        },
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HtmlSession {
    #[serde(default)]
    pub mode: Option<String>,
}

pub fn open_html(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("html plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("html decode cancelled");
    }
    let locale = Locale::from_tag(&ctx.locale).unwrap_or(Locale::En);
    match probe.extension.as_deref() {
        Some("lnk") => decode_lnk_shortcut(probe, locale, cancel),
        Some("url") => decode_url_shortcut(probe, locale, cancel),
        Some("mhtml" | "mht") => decode_mhtml(probe, session, ctx, host, cancel),
        _ => decode_html_file(probe, session, ctx, host, cancel),
    }
}

fn decode_mhtml(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let (raw_bytes, truncated) = read_bounded(&probe.path, MAX_HTML_BYTES, cancel)?;
    let raw_mhtml = String::from_utf8_lossy(&raw_bytes).into_owned();
    let html = extract_html_from_mhtml(&raw_mhtml);
    build_html_view(
        probe,
        HtmlDocInput {
            html: &html,
            format_label: "MHTML",
            is_mhtml: true,
            file_truncated: truncated,
        },
        session,
        ctx,
        host,
        cancel,
    )
}

fn decode_html_file(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let (raw_bytes, truncated) = read_bounded(&probe.path, MAX_HTML_BYTES, cancel)?;
    let raw_html = String::from_utf8_lossy(&raw_bytes).into_owned();
    build_html_view(
        probe,
        HtmlDocInput {
            html: &raw_html,
            format_label: "HTML",
            is_mhtml: false,
            file_truncated: truncated,
        },
        session,
        ctx,
        host,
        cancel,
    )
}

/// Fast `<title>` scanner used in `webview` and `source` modes to avoid parsing the full HTML
/// document tree when no block reader DOM is needed.
fn extract_html_title_fast(html: &str) -> Option<String> {
    let limit = html.len().min(32 * 1024);
    let mut end = limit;
    while end > 0 && !html.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &html[..end];
    let lower = slice.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let after_open = lower[open..].find('>')? + open + 1;
    let close = lower[after_open..].find("</title>")? + after_open;
    let raw = decode_html_entities(&slice[after_open..close]);
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

struct HtmlDocInput<'a> {
    html: &'a str,
    format_label: &'a str,
    is_mhtml: bool,
    file_truncated: bool,
}

fn build_html_view(
    probe: &FileProbe,
    doc: HtmlDocInput<'_>,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let HtmlDocInput {
        html,
        format_label,
        is_mhtml,
        file_truncated,
    } = doc;
    let locale = Locale::from_tag(&ctx.locale).unwrap_or(Locale::En);
    let s = html_strings(locale);

    let mode = match session
        .mode
        .as_deref()
        .or_else(|| ctx.plugin_prefs.get("mode").map(String::as_str))
    {
        Some("webview") => "webview",
        Some("source") => "source",
        _ => "fast",
    };

    let mut truncated = file_truncated;
    let mut block_count: Option<usize> = None;
    let page_title: Option<String>;

    let (body, left_sidebar) = match mode {
        "webview" => {
            page_title = extract_html_title_fast(html);
            let source = if is_mhtml {
                WebFrameSource::Html {
                    html: html.to_string(),
                }
            } else {
                WebFrameSource::LocalFile {
                    path: probe.path.to_string_lossy().into_owned(),
                }
            };
            (
                UiNode::WebFrame {
                    id: "html-web".to_string(),
                    source,
                    checkerboard_bg: false,
                    wait_ipc_ready: false,
                },
                None,
            )
        }
        "source" => {
            page_title = extract_html_title_fast(html);
            let hl_lines =
                highlight_initial_lines(host, html, Some("html"), &probe.file_name, ctx.dark_mode)
                    .and_then(|r| (!r.lines.is_empty()).then_some(r.lines));
            (
                UiNode::VirtualText {
                    id: "html-source".to_string(),
                    content: html.to_string(),
                    language: Some("HTML".to_string()),
                    file_name: probe.file_name.clone(),
                    highlighted_lines: hl_lines,
                    show_line_numbers: true,
                    allow_word_wrap: true,
                    allow_minimap: true,
                    highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
                },
                None,
            )
        }
        _ => {
            let (parsed_title, blocks, hit_block_limit) =
                parse_html_to_blocks(html, probe.path.parent(), cancel)?;
            page_title = parsed_title;
            truncated = file_truncated || hit_block_limit;
            block_count = Some(blocks.len());

            let mut list_items = Vec::with_capacity(blocks.len());
            let mut toc_items = Vec::new();
            for (idx, block) in blocks.iter().enumerate() {
                match block {
                    HtmlBlock::Heading { level, spans } => {
                        let plain = spans_plain_text(spans);
                        let (size, margin_top, margin_bottom, bottom_divider) = match level {
                            1 => (TextSize::H1, if idx == 0 { 0.0 } else { 24.0 }, 10.0, true),
                            2 => (TextSize::H2, if idx == 0 { 0.0 } else { 20.0 }, 8.0, true),
                            3 => (TextSize::H3, if idx == 0 { 0.0 } else { 16.0 }, 6.0, false),
                            4 => (TextSize::Lg, if idx == 0 { 0.0 } else { 14.0 }, 4.0, false),
                            _ => (TextSize::Md, if idx == 0 { 0.0 } else { 12.0 }, 4.0, false),
                        };
                        toc_items.push(ListItem {
                            id: format!("htoc-{idx}"),
                            depth: level.saturating_sub(1).min(4),
                            selected: false,
                            searchable_text: plain.clone(),
                            on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                                list_id: "html-body".to_string(),
                                index: idx,
                            })),
                            content: UiNode::Text {
                                text: plain.clone(),
                                size: TextSize::Xs,
                                weight: if *level <= 2 {
                                    TextWeight::Semibold
                                } else {
                                    TextWeight::Normal
                                },
                                tone: UiTone::Default,
                                monospace: false,
                                font_family: None,
                                selectable: false,
                                truncate: true,
                            },
                        });
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: plain,
                            on_click: None,
                            content: UiNode::RichText {
                                spans: spans.clone(),
                                size,
                                quote_bar: false,
                                indent_level: 0,
                                prefix: None,
                                checked: None,
                                monospace: false,
                                margin_top,
                                margin_bottom,
                                line_height: None,
                                bottom_divider,
                            },
                        });
                    }
                    HtmlBlock::Paragraph { spans } => {
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: spans_plain_text(spans),
                            on_click: None,
                            content: UiNode::rich_para(spans.clone()),
                        });
                    }
                    HtmlBlock::BlockQuote { spans } => {
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: spans_plain_text(spans),
                            on_click: None,
                            content: UiNode::RichText {
                                spans: spans.clone(),
                                size: TextSize::Md,
                                quote_bar: true,
                                indent_level: 0,
                                prefix: None,
                                checked: None,
                                monospace: false,
                                margin_top: 4.0,
                                margin_bottom: 8.0,
                                line_height: Some(1.60),
                                bottom_divider: false,
                            },
                        });
                    }
                    HtmlBlock::ListItem {
                        ordered,
                        index,
                        depth,
                        spans,
                    } => {
                        let prefix = if *ordered {
                            format!("{}.", index.unwrap_or(1))
                        } else {
                            "•".to_string()
                        };
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: spans_plain_text(spans),
                            on_click: None,
                            content: UiNode::RichText {
                                spans: spans.clone(),
                                size: TextSize::Md,
                                quote_bar: false,
                                indent_level: *depth,
                                prefix: Some(prefix),
                                checked: None,
                                monospace: false,
                                margin_top: 0.0,
                                margin_bottom: 2.0,
                                line_height: Some(1.58),
                                bottom_divider: false,
                            },
                        });
                    }
                    HtmlBlock::Rule => {
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: String::new(),
                            on_click: None,
                            content: UiNode::Divider,
                        });
                    }
                    HtmlBlock::Table {
                        headers,
                        rows,
                        alignments,
                    } => {
                        let mut search_buf = String::new();
                        for h in headers {
                            search_buf.push_str(&spans_plain_text(h));
                            search_buf.push(' ');
                        }
                        for r in rows {
                            for c in r {
                                search_buf.push_str(&spans_plain_text(c));
                                search_buf.push(' ');
                            }
                        }
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: search_buf,
                            on_click: None,
                            content: UiNode::RichTable {
                                id: format!("html-tbl-{idx}"),
                                headers: headers.clone(),
                                rows: rows.clone(),
                                alignments: alignments.clone(),
                                expandable: true,
                            },
                        });
                    }
                    HtmlBlock::Image {
                        alt,
                        src,
                        resolved_path,
                    } => {
                        let (source, click) = if let Some(local) = resolved_path {
                            (
                                MediaSource::FilePath {
                                    path: local.clone(),
                                },
                                Some(EventTarget::host(HostEffect::OpenPath {
                                    path: local.clone(),
                                })),
                            )
                        } else {
                            (
                                MediaSource::RemoteUrl { url: src.clone() },
                                Some(EventTarget::host(HostEffect::OpenUrl { url: src.clone() })),
                            )
                        };
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: alt.clone(),
                            on_click: None,
                            content: UiNode::MediaStage {
                                id: format!("himg-{idx}"),
                                source,
                                width: None,
                                height: None,
                                interactive: false,
                                max_height: Some(460.0),
                                caption: (!alt.is_empty()).then(|| alt.clone()),
                                on_click: click,
                                expandable: false,
                            },
                        });
                    }
                    HtmlBlock::CodeBlock { code } => {
                        let hl = host
                            .call_capability::<HighlightRequest, HighlightResponse>(
                                cap::TEXT_HIGHLIGHT,
                                &HighlightRequest {
                                    content: slice_first_lines(code, 400).to_string(),
                                    language_hint: None,
                                    file_name: String::new(),
                                    left_context: None,
                                    max_lines: Some(400),
                                    dark_mode: ctx.dark_mode,
                                },
                            )
                            .ok()
                            .flatten();
                        let code_node = if let Some(resp) = hl
                            && !resp.lines.is_empty()
                        {
                            UiNode::RichText {
                                spans: styled_lines_to_inline_spans(&resp.lines),
                                size: TextSize::Sm,
                                quote_bar: false,
                                indent_level: 0,
                                prefix: None,
                                checked: None,
                                monospace: true,
                                margin_top: 0.0,
                                margin_bottom: 0.0,
                                line_height: Some(1.55),
                                bottom_divider: false,
                            }
                        } else {
                            UiNode::Text {
                                text: code.clone(),
                                size: TextSize::Sm,
                                weight: TextWeight::Normal,
                                tone: UiTone::Default,
                                monospace: true,
                                font_family: None,
                                selectable: true,
                                truncate: false,
                            }
                        };
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: code.clone(),
                            on_click: None,
                            content: UiNode::Stack {
                                direction: Direction::Column,
                                gap: 0.0,
                                padding: 14.0,
                                align: Align::Stretch,
                                justify: Justify::Start,
                                surface: SurfaceStyle::Code,
                                border: true,
                                rounded: true,
                                fill: false,
                                max_width: None,
                                children: vec![UiNode::Scroll {
                                    id: format!("html-code-scroll-{idx}"),
                                    horizontal: true,
                                    child: Box::new(code_node),
                                }],
                            },
                        });
                    }
                }
            }

            let sidebar = (!toc_items.is_empty()).then(|| {
                outline_sidebar(
                    "html-toc",
                    "html-toc-list",
                    s.outline,
                    220.0,
                    360.0,
                    toc_items,
                    Some(s.no_headings.to_string()),
                )
            });

            (
                UiNode::VirtualList {
                    id: "html-body".to_string(),
                    items: list_items,
                    fixed_item_height: None,
                    empty_message: Some(s.empty_doc.to_string()),
                    max_content_width: None,
                    padding_x: Some(28.0),
                    padding_y: Some(24.0),
                    item_gap: Some(6.0),
                },
                sidebar,
            )
        }
    };

    let sz = format_bytes(probe.file_size);
    let subtitle = if let Some(blocks_len) = block_count {
        match locale {
            Locale::ZhCn => format!("{format_label} · {sz} · {blocks_len} 个内容块"),
            Locale::ZhTw => format!("{format_label} · {sz} · {blocks_len} 個區塊"),
            Locale::Ja => format!("{format_label} · {sz} · {blocks_len} ブロック"),
            Locale::En => format!("{format_label} · {sz} · {blocks_len} blocks"),
        }
    } else {
        let lines = html.lines().count();
        match locale {
            Locale::ZhCn | Locale::ZhTw | Locale::Ja => {
                format!("{format_label} · {sz} · {lines} 行")
            }
            Locale::En => format!("{format_label} · {sz} · {lines} lines"),
        }
    };

    let mut view = PluginView::new("dev.glimpse.html", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Globe);
    view.subtitle = Some(subtitle);
    view.session_state = serde_json::to_string(session).ok();
    if session.mode.is_some() {
        view.set_persisted_pref("mode", Some(mode.to_string()));
    }
    view.left_sidebar = left_sidebar;
    view.default_copy = Some(DefaultCopy::Text {
        text: html.to_string(),
        toast: None,
    });

    view.header_items.push(HeaderItem::Segmented {
        id: "html-mode".to_string(),
        selected: mode.to_string(),
        options: vec![
            SegmentOption {
                value: "fast".to_string(),
                icon: Some(IconToken::Eye),
                label: s.mode_fast.to_string(),
                tooltip: Some(s.mode_fast_tip.to_string()),
                action: EventTarget::plugin_with("mode", "fast"),
            },
            SegmentOption {
                value: "webview".to_string(),
                icon: Some(IconToken::Globe),
                label: s.mode_webview.to_string(),
                tooltip: Some(s.mode_webview_tip.to_string()),
                action: EventTarget::plugin_with("mode", "webview"),
            },
            SegmentOption {
                value: "source".to_string(),
                icon: Some(IconToken::Code),
                label: s.mode_source.to_string(),
                tooltip: Some(s.mode_source_tip.to_string()),
                action: EventTarget::plugin_with("mode", "source"),
            },
        ],
    });
    if mode == "source" {
        view.header_items.extend(source_toolbar_items(locale));
    }

    let mut st_fmt = StatusItem::left("html-fmt", format_label);
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if truncated {
        let mut st_trunc = StatusItem::left("html-trunc", s.truncated);
        st_trunc.tone = UiTone::Warning;
        st_trunc.priority = 20;
        view.status_items.push(st_trunc);
    }

    let mut fields = vec![
        InspectorField::kv(s.prop_type, format_label),
        InspectorField::kv(s.prop_size, sz),
    ];
    if let Some(blocks_len) = block_count {
        fields.push(InspectorField::kv(s.prop_blocks, blocks_len.to_string()));
    }
    if let Some(t) = page_title {
        fields.insert(0, InspectorField::kv(s.prop_title, t));
    }
    view.inspector_sections.push(InspectorSection {
        id: "html-details".to_string(),
        title: s.inspector_title.to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::*;
    use glimpse_plugin_sdk::{InlineSpan, TableAlignment};
    use std::fs;

    #[test]
    fn parses_html_headings_links_lists_and_tables() {
        let html = r#"
<!DOCTYPE html>
<html>
<head><title>Hello Glimpse</title><style>body { color: red; }</style></head>
<body>
  <h1>Welcome <code>v2</code></h1>
  <p>Visit <a href="https://example.com"><strong>Glimpse</strong></a> with <code>Rust</code>.</p>
  <ul><li>Fast<ul><li>Nested</li></ul></li><li>Modular</li></ul>
  <table><tr><th align="center">Key</th><th>Val</th></tr><tr><td><code>A</code></td><td><strong>1</strong></td></tr></table>
</body>
</html>
"#;
        let (title, blocks, truncated) =
            parse_html_to_blocks(html, None, &CancelToken::new()).unwrap();
        assert!(!truncated);
        assert_eq!(title.as_deref(), Some("Hello Glimpse"));
        assert!(blocks.iter().any(|b| matches!(
            b,
            HtmlBlock::Heading { level: 1, spans }
                if spans_plain_text(spans) == "Welcome v2"
                    && spans.iter().any(|s| matches!(s, InlineSpan::Code { text } if text == "v2"))
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            HtmlBlock::ListItem { depth: 1, spans, .. }
                if spans_plain_text(spans) == "Nested"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            HtmlBlock::Table { headers, rows, alignments }
                if headers.iter().map(|c| spans_plain_text(c)).collect::<Vec<_>>() == ["Key", "Val"]
                    && rows.len() == 1
                    && alignments.first() == Some(&TableAlignment::Center)
                    && rows[0][0].iter().any(|s| matches!(s, InlineSpan::Code { text } if text == "A"))
                    && rows[0][1].iter().any(|s| matches!(s, InlineSpan::Bold { text } if text == "1"))
        )));
    }

    #[test]
    fn parses_url_internet_shortcut() {
        let dir = std::env::temp_dir().join(format!("glimpse-url-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("site.url");
        fs::write(
            &path,
            "[InternetShortcut]\nURL=https://github.com/RainVice/glimpse\n",
        )
        .unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_html(
            &probe,
            &HtmlSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match view.body {
            UiNode::WebFrame {
                source: WebFrameSource::Url { url },
                ..
            } => {
                assert_eq!(url, "https://github.com/RainVice/glimpse");
            }
            other => panic!("expected WebFrame Url body, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounds_oversized_html_reads() {
        let dir = std::env::temp_dir().join(format!("glimpse-html-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.html");
        let mut content = String::from("<html><body><h1>Big</h1><p>");
        content.push_str(&"a".repeat(MAX_HTML_BYTES + 8192));
        content.push_str("</p></body></html>");
        fs::write(&path, content).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_html(
            &probe,
            &HtmlSession {
                mode: Some("source".to_string()),
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match view.body {
            UiNode::VirtualText { content, .. } => {
                assert_eq!(content.len(), MAX_HTML_BYTES);
            }
            other => panic!("expected VirtualText source body, got {other:?}"),
        }
        assert_eq!(
            view.persist_prefs.get("mode"),
            Some(&Some("source".to_string()))
        );
        assert!(view.status_items.iter().any(|s| s.id == "html-trunc"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn honors_plugin_prefs_and_emits_rich_table_in_fast_mode() {
        let dir = std::env::temp_dir().join(format!("glimpse-html-pref-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.html");
        fs::write(
            &path,
            "<html><head><title>Spec &amp; Notes</title></head><body><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table></body></html>",
        )
        .unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let mut prefs = std::collections::BTreeMap::new();
        prefs.insert("mode".to_string(), "webview".to_string());
        let ctx = RenderContext::default().with_plugin_prefs(prefs);

        // Initial open reads persisted webview preference without re-writing persist_prefs.
        let wv_view = open_html(
            &probe,
            &HtmlSession::default(),
            &ctx,
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(wv_view.body, UiNode::WebFrame { .. }));
        assert!(wv_view.persist_prefs.is_empty());

        // Fast mode emits native UiNode::RichTable.
        let fast_view = open_html(
            &probe,
            &HtmlSession {
                mode: Some("fast".to_string()),
            },
            &ctx,
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(
            fast_view.persist_prefs.get("mode"),
            Some(&Some("fast".to_string()))
        );
        match fast_view.body {
            UiNode::VirtualList { items, .. } => {
                assert!(
                    items
                        .iter()
                        .any(|i| matches!(i.content, UiNode::RichTable { .. }))
                );
            }
            other => panic!("expected VirtualList fast reader body, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
