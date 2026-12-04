use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HighlightResponse, HostBridge, HostEffect, IconToken, InlineSpan,
    InspectorField, InspectorSection, Justify, ListItem, Locale, MediaSource, PluginView,
    RenderContext, SegmentOption, SidebarSlot, StatusItem, StyledSpan, SurfaceStyle,
    TableAlignment, TextSize, TextWeight, UiNode, UiTone, WebFrameSource, cap, format_bytes,
    resolve_local_asset_path, spans_plain_text,
};
use serde::{Deserialize, Serialize};

const MAX_HTML_BYTES: usize = 512 * 1024;
const MAX_LNK_BYTES: usize = 256 * 1024;
const MAX_URL_BYTES: usize = 64 * 1024;
const MAX_BLOCKS: usize = 4_000;

struct HtmlStrings {
    win_shortcut: &'static str,
    win_shortcut_type: &'static str,
    win_shortcut_unresolved: &'static str,
    net_shortcut: &'static str,
    net_shortcut_type: &'static str,
    net_shortcut_no_url: &'static str,
    open_browser: &'static str,
    url_copied: &'static str,
    outline: &'static str,
    no_headings: &'static str,
    empty_doc: &'static str,
    mode_fast: &'static str,
    mode_fast_tip: &'static str,
    mode_webview: &'static str,
    mode_webview_tip: &'static str,
    mode_source: &'static str,
    mode_source_tip: &'static str,
    wrap_tip: &'static str,
    minimap_tip: &'static str,
    truncated: &'static str,
    inspector_title: &'static str,
    prop_title: &'static str,
    prop_type: &'static str,
    prop_target: &'static str,
    prop_size: &'static str,
    prop_blocks: &'static str,
}

fn html_strings(locale: Locale) -> HtmlStrings {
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
            wrap_tip: "切换自动换行 (Alt+Z)",
            minimap_tip: "切换迷你地图",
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
            wrap_tip: "切換自動換行 (Alt+Z)",
            minimap_tip: "切換迷你地圖",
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
            wrap_tip: "折り返し切替 (Alt+Z)",
            minimap_tip: "ミニマップ切替",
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
            wrap_tip: "Toggle Word Wrap (Alt+Z)",
            minimap_tip: "Toggle Minimap",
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlSession {
    pub mode: String,
}

impl Default for HtmlSession {
    fn default() -> Self {
        Self {
            mode: "fast".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
enum HtmlBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    BlockQuote {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        code: String,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        depth: u8,
        spans: Vec<InlineSpan>,
    },
    Rule,
    Table {
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        alignments: Vec<TableAlignment>,
    },
    Image {
        alt: String,
        src: String,
        resolved_path: Option<String>,
    },
}

fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<(Vec<u8>, bool)> {
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn resolve_asset(src: &str, base_dir: Option<&Path>) -> Option<String> {
    base_dir.and_then(|dir| resolve_local_asset_path(dir, src))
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
        Some("lnk") => decode_lnk_shortcut(probe, locale),
        Some("url") => decode_url_shortcut(probe, locale),
        Some("mhtml" | "mht") => decode_mhtml(probe, session, ctx, host, cancel),
        _ => decode_html_file(probe, session, ctx, host, cancel),
    }
}

fn decode_lnk_shortcut(probe: &FileProbe, locale: Locale) -> Result<PluginView> {
    let s = html_strings(locale);
    let (bytes, _) = read_file_bounded(&probe.path, MAX_LNK_BYTES)?;
    let target = parse_lnk_target(&bytes, probe.path.parent());

    if let Some(target_path) = target {
        let redirect_msg = match locale {
            Locale::ZhCn => format!("正在跳转到 {target_path}…"),
            Locale::ZhTw => format!("正在跳轉至 {target_path}…"),
            Locale::Ja => format!("{target_path} へリダイレクト中…"),
            Locale::En => format!("Redirecting to {target_path}…"),
        };
        let mut view = PluginView::new(
            "dev.glimpse.html",
            probe.file_name.clone(),
            UiNode::muted_text(redirect_msg),
        );
        view.title_icon = Some(IconToken::ExternalLink);
        view.subtitle = Some(format!("{} → {target_path}", s.win_shortcut));
        view.redirect_path = Some(PathBuf::from(&target_path));
        view.inspector_sections.push(InspectorSection {
            id: "lnk-details".to_string(),
            title: s.win_shortcut.to_string(),
            priority: 20,
            fields: vec![
                InspectorField::kv(s.prop_type, s.win_shortcut_type),
                InspectorField::copyable(s.prop_target, target_path),
                InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
            ],
        });
        return Ok(view);
    }

    let body = UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 24.0,
        align: Align::Center,
        justify: Justify::Center,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![UiNode::Stack {
            direction: Direction::Column,
            gap: 8.0,
            padding: 20.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(460.0),
            children: vec![
                UiNode::Text {
                    text: probe.file_name.clone(),
                    size: TextSize::Md,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
                UiNode::Text {
                    text: s.win_shortcut_unresolved.to_string(),
                    size: TextSize::Sm,
                    weight: TextWeight::Normal,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
            ],
        }],
    };
    let mut view = PluginView::new("dev.glimpse.html", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::ExternalLink);
    view.subtitle = Some(format!(
        "{} · {}",
        s.win_shortcut,
        format_bytes(probe.file_size)
    ));
    view.inspector_sections.push(InspectorSection {
        id: "lnk-details".to_string(),
        title: s.win_shortcut.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv(s.prop_type, s.win_shortcut_type),
            InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
        ],
    });
    Ok(view)
}

/// Pure-Rust Microsoft Shell Link (`.lnk`) binary parser (MS-SHLLINK).
fn parse_lnk_target(data: &[u8], shortcut_dir: Option<&Path>) -> Option<String> {
    if data.len() < 76 || u32::from_le_bytes([data[0], data[1], data[2], data[3]]) != 0x0000_004C {
        return None;
    }
    let link_flags = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    let has_link_target_id_list = (link_flags & 0x01) != 0;
    let has_link_info = (link_flags & 0x02) != 0;
    let has_name = (link_flags & 0x04) != 0;
    let has_relative_path = (link_flags & 0x08) != 0;
    let is_unicode = (link_flags & 0x80) != 0;

    let mut pos = 76usize;

    if has_link_target_id_list {
        if pos + 2 > data.len() {
            return None;
        }
        let id_list_size = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos = pos.checked_add(2 + id_list_size)?;
    }

    if has_link_info && pos + 28 <= data.len() {
        let info_start = pos;
        let info_size =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let info_hdr_size =
            u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                as usize;
        let info_flags =
            u32::from_le_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);

        if info_size >= 28 && info_start + info_size <= data.len() {
            let info_slice = &data[info_start..info_start + info_size];
            if (info_flags & 0x01) != 0 {
                if info_hdr_size >= 0x24 && info_slice.len() >= 36 {
                    let uni_base_off = u32::from_le_bytes([
                        info_slice[28],
                        info_slice[29],
                        info_slice[30],
                        info_slice[31],
                    ]) as usize;
                    let uni_suffix_off = u32::from_le_bytes([
                        info_slice[32],
                        info_slice[33],
                        info_slice[34],
                        info_slice[35],
                    ]) as usize;
                    if let Some(base) = read_utf16z(info_slice, uni_base_off) {
                        let suffix = read_utf16z(info_slice, uni_suffix_off).unwrap_or_default();
                        let full = format!("{base}{suffix}");
                        if !full.is_empty() {
                            return Some(full);
                        }
                    }
                }
                let local_base_off = u32::from_le_bytes([
                    info_slice[16],
                    info_slice[17],
                    info_slice[18],
                    info_slice[19],
                ]) as usize;
                let suffix_off = u32::from_le_bytes([
                    info_slice[24],
                    info_slice[25],
                    info_slice[26],
                    info_slice[27],
                ]) as usize;
                if let Some(base) = read_cstr(info_slice, local_base_off) {
                    let suffix = read_cstr(info_slice, suffix_off).unwrap_or_default();
                    let full = format!("{base}{suffix}");
                    if !full.is_empty() {
                        return Some(full);
                    }
                }
            }
            pos = info_start + info_size;
        }
    }

    if has_name {
        pos = skip_counted_string(data, pos, is_unicode)?;
    }
    if has_relative_path
        && let Some((rel, _)) = read_counted_string(data, pos, is_unicode)
        && !rel.is_empty()
    {
        if let Some(base) = shortcut_dir {
            let joined = base.join(&rel);
            return Some(joined.to_string_lossy().into_owned());
        }
        return Some(rel);
    }

    None
}

fn read_cstr(slice: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset >= slice.len() {
        return None;
    }
    let tail = &slice[offset..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

fn read_utf16z(slice: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset + 2 > slice.len() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = offset;
    while i + 1 < slice.len() {
        let u = u16::from_le_bytes([slice[i], slice[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
    }
    Some(String::from_utf16_lossy(&units))
}

fn read_counted_string(data: &[u8], pos: usize, is_unicode: bool) -> Option<(String, usize)> {
    if pos + 2 > data.len() {
        return None;
    }
    let count = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
    let start = pos + 2;
    if is_unicode {
        let byte_len = count.checked_mul(2)?;
        if start + byte_len > data.len() {
            return None;
        }
        let units: Vec<u16> = data[start..start + byte_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Some((String::from_utf16_lossy(&units), start + byte_len))
    } else {
        if start + count > data.len() {
            return None;
        }
        Some((
            String::from_utf8_lossy(&data[start..start + count]).into_owned(),
            start + count,
        ))
    }
}

fn skip_counted_string(data: &[u8], pos: usize, is_unicode: bool) -> Option<usize> {
    read_counted_string(data, pos, is_unicode).map(|(_, next)| next)
}

fn decode_url_shortcut(probe: &FileProbe, locale: Locale) -> Result<PluginView> {
    let s = html_strings(locale);
    let (raw_bytes, _) = read_file_bounded(&probe.path, MAX_URL_BYTES)?;
    let raw = String::from_utf8_lossy(&raw_bytes).into_owned();
    let url = raw
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.len() > 4 && trimmed[..4].eq_ignore_ascii_case("url=") {
                Some(trimmed[4..].trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    let body = if !url.is_empty() {
        UiNode::WebFrame {
            id: "url-frame".to_string(),
            source: WebFrameSource::Url { url: url.clone() },
            checkerboard_bg: false,
            wait_ipc_ready: false,
        }
    } else {
        UiNode::muted_text(s.net_shortcut_no_url)
    };

    let mut view = PluginView::new("dev.glimpse.html", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Globe);
    view.subtitle = Some(s.net_shortcut_type.to_string());
    if !url.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "open-browser".to_string(),
            icon: Some(IconToken::ExternalLink),
            label: Some(s.open_browser.to_string()),
            tooltip: Some(url.clone()),
            active: false,
            primary: true,
            disabled: false,
            action: EventTarget::host(HostEffect::OpenUrl { url: url.clone() }),
        });
        view.default_copy = Some(DefaultCopy::Text {
            text: url.clone(),
            toast: Some(s.url_copied.to_string()),
        });
    }
    view.inspector_sections.push(InspectorSection {
        id: "url-details".to_string(),
        title: s.net_shortcut.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv(s.prop_type, s.net_shortcut_type),
            InspectorField::copyable("URL", url),
            InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
        ],
    });
    Ok(view)
}

fn decode_mhtml(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let (raw_bytes, truncated) = read_file_bounded(&probe.path, MAX_HTML_BYTES)?;
    let raw_mhtml = String::from_utf8_lossy(&raw_bytes).into_owned();
    let html = extract_html_from_mhtml(&raw_mhtml);
    build_html_view(
        probe, &html, "MHTML", true, truncated, session, ctx, host, cancel,
    )
}

fn extract_html_from_mhtml(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if let Some(start) = lower.find("<html").or_else(|| lower.find("<!doctype")) {
        let mut snippet = &raw[start..];
        if let Some(end) = snippet.to_ascii_lowercase().find("</html>") {
            snippet = &snippet[..end + 7];
        }
        return decode_quoted_printable(snippet);
    }
    raw.to_string()
}

fn decode_quoted_printable(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len()
                && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_html_file(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let (raw_bytes, truncated) = read_file_bounded(&probe.path, MAX_HTML_BYTES)?;
    let raw_html = String::from_utf8_lossy(&raw_bytes).into_owned();
    build_html_view(
        probe, &raw_html, "HTML", false, truncated, session, ctx, host, cancel,
    )
}

fn styled_lines_to_inline_spans(lines: &[Vec<StyledSpan>]) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push(InlineSpan::Plain {
                text: "\n".to_string(),
            });
        }
        for sp in line {
            out.push(InlineSpan::Colored {
                text: sp.text.clone(),
                rgb: sp.rgb,
            });
        }
    }
    out
}

fn render_html_table_node(
    headers: &[Vec<InlineSpan>],
    rows: &[Vec<Vec<InlineSpan>>],
    alignments: &[TableAlignment],
) -> UiNode {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let mut table_rows = Vec::with_capacity(rows.len() * 2 + 2);
    if !headers.is_empty() {
        let cells: Vec<UiNode> = (0..col_count)
            .map(|c| {
                let justify = match alignments.get(c).copied().unwrap_or(TableAlignment::None) {
                    TableAlignment::Right => Justify::End,
                    TableAlignment::Center => Justify::Center,
                    _ => Justify::Start,
                };
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 0.0,
                    padding: 8.0,
                    align: Align::Center,
                    justify,
                    surface: SurfaceStyle::None,
                    border: false,
                    rounded: false,
                    fill: true,
                    max_width: None,
                    children: vec![UiNode::RichText {
                        spans: headers.get(c).cloned().unwrap_or_default(),
                        size: TextSize::Sm,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: 0.0,
                        margin_bottom: 0.0,
                        line_height: Some(1.45),
                        bottom_divider: false,
                    }],
                }
            })
            .collect();
        table_rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 2.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::Secondary,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: cells,
        });
        table_rows.push(UiNode::Divider);
    }
    for (r_idx, row) in rows.iter().enumerate() {
        if r_idx > 0 {
            table_rows.push(UiNode::Divider);
        }
        let cells: Vec<UiNode> = (0..col_count)
            .map(|c| {
                let justify = match alignments.get(c).copied().unwrap_or(TableAlignment::None) {
                    TableAlignment::Right => Justify::End,
                    TableAlignment::Center => Justify::Center,
                    _ => Justify::Start,
                };
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 0.0,
                    padding: 8.0,
                    align: Align::Center,
                    justify,
                    surface: SurfaceStyle::None,
                    border: false,
                    rounded: false,
                    fill: true,
                    max_width: None,
                    children: vec![UiNode::RichText {
                        spans: row.get(c).cloned().unwrap_or_default(),
                        size: TextSize::Sm,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: 0.0,
                        margin_bottom: 0.0,
                        line_height: Some(1.5),
                        bottom_divider: false,
                    }],
                }
            })
            .collect();
        table_rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 2.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: cells,
        });
    }
    UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 0.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: true,
        rounded: true,
        fill: false,
        max_width: None,
        children: table_rows,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_html_view(
    probe: &FileProbe,
    html: &str,
    format_label: &str,
    is_mhtml: bool,
    file_truncated: bool,
    session: &HtmlSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let locale = Locale::from_tag(&ctx.locale).unwrap_or(Locale::En);
    let s = html_strings(locale);
    let (page_title, blocks, hit_block_limit) =
        parse_html_to_blocks(html, probe.path.parent(), cancel)?;
    let truncated = file_truncated || hit_block_limit;

    let mode = match session.mode.as_str() {
        "webview" => "webview",
        "source" => "source",
        _ => "fast",
    };

    let (body, left_sidebar) = match mode {
        "webview" => {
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
            let hl_lines = host
                .call_capability::<HighlightRequest, HighlightResponse>(
                    cap::TEXT_HIGHLIGHT,
                    &HighlightRequest {
                        content: html.to_string(),
                        language_hint: Some("html".to_string()),
                        file_name: probe.file_name.clone(),
                        left_context: None,
                        max_lines: None,
                        dark_mode: ctx.dark_mode,
                    },
                )
                .ok()
                .flatten()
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
                            content: UiNode::RichText {
                                spans: spans.clone(),
                                size: TextSize::Md,
                                quote_bar: false,
                                indent_level: 0,
                                prefix: None,
                                checked: None,
                                monospace: false,
                                margin_top: 0.0,
                                margin_bottom: 6.0,
                                line_height: Some(1.66),
                                bottom_divider: false,
                            },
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
                        list_items.push(ListItem {
                            id: format!("hblk-{idx}"),
                            depth: 0,
                            selected: false,
                            searchable_text: headers
                                .iter()
                                .map(|h| spans_plain_text(h))
                                .collect::<Vec<_>>()
                                .join(" "),
                            on_click: None,
                            content: render_html_table_node(headers, rows, alignments),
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
                            },
                        });
                    }
                    HtmlBlock::CodeBlock { code } => {
                        let hl = host
                            .call_capability::<HighlightRequest, HighlightResponse>(
                                cap::TEXT_HIGHLIGHT,
                                &HighlightRequest {
                                    content: code.clone(),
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

            let sidebar = (!toc_items.is_empty()).then(|| SidebarSlot {
                id: "html-toc".to_string(),
                title: Some(s.outline.to_string()),
                default_width: 220.0,
                min_width: 150.0,
                max_width: 360.0,
                default_open: true,
                body: Box::new(UiNode::VirtualList {
                    id: "html-toc-list".to_string(),
                    items: toc_items,
                    fixed_item_height: Some(28.0),
                    empty_message: Some(s.no_headings.to_string()),
                    max_content_width: None,
                    padding_x: Some(8.0),
                    padding_y: Some(6.0),
                    item_gap: Some(1.0),
                }),
            });

            (
                UiNode::VirtualList {
                    id: "html-body".to_string(),
                    items: list_items,
                    fixed_item_height: None,
                    empty_message: Some(s.empty_doc.to_string()),
                    max_content_width: Some(780.0),
                    padding_x: Some(36.0),
                    padding_y: Some(24.0),
                    item_gap: Some(6.0),
                },
                sidebar,
            )
        }
    };

    let sz = format_bytes(probe.file_size);
    let subtitle = match locale {
        Locale::ZhCn => format!("{format_label} · {sz} · {} 个内容块", blocks.len()),
        Locale::ZhTw => format!("{format_label} · {sz} · {} 個區塊", blocks.len()),
        Locale::Ja => format!("{format_label} · {sz} · {} ブロック", blocks.len()),
        Locale::En => format!("{format_label} · {sz} · {} blocks", blocks.len()),
    };

    let mut view = PluginView::new("dev.glimpse.html", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Globe);
    view.subtitle = Some(subtitle);
    view.session_state = serde_json::to_string(&HtmlSession {
        mode: mode.to_string(),
    })
    .ok();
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
        view.header_items.push(HeaderItem::Button {
            id: "wrap".to_string(),
            icon: Some(IconToken::TextWrap),
            label: None,
            tooltip: Some(s.wrap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::host(HostEffect::ToggleWordWrap),
        });
        view.header_items.push(HeaderItem::Button {
            id: "minimap".to_string(),
            icon: Some(IconToken::Map),
            label: None,
            tooltip: Some(s.minimap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::host(HostEffect::ToggleMinimap),
        });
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
        InspectorField::kv(s.prop_blocks, blocks.len().to_string()),
    ];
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

fn push_inline_span(spans: &mut Vec<InlineSpan>, span: InlineSpan) {
    if span.text().is_empty() {
        return;
    }
    if let (Some(InlineSpan::Plain { text: prev }), InlineSpan::Plain { text: next }) =
        (spans.last_mut(), &span)
    {
        prev.push_str(next);
        return;
    }
    spans.push(span);
}

fn trim_inline_spans(mut spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    while let Some(first) = spans.first_mut() {
        if let InlineSpan::Plain { text } = first {
            let trimmed = text.trim_start();
            if trimmed.is_empty() {
                spans.remove(0);
                continue;
            }
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
        break;
    }
    while let Some(last) = spans.last_mut() {
        if let InlineSpan::Plain { text } = last {
            let trimmed = text.trim_end();
            if trimmed.is_empty() {
                spans.pop();
                continue;
            }
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
        break;
    }
    spans
}

fn push_html_block(blocks: &mut Vec<HtmlBlock>, block: HtmlBlock, hit_limit: &mut bool) {
    if blocks.len() < MAX_BLOCKS {
        blocks.push(block);
    } else {
        *hit_limit = true;
    }
}

fn parse_html_align(attrs: &str) -> TableAlignment {
    match extract_attr(attrs, "align")
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("left") => TableAlignment::Left,
        Some("center") => TableAlignment::Center,
        Some("right") => TableAlignment::Right,
        _ => TableAlignment::None,
    }
}

fn has_non_empty_spans(spans: &[InlineSpan]) -> bool {
    spans.iter().any(|s| !s.text().trim().is_empty())
}

/// Lightweight, resilient pure-Rust HTML-to-blocks parser supporting headings,
/// paragraphs with inline bold/italic/code/strike/links, nested lists, rich tables,
/// preformatted code blocks, blockquotes, horizontal rules, and local images.
fn parse_html_to_blocks(
    html: &str,
    base_dir: Option<&Path>,
    cancel: &CancelToken,
) -> Result<(Option<String>, Vec<HtmlBlock>, bool)> {
    let mut blocks = Vec::new();
    let mut hit_block_limit = false;
    let mut page_title: Option<String> = None;

    let mut skip_depth = 0usize; // <script>, <style>, <noscript>, <svg>
    let mut in_title = false;
    let mut title_buf = String::new();
    let mut in_pre = false;
    let mut pre_buf = String::new();

    let mut heading_level: Option<u8> = None;
    let mut in_blockquote = false;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut li_depth = 0usize;
    let mut in_table = false;
    let mut table_alignments: Vec<TableAlignment> = Vec::new();
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut cur_row: Vec<Vec<InlineSpan>> = Vec::new();
    let mut cur_row_alignments: Vec<TableAlignment> = Vec::new();
    let mut cur_row_is_header = false;

    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut active_href: Option<String> = None;

    let mut spans: Vec<InlineSpan> = Vec::new();

    let reset_inline = |bold: &mut usize,
                        italic: &mut usize,
                        code: &mut usize,
                        strike: &mut usize,
                        href: &mut Option<String>| {
        *bold = 0;
        *italic = 0;
        *code = 0;
        *strike = 0;
        *href = None;
    };

    let flush_paragraph =
        |blocks: &mut Vec<HtmlBlock>, hit_limit: &mut bool, sp: &mut Vec<InlineSpan>| {
            let trimmed = trim_inline_spans(std::mem::take(sp));
            if has_non_empty_spans(&trimmed) {
                push_html_block(blocks, HtmlBlock::Paragraph { spans: trimmed }, hit_limit);
            }
        };

    let flush_list_item = |blocks: &mut Vec<HtmlBlock>,
                           hit_limit: &mut bool,
                           list_stack: &mut [Option<u64>],
                           sp: &mut Vec<InlineSpan>| {
        let trimmed = trim_inline_spans(std::mem::take(sp));
        if has_non_empty_spans(&trimmed) {
            let depth = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
            let (ordered, index) = match list_stack.last_mut() {
                Some(Some(n)) => {
                    let cur = *n;
                    *n += 1;
                    (true, Some(cur))
                }
                _ => (false, None),
            };
            push_html_block(
                blocks,
                HtmlBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    spans: trimmed,
                },
                hit_limit,
            );
        }
    };

    let bytes = html.as_bytes();
    let mut i = 0;

    while i < bytes.len() && !hit_block_limit {
        if cancel.is_cancelled() {
            bail!("html parse cancelled");
        }

        if bytes[i] == b'<' {
            // HTML comment `<!-- ... -->`
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                    continue;
                }
                break;
            }

            let Some(rel_end) = html[i..].find('>') else {
                break;
            };
            let raw_tag = &html[i + 1..i + rel_end];
            i += rel_end + 1;

            let trimmed_tag = raw_tag.trim();
            if trimmed_tag.is_empty()
                || trimmed_tag.starts_with('!')
                || trimmed_tag.starts_with('?')
            {
                continue;
            }

            let is_closing = trimmed_tag.starts_with('/');
            let tag_inner = trimmed_tag
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let tag_name_end = tag_inner
                .find(|c: char| c.is_whitespace())
                .unwrap_or(tag_inner.len());
            let tag_name = tag_inner[..tag_name_end].to_ascii_lowercase();
            let attrs = &tag_inner[tag_name_end..];

            if matches!(tag_name.as_str(), "script" | "style" | "noscript" | "svg") {
                if is_closing {
                    skip_depth = skip_depth.saturating_sub(1);
                } else if !trimmed_tag.ends_with('/') {
                    skip_depth += 1;
                }
                continue;
            }
            if skip_depth > 0 {
                continue;
            }

            if tag_name == "title" {
                if is_closing {
                    in_title = false;
                    let t = collapse_ws(&title_buf);
                    if !t.is_empty() {
                        page_title = Some(t);
                    }
                    title_buf.clear();
                } else {
                    in_title = true;
                    title_buf.clear();
                }
                continue;
            }

            if tag_name == "pre" {
                if is_closing {
                    in_pre = false;
                    let code = decode_html_entities(&pre_buf)
                        .trim_matches('\n')
                        .to_string();
                    if !code.is_empty() {
                        push_html_block(
                            &mut blocks,
                            HtmlBlock::CodeBlock { code },
                            &mut hit_block_limit,
                        );
                    }
                    pre_buf.clear();
                } else {
                    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    reset_inline(
                        &mut bold_depth,
                        &mut italic_depth,
                        &mut code_depth,
                        &mut strike_depth,
                        &mut active_href,
                    );
                    in_pre = true;
                    pre_buf.clear();
                }
                continue;
            }
            if in_pre {
                continue;
            }

            match tag_name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let lvl = tag_name.as_bytes()[1] - b'0';
                    if is_closing {
                        let heading_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&heading_spans) {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::Heading {
                                    level: heading_level.take().unwrap_or(lvl),
                                    spans: heading_spans,
                                },
                                &mut hit_block_limit,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        heading_level = Some(lvl);
                    }
                }
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" => {
                    if li_depth == 0 && !in_table && !in_blockquote && heading_level.is_none() {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    }
                }
                "br" => {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
                "hr" => {
                    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    push_html_block(&mut blocks, HtmlBlock::Rule, &mut hit_block_limit);
                }
                "blockquote" => {
                    if is_closing {
                        in_blockquote = false;
                        let quote_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&quote_spans) {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::BlockQuote { spans: quote_spans },
                                &mut hit_block_limit,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        in_blockquote = true;
                    }
                }
                "ul" | "ol" => {
                    if is_closing {
                        list_stack.pop();
                    } else {
                        if li_depth > 0 {
                            flush_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut spans,
                            );
                        } else {
                            flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        }
                        list_stack.push(if tag_name == "ol" { Some(1) } else { None });
                    }
                }
                "li" => {
                    if is_closing {
                        flush_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut spans,
                        );
                        li_depth = li_depth.saturating_sub(1);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        if li_depth == 0 {
                            flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        } else {
                            flush_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut spans,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        li_depth += 1;
                    }
                }
                "table" => {
                    if is_closing {
                        in_table = false;
                        if !table_headers.is_empty() || !table_rows.is_empty() {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::Table {
                                    headers: std::mem::take(&mut table_headers),
                                    rows: std::mem::take(&mut table_rows),
                                    alignments: std::mem::take(&mut table_alignments),
                                },
                                &mut hit_block_limit,
                            );
                        }
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        in_table = true;
                        table_alignments.clear();
                        table_headers.clear();
                        table_rows.clear();
                    }
                }
                "tr" => {
                    if is_closing {
                        if !cur_row.is_empty() {
                            if cur_row_is_header && table_headers.is_empty() {
                                table_headers = std::mem::take(&mut cur_row);
                                if cur_row_alignments
                                    .iter()
                                    .any(|a| *a != TableAlignment::None)
                                {
                                    table_alignments = std::mem::take(&mut cur_row_alignments);
                                } else {
                                    cur_row_alignments.clear();
                                }
                            } else {
                                table_rows.push(std::mem::take(&mut cur_row));
                                cur_row_alignments.clear();
                            }
                        }
                        cur_row_is_header = false;
                    } else {
                        cur_row.clear();
                        cur_row_alignments.clear();
                        cur_row_is_header = false;
                    }
                }
                "th" | "td" => {
                    if is_closing {
                        cur_row.push(trim_inline_spans(std::mem::take(&mut spans)));
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        if tag_name == "th" {
                            cur_row_is_header = true;
                        }
                        cur_row_alignments.push(parse_html_align(attrs));
                        spans.clear();
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    }
                }
                "img" => {
                    if !in_table && let Some(src) = extract_attr(attrs, "src") {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        let alt = extract_attr(attrs, "alt").unwrap_or_default();
                        let resolved_path = resolve_asset(&src, base_dir);
                        push_html_block(
                            &mut blocks,
                            HtmlBlock::Image {
                                alt,
                                src,
                                resolved_path,
                            },
                            &mut hit_block_limit,
                        );
                    }
                }
                "b" | "strong" => {
                    if is_closing {
                        bold_depth = bold_depth.saturating_sub(1);
                    } else {
                        bold_depth += 1;
                    }
                }
                "i" | "em" => {
                    if is_closing {
                        italic_depth = italic_depth.saturating_sub(1);
                    } else {
                        italic_depth += 1;
                    }
                }
                "code" | "kbd" => {
                    if is_closing {
                        code_depth = code_depth.saturating_sub(1);
                    } else {
                        code_depth += 1;
                    }
                }
                "s" | "del" | "strike" => {
                    if is_closing {
                        strike_depth = strike_depth.saturating_sub(1);
                    } else {
                        strike_depth += 1;
                    }
                }
                "a" => {
                    if is_closing {
                        active_href = None;
                    } else {
                        active_href = extract_attr(attrs, "href");
                    }
                }
                _ => {}
            }
        } else {
            let next_tag = html[i..].find('<').map(|o| i + o).unwrap_or(html.len());
            let raw_text = &html[i..next_tag];
            i = next_tag;

            if skip_depth > 0 {
                continue;
            }
            if in_title {
                title_buf.push_str(&decode_html_entities(raw_text));
                continue;
            }
            if in_pre {
                pre_buf.push_str(raw_text);
                continue;
            }

            let decoded = decode_html_entities(raw_text);
            let normalized = collapse_inline_ws(&decoded);
            if normalized.is_empty() {
                continue;
            }

            let span = if let Some(url) = &active_href {
                InlineSpan::Link {
                    text: normalized,
                    url: url.clone(),
                }
            } else if code_depth > 0 {
                InlineSpan::Code { text: normalized }
            } else if strike_depth > 0 {
                InlineSpan::Strike { text: normalized }
            } else if bold_depth > 0 && italic_depth > 0 {
                InlineSpan::BoldItalic { text: normalized }
            } else if bold_depth > 0 {
                InlineSpan::Bold { text: normalized }
            } else if italic_depth > 0 {
                InlineSpan::Italic { text: normalized }
            } else {
                InlineSpan::Plain { text: normalized }
            };
            push_inline_span(&mut spans, span);
        }
    }

    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
    Ok((page_title, blocks, hit_block_limit))
}

fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let needle = name.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i + needle.len() < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let prev_ok = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\r' | b'\n');
        if prev_ok && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let mut k = i + needle.len();
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'=' {
                k += 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if let Some(&q) = bytes.get(k)
                    && (q == b'"' || q == b'\'')
                {
                    let start = k + 1;
                    if let Some(rel_end) = bytes[start..].iter().position(|&c| c == q) {
                        return Some(attrs[start..start + rel_end].to_string());
                    }
                } else {
                    let start = k;
                    while k < bytes.len()
                        && !bytes[k].is_ascii_whitespace()
                        && !matches!(bytes[k], b'>' | b'/')
                    {
                        k += 1;
                    }
                    if k > start {
                        return Some(attrs[start..k].to_string());
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_attr(attrs: &str, name: &str) -> Option<String> {
    extract_html_attr(attrs, name).map(|v| decode_html_entities(&v))
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_inline_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.trim().is_empty() {
        String::new()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                mode: "source".to_string(),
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
        assert!(view.status_items.iter().any(|s| s.id == "html-trunc"));
        let _ = fs::remove_dir_all(&dir);
    }
}
