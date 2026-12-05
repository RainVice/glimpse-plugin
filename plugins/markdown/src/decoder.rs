use std::path::Path;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    i18n::locale_of,
    io::{decode_text_auto, read_bounded},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HighlightResponse, HostBridge, HostEffect, IconToken, InlineSpan,
    InspectorField, InspectorSection, Justify, ListItem, Locale, MediaSource, PluginView,
    RenderContext, SegmentOption, SidebarSlot, StatusItem, StyledSpan, SurfaceStyle,
    TableAlignment, TextSize, TextWeight, UiNode, UiTone, cap, format_bytes,
    resolve_local_asset_path, spans_plain_text,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::converters::convert_to_markdown;

const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;
const MAX_BLOCKS: usize = 4_000;

struct MdStrings {
    preview: &'static str,
    preview_tip: &'static str,
    source: &'static str,
    source_tip: &'static str,
    wrap_tip: &'static str,
    minimap_tip: &'static str,
    outline: &'static str,
    no_headings: &'static str,
    empty_doc: &'static str,
    copy: &'static str,
    copy_code_tip: &'static str,
    code_copied: &'static str,
    diagram: &'static str,
    mermaid_toggle_tip: &'static str,
    mermaid_note: &'static str,
    code_fallback_lang: &'static str,
    truncated: &'static str,
    inspector_title: &'static str,
    prop_type: &'static str,
    prop_size: &'static str,
    prop_headings: &'static str,
    prop_blocks: &'static str,
}

fn md_strings(locale: Locale) -> MdStrings {
    match locale {
        Locale::ZhCn => MdStrings {
            preview: "预览",
            preview_tip: "渲染后的 Markdown 预览",
            source: "源码",
            source_tip: "原始 Markdown 源码",
            wrap_tip: "切换自动换行 (Alt+Z)",
            minimap_tip: "切换迷你地图",
            outline: "目录大纲",
            no_headings: "无标题",
            empty_doc: "空白 Markdown 文档",
            copy: "复制",
            copy_code_tip: "复制代码块",
            code_copied: "代码已复制",
            diagram: "图表",
            mermaid_toggle_tip: "切换 Mermaid 图表与源码",
            mermaid_note: "Mermaid 提示",
            code_fallback_lang: "纯文本",
            truncated: "已截断",
            inspector_title: "Markdown 文档",
            prop_type: "类型",
            prop_size: "大小",
            prop_headings: "标题数",
            prop_blocks: "内容块",
        },
        Locale::ZhTw => MdStrings {
            preview: "預覽",
            preview_tip: "渲染後的 Markdown 預覽",
            source: "原始碼",
            source_tip: "原始 Markdown 內容",
            wrap_tip: "切換自動換行 (Alt+Z)",
            minimap_tip: "切換迷你地圖",
            outline: "目錄大綱",
            no_headings: "無標題",
            empty_doc: "空白 Markdown 文件",
            copy: "複製",
            copy_code_tip: "複製程式碼區塊",
            code_copied: "程式碼已複製",
            diagram: "圖表",
            mermaid_toggle_tip: "切換 Mermaid 圖表與原始碼",
            mermaid_note: "Mermaid 提示",
            code_fallback_lang: "純文字",
            truncated: "已截斷",
            inspector_title: "Markdown 文件",
            prop_type: "類型",
            prop_size: "大小",
            prop_headings: "標題數",
            prop_blocks: "內容區塊",
        },
        Locale::Ja => MdStrings {
            preview: "プレビュー",
            preview_tip: "レンダリング済み Markdown プレビュー",
            source: "ソース",
            source_tip: "Markdown ソースコード",
            wrap_tip: "折り返し切替 (Alt+Z)",
            minimap_tip: "ミニマップ切替",
            outline: "目次",
            no_headings: "見出しなし",
            empty_doc: "空の Markdown ドキュメント",
            copy: "コピー",
            copy_code_tip: "コードブロックをコピー",
            code_copied: "コードをコピーしました",
            diagram: "図表",
            mermaid_toggle_tip: "Mermaid 図表とソースを切替",
            mermaid_note: "Mermaid 注記",
            code_fallback_lang: "テキスト",
            truncated: "切り詰め済み",
            inspector_title: "Markdown ドキュメント",
            prop_type: "種類",
            prop_size: "サイズ",
            prop_headings: "見出し数",
            prop_blocks: "ブロック数",
        },
        Locale::En => MdStrings {
            preview: "Preview",
            preview_tip: "Rendered Markdown preview",
            source: "Source",
            source_tip: "Raw Markdown source",
            wrap_tip: "Toggle Word Wrap (Alt+Z)",
            minimap_tip: "Toggle Minimap",
            outline: "Outline",
            no_headings: "No headings",
            empty_doc: "Empty Markdown document",
            copy: "Copy",
            copy_code_tip: "Copy code block",
            code_copied: "Code copied",
            diagram: "Diagram",
            mermaid_toggle_tip: "Switch between Mermaid diagram and source",
            mermaid_note: "Mermaid note",
            code_fallback_lang: "Text",
            truncated: "Truncated",
            inspector_title: "Markdown Document",
            prop_type: "Type",
            prop_size: "Size",
            prop_headings: "Headings",
            prop_blocks: "Blocks",
        },
    }
}

fn format_md_counts(locale: Locale, headings: usize, blocks: usize) -> String {
    match locale {
        Locale::ZhCn => format!("{headings} 个标题 · {blocks} 个内容块"),
        Locale::ZhTw => format!("{headings} 個標題 · {blocks} 個區塊"),
        Locale::Ja => format!("見出し {headings} · {blocks} ブロック"),
        Locale::En => format!("{headings} headings · {blocks} blocks"),
    }
}

fn format_md_subtitle(locale: Locale, label: &str, size: u64, blocks: usize) -> String {
    let sz = format_bytes(size);
    match locale {
        Locale::ZhCn => format!("{label} · {sz} · {blocks} 个内容块"),
        Locale::ZhTw => format!("{label} · {sz} · {blocks} 個區塊"),
        Locale::Ja => format!("{label} · {sz} · {blocks} ブロック"),
        Locale::En => format!("{label} · {sz} · {blocks} blocks"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkdownSession {
    pub mode: String,
    pub mermaid_source_blocks: Vec<usize>,
}

impl Default for MarkdownSession {
    fn default() -> Self {
        Self {
            mode: "rendered".to_string(),
            mermaid_source_blocks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum MarkdownBlock {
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
        language: Option<String>,
        code: String,
        rendered_svg: Option<String>,
        render_error: Option<String>,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        depth: u8,
        checked: Option<bool>,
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

fn looks_like_mermaid(content: &str) -> bool {
    for raw_line in content.lines().take(24) {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}');
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        return lower.starts_with("flowchart ")
            || lower == "flowchart"
            || lower.starts_with("graph ")
            || lower == "sequencediagram"
            || lower.starts_with("sequencediagram ")
            || lower == "classdiagram"
            || lower.starts_with("classdiagram ")
            || lower == "statediagram"
            || lower.starts_with("statediagram-v2")
            || lower == "erdiagram"
            || lower == "gantt"
            || lower == "pie"
            || lower.starts_with("pie ")
            || lower == "mindmap"
            || lower == "gitgraph"
            || lower == "timeline"
            || lower == "journey"
            || lower.starts_with("quadrantchart")
            || lower.starts_with("requirementdiagram")
            || lower.starts_with("c4context")
            || lower.starts_with("xychart-beta")
            || lower.starts_with("block-beta")
            || lower.starts_with("sankey-beta")
            || lower.starts_with("packet-beta");
    }
    false
}

fn resolve_asset(src: &str, base_dir: Option<&Path>) -> Option<String> {
    base_dir.and_then(|dir| resolve_local_asset_path(dir, src))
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

fn boldify_header_spans(spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    spans
        .into_iter()
        .map(|sp| match sp {
            InlineSpan::Plain { text } => InlineSpan::Bold { text },
            InlineSpan::Italic { text } => InlineSpan::BoldItalic { text },
            other => other,
        })
        .collect()
}

fn render_markdown_table_node(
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
        let header_cells: Vec<UiNode> = (0..col_count)
            .map(|c| {
                let spans = boldify_header_spans(headers.get(c).cloned().unwrap_or_default());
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
                        spans,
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
            children: header_cells,
        });
        table_rows.push(UiNode::Divider);
    }

    for (r_idx, row) in rows.iter().enumerate() {
        if r_idx > 0 {
            table_rows.push(UiNode::Divider);
        }
        let cells: Vec<UiNode> = (0..col_count)
            .map(|c| {
                let spans = row.get(c).cloned().unwrap_or_default();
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
                        spans,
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

/// Merges adjacent `BlockQuote` blocks so multi-line / multi-paragraph quotes render as one
/// cohesive editorial callout with a single continuous left rule.
fn merge_adjacent_blockquotes(blocks: Vec<MarkdownBlock>) -> Vec<MarkdownBlock> {
    let mut merged: Vec<MarkdownBlock> = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let MarkdownBlock::BlockQuote { spans } = block {
            if let Some(MarkdownBlock::BlockQuote { spans: prev_spans }) = merged.last_mut() {
                prev_spans.push(InlineSpan::Plain {
                    text: "\n".to_string(),
                });
                prev_spans.extend(spans);
            } else {
                merged.push(MarkdownBlock::BlockQuote { spans });
            }
        } else {
            merged.push(block);
        }
    }
    merged
}

pub fn open_markdown(
    probe: &FileProbe,
    session: &MarkdownSession,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("markdown plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("markdown decode cancelled");
    }

    let locale = locale_of(ctx);
    let s = md_strings(locale);

    let (raw_bytes, file_truncated) = read_bounded(&probe.path, MAX_MARKDOWN_BYTES, cancel)?;
    let (raw_source, _encoding) = decode_text_auto(&raw_bytes);
    let ext = probe.extension.as_deref().unwrap_or("");
    let converted = convert_to_markdown(ext, &raw_source);

    let base_dir = probe.path.parent();
    let (parsed_blocks, hit_block_limit) =
        parse_markdown_blocks(&converted.markdown, base_dir, ctx.dark_mode, cancel)?;
    let blocks = merge_adjacent_blockquotes(parsed_blocks);
    let truncated = file_truncated || hit_block_limit;
    let heading_count = blocks
        .iter()
        .filter(|b| matches!(b, MarkdownBlock::Heading { .. }))
        .count();

    let is_source = session.mode == "source";

    let (body, left_sidebar) = if is_source {
        let hl_lines = host
            .call_capability::<HighlightRequest, HighlightResponse>(
                cap::TEXT_HIGHLIGHT,
                &HighlightRequest {
                    content: raw_source.clone(),
                    language_hint: Some(converted.source_language.to_string()),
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
                id: "md-source".to_string(),
                content: raw_source.clone(),
                language: Some(converted.format_label.to_string()),
                file_name: probe.file_name.clone(),
                highlighted_lines: hl_lines,
                show_line_numbers: true,
                allow_word_wrap: true,
                allow_minimap: true,
                highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
            },
            None,
        )
    } else {
        let mut list_items = Vec::with_capacity(blocks.len());
        let mut toc_items = Vec::new();

        for (idx, block) in blocks.iter().enumerate() {
            let prev_is_visual = idx > 0
                && matches!(
                    blocks[idx - 1],
                    MarkdownBlock::CodeBlock { .. }
                        | MarkdownBlock::Table { .. }
                        | MarkdownBlock::Image { .. }
                        | MarkdownBlock::Rule
                );
            let next_is_list = matches!(blocks.get(idx + 1), Some(MarkdownBlock::ListItem { .. }));
            let prev_is_list = idx > 0 && matches!(blocks[idx - 1], MarkdownBlock::ListItem { .. });

            match block {
                MarkdownBlock::Heading { level, spans } => {
                    let plain = spans_plain_text(spans);
                    let (size, margin_top, margin_bottom, bottom_divider) = match level {
                        1 => (TextSize::H1, if idx == 0 { 0.0 } else { 26.0 }, 10.0, true),
                        2 => (TextSize::H2, if idx == 0 { 0.0 } else { 22.0 }, 8.0, true),
                        3 => (TextSize::H3, if idx == 0 { 0.0 } else { 18.0 }, 6.0, false),
                        4 => (TextSize::Lg, if idx == 0 { 0.0 } else { 14.0 }, 4.0, false),
                        _ => (TextSize::Md, if idx == 0 { 0.0 } else { 12.0 }, 4.0, false),
                    };
                    toc_items.push(ListItem {
                        id: format!("toc-{idx}"),
                        depth: level.saturating_sub(1).min(4),
                        selected: false,
                        searchable_text: plain.clone(),
                        on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                            list_id: "md-body".to_string(),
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
                            tone: if *level <= 2 {
                                UiTone::Default
                            } else {
                                UiTone::Muted
                            },
                            monospace: false,
                            font_family: None,
                            selectable: false,
                            truncate: true,
                        },
                    });
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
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
                MarkdownBlock::Paragraph { spans } => {
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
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
                            margin_top: if prev_is_visual { 8.0 } else { 0.0 },
                            margin_bottom: 6.0,
                            line_height: Some(1.68),
                            bottom_divider: false,
                        },
                    });
                }
                MarkdownBlock::BlockQuote { spans } => {
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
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
                            margin_top: if prev_is_visual { 8.0 } else { 4.0 },
                            margin_bottom: 8.0,
                            line_height: Some(1.62),
                            bottom_divider: false,
                        },
                    });
                }
                MarkdownBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    checked,
                    spans,
                } => {
                    let prefix = if checked.is_some() {
                        None
                    } else if *ordered {
                        Some(format!("{}.", index.unwrap_or(1)))
                    } else {
                        Some("•".to_string())
                    };
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: spans_plain_text(spans),
                        on_click: None,
                        content: UiNode::RichText {
                            spans: spans.clone(),
                            size: TextSize::Md,
                            quote_bar: false,
                            indent_level: *depth,
                            prefix,
                            checked: *checked,
                            monospace: false,
                            margin_top: if !prev_is_list && prev_is_visual {
                                8.0
                            } else {
                                0.0
                            },
                            margin_bottom: if next_is_list { 0.0 } else { 8.0 },
                            line_height: Some(1.60),
                            bottom_divider: false,
                        },
                    });
                }
                MarkdownBlock::Rule => {
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: String::new(),
                        on_click: None,
                        content: UiNode::Stack {
                            direction: Direction::Column,
                            gap: 0.0,
                            padding: 10.0,
                            align: Align::Stretch,
                            justify: Justify::Center,
                            surface: SurfaceStyle::None,
                            border: false,
                            rounded: false,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::Divider],
                        },
                    });
                }
                MarkdownBlock::Table {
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
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: search_buf,
                        on_click: None,
                        content: render_markdown_table_node(headers, rows, alignments),
                    });
                }
                MarkdownBlock::Image {
                    alt,
                    src,
                    resolved_path,
                } => {
                    let (source, click_target) = if let Some(blob_key) =
                        src.strip_prefix("glimpse-blob://")
                        && let Some((_, format)) = converted.blobs.get(blob_key)
                    {
                        (
                            MediaSource::Blob {
                                blob_id: blob_key.to_string(),
                                format: *format,
                            },
                            None,
                        )
                    } else if let Some(svg_key) = src.strip_prefix("glimpse-svg://")
                        && let Some(xml) = converted.inline_svgs.get(svg_key)
                    {
                        (MediaSource::SvgMarkup { xml: xml.clone() }, None)
                    } else if let Some(local) = resolved_path {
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
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: alt.clone(),
                        on_click: None,
                        content: UiNode::MediaStage {
                            id: format!("md-img-{idx}"),
                            source,
                            width: None,
                            height: None,
                            interactive: false,
                            max_height: Some(480.0),
                            caption: (!alt.is_empty()).then(|| alt.clone()),
                            on_click: click_target,
                        },
                    });
                }
                MarkdownBlock::CodeBlock {
                    language,
                    code,
                    rendered_svg,
                    render_error,
                } => {
                    let show_mermaid_source = session.mermaid_source_blocks.contains(&idx);
                    let show_diagram = rendered_svg.is_some() && !show_mermaid_source;

                    let hl_resp = if !show_diagram && !code.is_empty() {
                        host.call_capability::<HighlightRequest, HighlightResponse>(
                            cap::TEXT_HIGHLIGHT,
                            &HighlightRequest {
                                content: code.clone(),
                                language_hint: language.clone(),
                                file_name: String::new(),
                                left_context: None,
                                max_lines: Some(600),
                                dark_mode: ctx.dark_mode,
                            },
                        )
                        .ok()
                        .flatten()
                    } else {
                        None
                    };

                    let lang_label = language
                        .clone()
                        .or_else(|| hl_resp.as_ref().and_then(|r| r.detected_language.clone()))
                        .unwrap_or_else(|| s.code_fallback_lang.to_string());

                    let mut hdr_actions = Vec::new();
                    if rendered_svg.is_some() {
                        hdr_actions.push(UiNode::Button {
                            id: format!("md-mmd-toggle-{idx}"),
                            label: Some(if show_diagram {
                                s.source.to_string()
                            } else {
                                s.diagram.to_string()
                            }),
                            icon: Some(if show_diagram {
                                IconToken::Code
                            } else {
                                IconToken::Eye
                            }),
                            custom_svg: None,
                            tooltip: Some(s.mermaid_toggle_tip.to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::plugin_with("toggle_mermaid", idx.to_string()),
                        });
                    }
                    hdr_actions.push(UiNode::Button {
                        id: format!("md-copy-code-{idx}"),
                        label: Some(s.copy.to_string()),
                        icon: Some(IconToken::Copy),
                        custom_svg: None,
                        tooltip: Some(s.copy_code_tip.to_string()),
                        primary: false,
                        active: false,
                        ghost: true,
                        disabled: false,
                        binding: None,
                        action: EventTarget::host(HostEffect::CopyText {
                            text: code.clone(),
                            toast: Some(s.code_copied.to_string()),
                        }),
                    });

                    let header_row = UiNode::Stack {
                        direction: Direction::Row,
                        gap: 8.0,
                        padding: 8.0,
                        align: Align::Center,
                        justify: Justify::Between,
                        surface: SurfaceStyle::Secondary,
                        border: false,
                        rounded: false,
                        fill: false,
                        max_width: None,
                        children: vec![
                            UiNode::Text {
                                text: lang_label,
                                size: TextSize::Xs,
                                weight: TextWeight::Medium,
                                tone: UiTone::Muted,
                                monospace: true,
                                font_family: None,
                                selectable: false,
                                truncate: true,
                            },
                            UiNode::Stack {
                                direction: Direction::Row,
                                gap: 6.0,
                                padding: 0.0,
                                align: Align::Center,
                                justify: Justify::End,
                                surface: SurfaceStyle::None,
                                border: false,
                                rounded: false,
                                fill: false,
                                max_width: None,
                                children: hdr_actions,
                            },
                        ],
                    };

                    let content_area = if let Some(svg) = rendered_svg
                        && show_diagram
                    {
                        UiNode::Stack {
                            direction: Direction::Column,
                            gap: 0.0,
                            padding: 14.0,
                            align: Align::Center,
                            justify: Justify::Center,
                            surface: SurfaceStyle::Card,
                            border: false,
                            rounded: false,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::MediaStage {
                                id: format!("md-mmd-{idx}"),
                                source: MediaSource::SvgMarkup { xml: svg.clone() },
                                width: None,
                                height: None,
                                interactive: false,
                                max_height: Some(520.0),
                                caption: None,
                                on_click: None,
                            }],
                        }
                    } else {
                        let code_node = if let Some(resp) = hl_resp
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
                        UiNode::Stack {
                            direction: Direction::Column,
                            gap: 0.0,
                            padding: 14.0,
                            align: Align::Stretch,
                            justify: Justify::Start,
                            surface: SurfaceStyle::Code,
                            border: false,
                            rounded: false,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::Scroll {
                                id: format!("md-code-scroll-{idx}"),
                                horizontal: true,
                                child: Box::new(code_node),
                            }],
                        }
                    };

                    let mut card_children = vec![header_row, UiNode::Divider, content_area];
                    if let Some(err) = render_error {
                        card_children.push(UiNode::Stack {
                            direction: Direction::Row,
                            gap: 0.0,
                            padding: 8.0,
                            align: Align::Center,
                            justify: Justify::Start,
                            surface: SurfaceStyle::None,
                            border: false,
                            rounded: false,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::Text {
                                text: format!("{}: {err}", s.mermaid_note),
                                size: TextSize::Xs,
                                weight: TextWeight::Normal,
                                tone: UiTone::Warning,
                                monospace: false,
                                font_family: None,
                                selectable: false,
                                truncate: false,
                            }],
                        });
                    }

                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: code.clone(),
                        on_click: None,
                        content: UiNode::Stack {
                            direction: Direction::Column,
                            gap: 0.0,
                            padding: 0.0,
                            align: Align::Stretch,
                            justify: Justify::Start,
                            surface: SurfaceStyle::Code,
                            border: true,
                            rounded: true,
                            fill: false,
                            max_width: None,
                            children: card_children,
                        },
                    });
                }
            }
        }

        let sidebar = (!toc_items.is_empty()).then(|| SidebarSlot {
            id: "md-toc".to_string(),
            title: Some(s.outline.to_string()),
            default_width: 224.0,
            min_width: 150.0,
            max_width: 360.0,
            default_open: true,
            body: Box::new(UiNode::VirtualList {
                id: "md-toc-list".to_string(),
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
                id: "md-body".to_string(),
                items: list_items,
                fixed_item_height: None,
                empty_message: Some(s.empty_doc.to_string()),
                max_content_width: Some(780.0),
                padding_x: Some(40.0),
                padding_y: Some(28.0),
                item_gap: Some(6.0),
            },
            sidebar,
        )
    };

    let mut view = PluginView::new("dev.glimpse.markdown", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format_md_subtitle(
        locale,
        converted.format_label,
        probe.file_size,
        blocks.len(),
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.left_sidebar = left_sidebar;
    view.default_copy = Some(DefaultCopy::Text {
        text: raw_source,
        toast: None,
    });
    for (blob_id, (bytes, _)) in converted.blobs {
        view.blobs.insert(blob_id, bytes);
    }

    view.header_items.push(HeaderItem::Segmented {
        id: "md-mode".to_string(),
        selected: if is_source { "source" } else { "rendered" }.to_string(),
        options: vec![
            SegmentOption {
                value: "rendered".to_string(),
                icon: Some(IconToken::Eye),
                label: s.preview.to_string(),
                tooltip: Some(s.preview_tip.to_string()),
                action: EventTarget::plugin_with("mode", "rendered"),
            },
            SegmentOption {
                value: "source".to_string(),
                icon: Some(IconToken::Code),
                label: s.source.to_string(),
                tooltip: Some(s.source_tip.to_string()),
                action: EventTarget::plugin_with("mode", "source"),
            },
        ],
    });
    if is_source {
        view.header_items.push(HeaderItem::Button {
            id: "wrap".to_string(),
            icon: Some(IconToken::TextWrap),
            custom_svg: None,
            label: None,
            tooltip: Some(s.wrap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::ToggleWordWrap),
        });
        view.header_items.push(HeaderItem::Button {
            id: "minimap".to_string(),
            icon: Some(IconToken::Map),
            custom_svg: None,
            label: None,
            tooltip: Some(s.minimap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::ToggleMinimap),
        });
    }

    let mut st_type = StatusItem::left("md-type", converted.format_label);
    st_type.priority = 10;
    let mut st_blocks = StatusItem::left(
        "md-blocks",
        format_md_counts(locale, heading_count, blocks.len()),
    );
    st_blocks.priority = 20;
    view.status_items.push(st_type);
    view.status_items.push(st_blocks);
    if truncated {
        let mut st_trunc = StatusItem::left("md-trunc", s.truncated);
        st_trunc.tone = UiTone::Warning;
        st_trunc.priority = 30;
        view.status_items.push(st_trunc);
    }

    let mut fields = vec![
        InspectorField::kv(s.prop_type, converted.format_label),
        InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
        InspectorField::kv(s.prop_headings, heading_count.to_string()),
        InspectorField::kv(s.prop_blocks, blocks.len().to_string()),
    ];
    for (k, v) in converted.extra_inspector {
        fields.push(InspectorField::kv(k, v));
    }
    view.inspector_sections.push(InspectorSection {
        id: "md-details".to_string(),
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

fn has_non_empty_spans(spans: &[InlineSpan]) -> bool {
    spans.iter().any(|s| !s.text().trim().is_empty())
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

fn push_block(blocks: &mut Vec<MarkdownBlock>, block: MarkdownBlock, hit_limit: &mut bool) {
    if blocks.len() < MAX_BLOCKS {
        blocks.push(block);
    } else {
        *hit_limit = true;
    }
}

/// Extracts all HTML `<img ... src="..." alt="..." ...>` tags from raw HTML fragments
/// embedded in Markdown (widely used in GitHub READMEs).
fn extract_html_images(html: &str, base_dir: Option<&Path>) -> Vec<MarkdownBlock> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<img") {
        let tag_start = cursor + rel;
        let after_tag = tag_start + 4;
        if after_tag < lower.len()
            && !lower.as_bytes()[after_tag].is_ascii_whitespace()
            && lower.as_bytes()[after_tag] != b'/'
            && lower.as_bytes()[after_tag] != b'>'
        {
            cursor = after_tag;
            continue;
        }
        let Some(rel_end) = html[after_tag..].find('>') else {
            break;
        };
        let attrs = &html[after_tag..after_tag + rel_end];
        cursor = after_tag + rel_end + 1;

        if let Some(src) = extract_html_attr(attrs, "src") {
            let alt = extract_html_attr(attrs, "alt").unwrap_or_default();
            let resolved_path = resolve_asset(&src, base_dir);
            out.push(MarkdownBlock::Image {
                alt,
                src,
                resolved_path,
            });
        }
    }
    out
}

#[derive(Default)]
struct InlineStyleState {
    strong_depth: usize,
    emphasis_depth: usize,
    strike_depth: usize,
    html_code_depth: usize,
    active_link: Option<String>,
}

impl InlineStyleState {
    fn reset(&mut self) {
        self.strong_depth = 0;
        self.emphasis_depth = 0;
        self.strike_depth = 0;
        self.html_code_depth = 0;
        self.active_link = None;
    }

    fn make_text_span(&self, text: String) -> InlineSpan {
        if let Some(url) = &self.active_link {
            InlineSpan::Link {
                text,
                url: url.clone(),
            }
        } else if self.html_code_depth > 0 {
            InlineSpan::Code { text }
        } else if self.strike_depth > 0 {
            InlineSpan::Strike { text }
        } else if self.strong_depth > 0 && self.emphasis_depth > 0 {
            InlineSpan::BoldItalic { text }
        } else if self.strong_depth > 0 {
            InlineSpan::Bold { text }
        } else if self.emphasis_depth > 0 {
            InlineSpan::Italic { text }
        } else {
            InlineSpan::Plain { text }
        }
    }

    fn apply_inline_html_tag(&mut self, raw: &str, spans: &mut Vec<InlineSpan>) {
        let trimmed = raw.trim();
        if !trimmed.starts_with('<') || !trimmed.ends_with('>') || trimmed.len() < 3 {
            return;
        }
        let inner = trimmed[1..trimmed.len() - 1].trim();
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            return;
        }
        let is_closing = inner.starts_with('/');
        let is_self_closing = inner.ends_with('/');
        let clean = inner.trim_start_matches('/').trim_end_matches('/').trim();
        let name_end = clean
            .find(|c: char| c.is_whitespace())
            .unwrap_or(clean.len());
        let tag_name = clean[..name_end].to_ascii_lowercase();
        let attrs = &clean[name_end..];

        match tag_name.as_str() {
            "br" => {
                push_inline_span(spans, InlineSpan::Plain { text: "\n".into() });
            }
            "b" | "strong" => {
                if is_closing {
                    self.strong_depth = self.strong_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.strong_depth += 1;
                }
            }
            "i" | "em" => {
                if is_closing {
                    self.emphasis_depth = self.emphasis_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.emphasis_depth += 1;
                }
            }
            "code" | "kbd" => {
                if is_closing {
                    self.html_code_depth = self.html_code_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.html_code_depth += 1;
                }
            }
            "s" | "del" | "strike" => {
                if is_closing {
                    self.strike_depth = self.strike_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.strike_depth += 1;
                }
            }
            "a" => {
                if is_closing {
                    self.active_link = None;
                } else if !is_self_closing {
                    self.active_link = extract_html_attr(attrs, "href");
                }
            }
            _ => {}
        }
    }
}

fn parse_markdown_blocks(
    input: &str,
    base_dir: Option<&Path>,
    dark_mode: bool,
    cancel: &CancelToken,
) -> Result<(Vec<MarkdownBlock>, bool)> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_MATH);

    let parser = Parser::new_ext(input, options);
    let mut blocks = Vec::new();
    let mut hit_block_limit = false;

    let mut heading_level: Option<u8> = None;
    let mut in_paragraph = false;
    let mut blockquote_depth = 0usize;
    let mut in_code_block: Option<Option<String>> = None;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut list_item_depth = 0usize;
    let mut list_item_checked: Option<bool> = None;

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_alignments: Vec<TableAlignment> = Vec::new();
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut current_row: Vec<Vec<InlineSpan>> = Vec::new();

    let mut inline = InlineStyleState::default();
    let mut active_image: Option<(String, String)> = None;

    let mut code_buf = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();

    let flush_pending_list_item = |blocks: &mut Vec<MarkdownBlock>,
                                   hit_limit: &mut bool,
                                   list_stack: &mut [Option<u64>],
                                   list_item_checked: &mut Option<bool>,
                                   spans: &mut Vec<InlineSpan>| {
        if has_non_empty_spans(spans) {
            let depth = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
            let (ordered, index) = match list_stack.last_mut() {
                Some(Some(n)) => {
                    let cur = *n;
                    *n += 1;
                    (true, Some(cur))
                }
                _ => (false, None),
            };
            push_block(
                blocks,
                MarkdownBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    checked: list_item_checked.take(),
                    spans: trim_inline_spans(std::mem::take(spans)),
                },
                hit_limit,
            );
        }
        spans.clear();
    };

    for event in parser {
        if cancel.is_cancelled() {
            bail!("markdown parse cancelled");
        }
        if hit_block_limit {
            break;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    spans.clear();
                    inline.reset();
                    heading_level = Some(heading_to_u8(level));
                }
                Tag::Paragraph => {
                    if list_item_depth == 0 && blockquote_depth == 0 {
                        spans.clear();
                        inline.reset();
                        in_paragraph = true;
                    } else if has_non_empty_spans(&spans) {
                        push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                    }
                }
                Tag::BlockQuote(_) => {
                    if blockquote_depth == 0 {
                        if list_item_depth > 0 {
                            flush_pending_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut list_item_checked,
                                &mut spans,
                            );
                        } else {
                            spans.clear();
                        }
                        inline.reset();
                    }
                    blockquote_depth += 1;
                }
                Tag::CodeBlock(kind) => {
                    // If a code block starts inside a list item or blockquote, flush any preceding text first.
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    } else if blockquote_depth > 0 && has_non_empty_spans(&spans) {
                        push_block(
                            &mut blocks,
                            MarkdownBlock::BlockQuote {
                                spans: trim_inline_spans(std::mem::take(&mut spans)),
                            },
                            &mut hit_block_limit,
                        );
                    }
                    code_buf.clear();
                    spans.clear();
                    inline.reset();
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let token = info
                                .trim()
                                .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
                                .next()
                                .unwrap_or("")
                                .trim_start_matches('.')
                                .to_string();
                            if token.is_empty() { None } else { Some(token) }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    in_code_block = Some(lang);
                }
                Tag::List(start) => {
                    // Flush parent list item BEFORE pushing nested list so parent text is never lost
                    // and receives the outer indentation depth.
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                        inline.reset();
                    }
                    list_stack.push(start);
                }
                Tag::Item => {
                    spans.clear();
                    inline.reset();
                    list_item_depth += 1;
                    list_item_checked = None;
                }
                Tag::Table(aligns) => {
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    }
                    in_table = true;
                    table_alignments = aligns.into_iter().map(map_table_alignment).collect();
                    table_headers.clear();
                    table_rows.clear();
                    current_row.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    spans.clear();
                    inline.reset();
                }
                Tag::Strong => inline.strong_depth += 1,
                Tag::Emphasis => inline.emphasis_depth += 1,
                Tag::Strikethrough => inline.strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    inline.active_link = Some(dest_url.to_string());
                }
                Tag::Image { dest_url, .. } => {
                    active_image = Some((dest_url.to_string(), String::new()));
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_level.take() {
                        let heading_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&heading_spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Heading {
                                    level,
                                    spans: heading_spans,
                                },
                                &mut hit_block_limit,
                            );
                        }
                    }
                    spans.clear();
                    inline.reset();
                }
                TagEnd::Paragraph => {
                    if in_paragraph {
                        in_paragraph = false;
                        if has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Paragraph {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        spans.clear();
                        inline.reset();
                    }
                }
                TagEnd::BlockQuote(_) => {
                    blockquote_depth = blockquote_depth.saturating_sub(1);
                    if blockquote_depth == 0 {
                        if has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::BlockQuote {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        spans.clear();
                        inline.reset();
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(mut language) = in_code_block.take() {
                        let code = code_buf.trim_end_matches('\n').to_string();
                        let explicit_mermaid = language.as_deref().is_some_and(|l| {
                            l.eq_ignore_ascii_case("mermaid") || l.eq_ignore_ascii_case("mmd")
                        });
                        let explicit_math = language.as_deref().is_some_and(|l| {
                            l.eq_ignore_ascii_case("math")
                                || l.eq_ignore_ascii_case("latex")
                                || l.eq_ignore_ascii_case("tex")
                                || l.eq_ignore_ascii_case("katex")
                        });
                        let auto_mermaid = language.is_none() && looks_like_mermaid(&code);
                        let is_mermaid = explicit_mermaid || auto_mermaid;

                        if auto_mermaid {
                            language = Some("Mermaid (auto)".to_string());
                        }

                        let (rendered_svg, render_error) = if is_mermaid {
                            render_mermaid_safe(&code)
                        } else if explicit_math {
                            render_math_svg_safe(&code, dark_mode)
                        } else {
                            (None, None)
                        };

                        push_block(
                            &mut blocks,
                            MarkdownBlock::CodeBlock {
                                language,
                                code,
                                rendered_svg,
                                render_error,
                            },
                            &mut hit_block_limit,
                        );
                    }
                    code_buf.clear();
                    spans.clear();
                    inline.reset();
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::Item => {
                    flush_pending_list_item(
                        &mut blocks,
                        &mut hit_block_limit,
                        &mut list_stack,
                        &mut list_item_checked,
                        &mut spans,
                    );
                    list_item_depth = list_item_depth.saturating_sub(1);
                    inline.reset();
                }
                TagEnd::TableCell => {
                    current_row.push(trim_inline_spans(std::mem::take(&mut spans)));
                    inline.reset();
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut current_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    push_block(
                        &mut blocks,
                        MarkdownBlock::Table {
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                            alignments: std::mem::take(&mut table_alignments),
                        },
                        &mut hit_block_limit,
                    );
                }
                TagEnd::Strong => inline.strong_depth = inline.strong_depth.saturating_sub(1),
                TagEnd::Emphasis => {
                    inline.emphasis_depth = inline.emphasis_depth.saturating_sub(1);
                }
                TagEnd::Strikethrough => {
                    inline.strike_depth = inline.strike_depth.saturating_sub(1);
                }
                TagEnd::Link => inline.active_link = None,
                TagEnd::Image => {
                    if let Some((src, alt)) = active_image.take() {
                        if in_table {
                            // Keep inline table badges inside the cell instead of breaking the table.
                            let label = if alt.is_empty() { src } else { alt };
                            push_inline_span(&mut spans, inline.make_text_span(label));
                        } else {
                            let resolved_path = resolve_asset(&src, base_dir);
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Image {
                                    alt,
                                    src,
                                    resolved_path,
                                },
                                &mut hit_block_limit,
                            );
                        }
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&t);
                    continue;
                }
                if in_code_block.is_some() {
                    code_buf.push_str(&t);
                } else {
                    push_inline_span(&mut spans, inline.make_text_span(t.to_string()));
                }
            }
            Event::Code(c) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&c);
                    continue;
                }
                if in_code_block.is_some() {
                    code_buf.push_str(&c);
                } else {
                    let span = if let Some(url) = &inline.active_link {
                        InlineSpan::Link {
                            text: c.to_string(),
                            url: url.clone(),
                        }
                    } else {
                        InlineSpan::Code {
                            text: c.to_string(),
                        }
                    };
                    push_inline_span(&mut spans, span);
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&raw);
                } else {
                    let imgs = if in_table {
                        Vec::new()
                    } else {
                        extract_html_images(&raw, base_dir)
                    };
                    if !imgs.is_empty() {
                        if in_paragraph && has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Paragraph {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        for img in imgs {
                            push_block(&mut blocks, img, &mut hit_block_limit);
                        }
                    } else {
                        inline.apply_inline_html_tag(&raw, &mut spans);
                    }
                }
            }
            Event::SoftBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: " ".into() });
                }
            }
            Event::HardBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
            }
            Event::Rule => push_block(&mut blocks, MarkdownBlock::Rule, &mut hit_block_limit),
            Event::TaskListMarker(checked) => {
                list_item_checked = Some(checked);
            }
            Event::InlineMath(tex) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&tex);
                } else {
                    push_inline_span(&mut spans, render_inline_math(&tex));
                }
            }
            Event::DisplayMath(tex) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&tex);
                } else {
                    if in_paragraph && has_non_empty_spans(&spans) {
                        push_block(
                            &mut blocks,
                            MarkdownBlock::Paragraph {
                                spans: trim_inline_spans(std::mem::take(&mut spans)),
                            },
                            &mut hit_block_limit,
                        );
                    } else if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    }
                    let code = tex.trim().to_string();
                    let (rendered_svg, render_error) = render_math_svg_safe(&code, dark_mode);
                    push_block(
                        &mut blocks,
                        MarkdownBlock::CodeBlock {
                            language: Some("LaTeX Math".to_string()),
                            code,
                            rendered_svg,
                            render_error,
                        },
                        &mut hit_block_limit,
                    );
                }
            }
            _ => {}
        }
    }

    Ok((blocks, hit_block_limit))
}

const fn map_table_alignment(align: Alignment) -> TableAlignment {
    match align {
        Alignment::None => TableAlignment::None,
        Alignment::Left => TableAlignment::Left,
        Alignment::Center => TableAlignment::Center,
        Alignment::Right => TableAlignment::Right,
    }
}

fn render_mermaid_safe(source: &str) -> (Option<String>, Option<String>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    match std::panic::catch_unwind(|| mermaid_svg::render(trimmed)) {
        Ok(Ok(svg)) if svg.contains("<svg") => (Some(svg), None),
        Ok(Ok(_)) => (None, Some("empty SVG output".to_string())),
        Ok(Err(err)) => (None, Some(err.to_string())),
        Err(_) => (None, Some("diagram parser error".to_string())),
    }
}

fn render_inline_math(tex: &str) -> InlineSpan {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return InlineSpan::Plain {
            text: String::new(),
        };
    }
    let opts = mathra::Options {
        display: false,
        ..Default::default()
    };
    match std::panic::catch_unwind(|| mathra::convert(trimmed, &opts)) {
        Ok(Ok(out)) if !out.text.trim().is_empty() => InlineSpan::Italic { text: out.text },
        _ => InlineSpan::Code {
            text: trimmed.to_string(),
        },
    }
}

fn render_math_svg_safe(source: &str, dark_mode: bool) -> (Option<String>, Option<String>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let opts = mathra::Options {
        display: true,
        ..Default::default()
    };
    match std::panic::catch_unwind(|| mathra::convert(trimmed, &opts)) {
        Ok(Ok(out)) if out.svg.contains("<svg") => {
            let ink = if dark_mode { "#e4e4e7" } else { "#18181b" };
            let styled = adapt_math_svg(&out.svg, ink);
            (Some(styled), None)
        }
        Ok(Ok(_)) => (None, Some("empty math SVG output".to_string())),
        Ok(Err(err)) => (None, Some(err.to_string())),
        Err(_) => (None, Some("math renderer error".to_string())),
    }
}

/// Replaces `currentColor` with explicit theme ink and adds a concrete `font-size` so
/// standalone SVG rasterizers (`resvg`) scale `em`-based math dimensions crisply.
fn adapt_math_svg(svg: &str, ink: &str) -> String {
    let recolored = svg.replace("currentColor", ink);
    if let Some(pos) = recolored.find("<svg ") {
        let mut out = String::with_capacity(recolored.len() + 24);
        out.push_str(&recolored[..pos + 5]);
        out.push_str("font-size=\"22\" ");
        out.push_str(&recolored[pos + 5..]);
        out
    } else {
        recolored
    }
}

const fn heading_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_inline_spans_code_mermaid_lists_images_and_gfm_tables() {
        let md = r#"
# Glimpse Architecture

Fast **GPUI** previewer with `inline code` and [GitHub](https://github.com/RainVice/glimpse).

![Diagram](diagram.png)

<p align="center"><img src="https://example.com/banner.png" alt="Hero Banner" width="600"/></p>

- [x] Instant preview
- [ ] Plugin marketplace

```rust,no_run
fn main() {}
```

```powershell
Get-ChildItem -Path C:\Temp
```

```typescript
const count: number = 42;
```

```bash
export APP="glimpse"
echo "Running $APP"
```

```
flowchart LR
    X[Auto] --> Y[Mermaid]
```

```mermaid
flowchart LR
    A[User] --> B[Glimpse]
    B --> C[Plugins]
```

| Crate | Role |
| --- | --- |
| glimpse-core | IR & cache |
"#;
        let (blocks, truncated) =
            parse_markdown_blocks(md, None, true, &CancelToken::new()).unwrap();
        assert!(!truncated);
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Heading { level: 1, spans }
                if spans_plain_text(spans) == "Glimpse Architecture"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Paragraph { spans }
                if spans.iter().any(|s| matches!(s, InlineSpan::Bold { .. }))
                    && spans.iter().any(|s| matches!(s, InlineSpan::Link { .. }))
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. } if src == "diagram.png" && alt == "Diagram"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. }
                if src == "https://example.com/banner.png" && alt == "Hero Banner"
        )));

        // All 6 code blocks parsed cleanly (syntax highlighting deferred to shared glimpse-worker).
        let code_block_count = blocks
            .iter()
            .filter(|b| matches!(b, MarkdownBlock::CodeBlock { .. }))
            .count();
        assert_eq!(code_block_count, 6);

        // Both explicit ```mermaid and unlabeled Mermaid blocks must produce rendered SVGs!
        let rendered_mermaid_count = blocks
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    MarkdownBlock::CodeBlock {
                        rendered_svg: Some(svg),
                        render_error: None,
                        ..
                    } if svg.contains("<svg")
                )
            })
            .count();
        assert_eq!(rendered_mermaid_count, 2);

        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Table { headers, rows, .. }
                if headers.iter().map(|c| spans_plain_text(c)).collect::<Vec<_>>() == ["Crate", "Role"]
                    && rows.len() == 1
        )));
    }

    #[test]
    fn parses_rich_inline_syntax_and_html_inside_tables_and_headings() {
        let md = r#"
## Module `Payment/WeChatSdk` **Audit**

| 编号 | 模块 `Path` | 证据与状态 |
| :---: | :--- | ---: |
| **1** | `Payment/WeChatSdk` | 详见 [文档](https://example.com) 与 ~~旧接口~~<br><code>PayApi.java</code> |
"#;
        let (blocks, truncated) =
            parse_markdown_blocks(md, None, true, &CancelToken::new()).unwrap();
        assert!(!truncated);

        // Heading preserves clean plain text (no literal backticks) AND rich inline spans.
        let heading = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::Heading { level, spans } => Some((*level, spans)),
                _ => None,
            })
            .expect("expected heading");
        assert_eq!(heading.0, 2);
        assert_eq!(
            spans_plain_text(heading.1),
            "Module Payment/WeChatSdk Audit"
        );
        assert!(
            heading
                .1
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Payment/WeChatSdk"))
        );
        assert!(
            heading
                .1
                .iter()
                .any(|s| matches!(s, InlineSpan::Bold { text } if text == "Audit"))
        );

        // Table preserves alignments and full inline Markdown + HTML spans directly.
        let table = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::Table {
                    headers,
                    rows,
                    alignments,
                } => Some((headers, rows, alignments)),
                _ => None,
            })
            .expect("expected table");
        assert_eq!(
            table.2,
            &vec![
                TableAlignment::Center,
                TableAlignment::Left,
                TableAlignment::Right
            ]
        );
        assert_eq!(spans_plain_text(&table.0[1]), "模块 Path");
        assert!(
            table.0[1]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Path"))
        );
        assert_eq!(spans_plain_text(&table.1[0][1]), "Payment/WeChatSdk");
        assert!(
            table.1[0][0]
                .iter()
                .any(|s| matches!(s, InlineSpan::Bold { text } if text == "1"))
        );
        assert!(
            table.1[0][1]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Payment/WeChatSdk"))
        );
        assert!(table.1[0][2].iter().any(|s| matches!(
            s,
            InlineSpan::Link { text, url } if text == "文档" && url == "https://example.com"
        )));
        assert!(
            table.1[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Strike { text } if text == "旧接口"))
        );
        assert!(
            table.1[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Plain { text } if text.contains('\n')))
        );
        assert!(
            table.1[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "PayApi.java"))
        );
    }

    #[test]
    fn preserves_nested_list_parent_text_depth_and_multi_paragraph_blockquotes() {
        let md = r#"
1. Parent **one**
   - Child `alpha`
   - Child beta
2. Parent two

> First paragraph
>
> Second paragraph
"#;
        let (blocks, _) = parse_markdown_blocks(md, None, true, &CancelToken::new()).unwrap();
        let items: Vec<(bool, Option<u64>, u8, String)> = blocks
            .iter()
            .filter_map(|b| match b {
                MarkdownBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    spans,
                    ..
                } => Some((*ordered, *index, *depth, spans_plain_text(spans))),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            vec![
                (true, Some(1), 0, "Parent one".to_string()),
                (false, None, 1, "Child alpha".to_string()),
                (false, None, 1, "Child beta".to_string()),
                (true, Some(2), 0, "Parent two".to_string()),
            ]
        );

        let quote = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::BlockQuote { spans } => Some(spans_plain_text(spans)),
                _ => None,
            })
            .expect("expected blockquote");
        assert_eq!(quote, "First paragraph\nSecond paragraph");
    }

    #[test]
    fn renders_latex_inline_and_display_math_to_svg() {
        let md = "Euler's identity $e^{i\\pi} + 1 = 0$ is famous.\n\n$$\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$\n";
        let (blocks, _) = parse_markdown_blocks(md, None, true, &CancelToken::new()).unwrap();

        let math_svg = blocks.iter().find_map(|b| match b {
            MarkdownBlock::CodeBlock {
                language: Some(lang),
                rendered_svg: Some(svg),
                render_error: None,
                ..
            } if lang == "LaTeX Math" => Some(svg.as_str()),
            _ => None,
        });
        let svg = math_svg.expect("expected rendered LaTeX Math SVG");
        assert!(svg.contains("<svg"));
        assert!(svg.contains("#e4e4e7"));
        assert!(!svg.contains("currentColor"));
    }

    #[test]
    fn converts_ipynb_with_embedded_png_blob_and_renders_open_markdown() {
        let dir = std::env::temp_dir().join(format!("glimpse-md-ipynb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.ipynb");

        // Tiny valid 1x1 PNG encoded in base64
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let nb = serde_json::json!({
            "metadata": {
                "kernelspec": { "display_name": "Python 3", "language": "python" }
            },
            "cells": [
                { "cell_type": "markdown", "source": ["# Notebook Title\n", "Summary text."] },
                {
                    "cell_type": "code",
                    "execution_count": 1,
                    "source": ["print(42)\n"],
                    "outputs": [
                        { "output_type": "stream", "text": ["42\n"] },
                        {
                            "output_type": "display_data",
                            "data": { "image/png": png_b64 }
                        }
                    ]
                }
            ]
        });
        std::fs::write(&path, serde_json::to_string(&nb).unwrap()).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_markdown(
            &probe,
            &MarkdownSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            view.subtitle
                .as_deref()
                .unwrap_or("")
                .starts_with("Jupyter Notebook")
        );
        assert_eq!(view.blobs.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn converts_drawio_dot_plantuml_asciidoc_and_rst() {
        // Draw.io inline mxCell
        let drawio = r#"<mxfile><diagram name="Arch"><mxGraphModel><root>
            <mxCell id="0"/><mxCell id="1" parent="0"/>
            <mxCell id="a" value="Client" vertex="1" parent="1"/>
            <mxCell id="b" value="Server" vertex="1" parent="1"/>
            <mxCell id="e1" value="HTTP" edge="1" source="a" target="b" parent="1"/>
        </root></mxGraphModel></diagram></mxfile>"#;
        let doc = convert_to_markdown("drawio", drawio);
        assert_eq!(doc.format_label, "Draw.io");
        assert!(doc.markdown.contains("```mermaid"));
        let (blocks, _) =
            parse_markdown_blocks(&doc.markdown, None, false, &CancelToken::new()).unwrap();
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::CodeBlock {
                rendered_svg: Some(svg),
                ..
            } if svg.contains("<svg")
        )));

        // Graphviz DOT
        let dot = "digraph G { rankdir=LR; A [label=\"Start\"]; A -> B [label=\"go\"]; }";
        let dot_doc = convert_to_markdown("dot", dot);
        assert!(dot_doc.markdown.contains("flowchart LR"));

        // PlantUML sequence
        let puml = "@startuml\nparticipant Alice\nAlice -> Bob : Hello\n@enduml";
        let puml_doc = convert_to_markdown("puml", puml);
        assert!(puml_doc.markdown.contains("sequenceDiagram"));

        // AsciiDoc
        let adoc = "= Main Title\n\n== Sub\n\n* Item 1\n\nNOTE: Watch out\n";
        let adoc_doc = convert_to_markdown("adoc", adoc);
        assert!(adoc_doc.markdown.contains("# Main Title"));
        assert!(adoc_doc.markdown.contains("## Sub"));
        assert!(adoc_doc.markdown.contains("- Item 1"));

        // reStructuredText
        let rst = "Doc Heading\n===========\n\n.. code-block:: rust\n\n   fn main() {}\n";
        let rst_doc = convert_to_markdown("rst", rst);
        assert!(rst_doc.markdown.contains("# Doc Heading"));
        assert!(rst_doc.markdown.contains("```rust"));
    }
}
