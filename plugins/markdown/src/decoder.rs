use anyhow::{Result, bail};
use glimpse_plugin_common::{
    highlight_initial_lines,
    i18n::locale_of,
    io::{decode_text_auto, read_bounded},
    richtext::styled_lines_to_inline_spans,
    slice_first_lines,
    ui::{outline_sidebar, source_toolbar_items},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HighlightResponse, HostBridge, HostEffect, IconToken, InspectorField,
    InspectorSection, Justify, ListItem, Locale, MediaSource, PluginView, RenderContext,
    SegmentOption, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, cap,
    format_bytes, parse_svg_dimensions, spans_plain_text,
};
use serde::{Deserialize, Serialize};

use crate::{
    converters::convert_to_markdown,
    parser::{MarkdownBlock, merge_adjacent_blockquotes, parse_markdown_blocks},
};

const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;

struct MdStrings {
    preview: &'static str,
    preview_tip: &'static str,
    source: &'static str,
    source_tip: &'static str,
    outline: &'static str,
    no_headings: &'static str,
    empty_doc: &'static str,
    copy: &'static str,
    copy_code_tip: &'static str,
    code_copied: &'static str,
    diagram: &'static str,
    mermaid_toggle_tip: &'static str,
    mermaid_note: &'static str,
    zoom_in_tip: &'static str,
    zoom_out_tip: &'static str,
    zoom_fit: &'static str,
    zoom_reset_tip: &'static str,
    fullscreen: &'static str,
    fullscreen_tip: &'static str,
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
            outline: "目录大纲",
            no_headings: "无标题",
            empty_doc: "空白 Markdown 文档",
            copy: "复制",
            copy_code_tip: "复制代码块",
            code_copied: "代码已复制",
            diagram: "图表",
            mermaid_toggle_tip: "切换 Mermaid 图表与源码",
            mermaid_note: "Mermaid 提示",
            zoom_in_tip: "放大 (Ctrl+滚轮)",
            zoom_out_tip: "缩小 (Ctrl+滚轮)",
            zoom_fit: "适应",
            zoom_reset_tip: "重置缩放与位置 (双击画布)",
            fullscreen: "全屏",
            fullscreen_tip: "全窗交互预览 (支持缩放、拖拽与保存)",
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
            outline: "目錄大綱",
            no_headings: "無標題",
            empty_doc: "空白 Markdown 文件",
            copy: "複製",
            copy_code_tip: "複製程式碼區塊",
            code_copied: "程式碼已複製",
            diagram: "圖表",
            mermaid_toggle_tip: "切換 Mermaid 圖表與原始碼",
            mermaid_note: "Mermaid 提示",
            zoom_in_tip: "放大 (Ctrl+滾輪)",
            zoom_out_tip: "縮小 (Ctrl+滾輪)",
            zoom_fit: "適應",
            zoom_reset_tip: "重設縮放與位置 (雙擊畫布)",
            fullscreen: "全螢幕",
            fullscreen_tip: "全視窗互動預覽 (支援縮放、拖曳與儲存)",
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
            outline: "目次",
            no_headings: "見出しなし",
            empty_doc: "空の Markdown ドキュメント",
            copy: "コピー",
            copy_code_tip: "コードブロックをコピー",
            code_copied: "コードをコピーしました",
            diagram: "図表",
            mermaid_toggle_tip: "Mermaid 図表とソースを切替",
            mermaid_note: "Mermaid 注記",
            zoom_in_tip: "拡大 (Ctrl+ホイール)",
            zoom_out_tip: "縮小 (Ctrl+ホイール)",
            zoom_fit: "自動",
            zoom_reset_tip: "ズームと位置をリセット (ダブルクリック)",
            fullscreen: "拡大",
            fullscreen_tip: "全画面プレビュー (ズーム・ドラッグ・保存)",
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
            outline: "Outline",
            no_headings: "No headings",
            empty_doc: "Empty Markdown document",
            copy: "Copy",
            copy_code_tip: "Copy code block",
            code_copied: "Code copied",
            diagram: "Diagram",
            mermaid_toggle_tip: "Switch between Mermaid diagram and source",
            mermaid_note: "Mermaid note",
            zoom_in_tip: "Zoom in (Ctrl+Wheel)",
            zoom_out_tip: "Zoom out (Ctrl+Wheel)",
            zoom_fit: "Fit",
            zoom_reset_tip: "Reset zoom & pan (Double-click)",
            fullscreen: "Expand",
            fullscreen_tip: "Open full interactive preview (zoom, pan, save)",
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
    let is_source = session.mode == "source";

    let mut truncated = file_truncated;
    let mut heading_count = 0usize;
    let mut block_count = 0usize;

    let (body, left_sidebar) = if is_source {
        let hl_lines = highlight_initial_lines(
            host,
            &raw_source,
            Some(converted.source_language),
            &probe.file_name,
            ctx.dark_mode,
        )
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
        let base_dir = probe.path.parent();
        let (parsed_blocks, hit_block_limit) =
            parse_markdown_blocks(&converted.markdown, base_dir, ctx.dark_mode, cancel)?;
        let blocks = merge_adjacent_blockquotes(parsed_blocks);
        truncated = file_truncated || hit_block_limit;
        heading_count = blocks
            .iter()
            .filter(|b| matches!(b, MarkdownBlock::Heading { .. }))
            .count();
        block_count = blocks.len();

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
                        content: UiNode::RichTable {
                            id: format!("md-tbl-{idx}"),
                            headers: headers.clone(),
                            rows: rows.clone(),
                            alignments: alignments.clone(),
                            expandable: true,
                        },
                    });
                }
                MarkdownBlock::Image {
                    alt,
                    src,
                    resolved_path,
                } => {
                    let source = if let Some(blob_key) = src.strip_prefix("glimpse-blob://")
                        && let Some((_, format)) = converted.blobs.get(blob_key)
                    {
                        MediaSource::Blob {
                            blob_id: blob_key.to_string(),
                            format: *format,
                        }
                    } else if let Some(svg_key) = src.strip_prefix("glimpse-svg://")
                        && let Some(xml) = converted.inline_svgs.get(svg_key)
                    {
                        MediaSource::SvgMarkup { xml: xml.clone() }
                    } else if let Some(local) = resolved_path {
                        MediaSource::FilePath {
                            path: local.clone(),
                        }
                    } else {
                        MediaSource::RemoteUrl { url: src.clone() }
                    };
                    let img_id = format!("md-img-{idx}");
                    let img_caption = (!alt.is_empty()).then(|| alt.clone());
                    let click_target = Some(EventTarget::host(HostEffect::OpenLightbox {
                        media_id: img_id.clone(),
                        caption: img_caption.clone(),
                    }));
                    list_items.push(ListItem {
                        id: format!("md-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: alt.clone(),
                        on_click: None,
                        content: UiNode::MediaStage {
                            id: img_id,
                            source,
                            width: None,
                            height: None,
                            interactive: false,
                            max_height: Some(480.0),
                            caption: img_caption,
                            on_click: click_target,
                            expandable: true,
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
                                content: slice_first_lines(code, 600).to_string(),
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
                    let media_id = format!("md-mmd-{idx}");

                    let mut hdr_actions = Vec::new();
                    if show_diagram {
                        hdr_actions.push(UiNode::Button {
                            id: format!("md-mmd-zoom-out-{idx}"),
                            label: None,
                            icon: Some(IconToken::ZoomOut),
                            tooltip: Some(s.zoom_out_tip.to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::host(HostEffect::MediaZoom {
                                media_id: media_id.clone(),
                                delta: -1,
                            }),
                        });
                        hdr_actions.push(UiNode::Button {
                            id: format!("md-mmd-reset-{idx}"),
                            label: Some(s.zoom_fit.to_string()),
                            icon: None,
                            tooltip: Some(s.zoom_reset_tip.to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::host(HostEffect::MediaReset {
                                media_id: media_id.clone(),
                            }),
                        });
                        hdr_actions.push(UiNode::Button {
                            id: format!("md-mmd-zoom-in-{idx}"),
                            label: None,
                            icon: Some(IconToken::ZoomIn),
                            tooltip: Some(s.zoom_in_tip.to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::host(HostEffect::MediaZoom {
                                media_id: media_id.clone(),
                                delta: 1,
                            }),
                        });
                        hdr_actions.push(UiNode::Button {
                            id: format!("md-mmd-expand-{idx}"),
                            label: Some(s.fullscreen.to_string()),
                            icon: Some(IconToken::Maximize),
                            tooltip: Some(s.fullscreen_tip.to_string()),
                            primary: false,
                            active: false,
                            ghost: true,
                            disabled: false,
                            binding: None,
                            action: EventTarget::host(HostEffect::OpenLightbox {
                                media_id: media_id.clone(),
                                caption: Some(lang_label.clone()),
                            }),
                        });
                    }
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
                                text: lang_label.clone(),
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
                                gap: 4.0,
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
                        let (svg_w, svg_h) = parse_svg_dimensions(svg.as_bytes());
                        UiNode::Stack {
                            direction: Direction::Column,
                            gap: 0.0,
                            padding: 0.0,
                            align: Align::Stretch,
                            justify: Justify::Center,
                            surface: SurfaceStyle::None,
                            border: false,
                            rounded: false,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::MediaStage {
                                id: media_id,
                                source: MediaSource::SvgMarkup { xml: svg.clone() },
                                width: svg_w,
                                height: svg_h,
                                interactive: true,
                                max_height: Some(520.0),
                                caption: Some(lang_label),
                                on_click: None,
                                expandable: false,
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

        let sidebar = (!toc_items.is_empty()).then(|| {
            outline_sidebar(
                "md-toc",
                "md-toc-list",
                s.outline,
                224.0,
                360.0,
                toc_items,
                Some(s.no_headings.to_string()),
            )
        });

        (
            UiNode::VirtualList {
                id: "md-body".to_string(),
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
    };

    let line_count = raw_source.lines().count();
    let mut view = PluginView::new("dev.glimpse.markdown", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(if is_source {
        let sz = format_bytes(probe.file_size);
        match locale {
            Locale::ZhCn | Locale::ZhTw | Locale::Ja => {
                format!("{} · {sz} · {line_count} 行", converted.format_label)
            }
            Locale::En => format!("{} · {sz} · {line_count} lines", converted.format_label),
        }
    } else {
        format_md_subtitle(locale, converted.format_label, probe.file_size, block_count)
    });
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
        view.header_items.extend(source_toolbar_items(locale));
    }

    let mut st_type = StatusItem::left("md-type", converted.format_label);
    st_type.priority = 10;
    let mut st_blocks = StatusItem::left(
        "md-blocks",
        if is_source {
            match locale {
                Locale::ZhCn | Locale::ZhTw | Locale::Ja => format!("{line_count} 行"),
                Locale::En => format!("{line_count} lines"),
            }
        } else {
            format_md_counts(locale, heading_count, block_count)
        },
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
    ];
    if !is_source {
        fields.push(InspectorField::kv(
            s.prop_headings,
            heading_count.to_string(),
        ));
        fields.push(InspectorField::kv(s.prop_blocks, block_count.to_string()));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::*;
    use glimpse_plugin_sdk::{InlineSpan, TableAlignment};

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

    #[test]
    fn renders_interactive_mermaid_with_toolbar_and_expandable_images() {
        let dir = std::env::temp_dir().join(format!(
            "glimpse_md_interactive_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let md_path = dir.join("arch.md");
        std::fs::write(
            &md_path,
            "# Arch\n\n![Flow](https://example.com/flow.png)\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n",
        )
        .unwrap();

        let probe = FileProbe::from_path(&md_path).unwrap();
        let light_view = open_markdown(
            &probe,
            &MarkdownSession::default(),
            &RenderContext::new("zh-CN", false),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let dark_view = open_markdown(
            &probe,
            &MarkdownSession::default(),
            &RenderContext::new("en-US", true),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();

        fn visit_nodes(node: &UiNode, f: &mut impl FnMut(&UiNode)) {
            f(node);
            match node {
                UiNode::Stack { children, .. } => {
                    for c in children {
                        visit_nodes(c, f);
                    }
                }
                UiNode::Scroll { child, .. } => visit_nodes(child, f),
                UiNode::Split { left, right, .. } => {
                    visit_nodes(left, f);
                    visit_nodes(right, f);
                }
                UiNode::Tabs { tabs, .. } => {
                    for t in tabs {
                        visit_nodes(&t.body, f);
                    }
                }
                UiNode::VirtualList { items, .. } => {
                    for it in items {
                        visit_nodes(&it.content, f);
                    }
                }
                _ => {}
            }
        }

        // Mermaid diagram must emit an interactive MediaStage with parsed dimensions and Lightbox button.
        let mut found_mermaid_stage = false;
        let mut found_mermaid_lightbox = false;
        let mut found_expandable_img = false;
        let mut light_svg = String::new();
        visit_nodes(&light_view.body, &mut |n| match n {
            UiNode::MediaStage {
                id,
                source: MediaSource::SvgMarkup { xml },
                width,
                height,
                interactive: true,
                max_height: Some(_),
                ..
            } if id.starts_with("md-mmd-") => {
                assert!(width.is_some() && height.is_some());
                found_mermaid_stage = true;
                light_svg = xml.clone();
            }
            UiNode::MediaStage {
                id,
                expandable: true,
                on_click:
                    Some(EventTarget::Host {
                        effect: HostEffect::OpenLightbox { media_id, .. },
                    }),
                ..
            } if id.starts_with("md-img-") && media_id == id => {
                found_expandable_img = true;
            }
            UiNode::Button {
                action:
                    EventTarget::Host {
                        effect: HostEffect::OpenLightbox { media_id, .. },
                    },
                ..
            } if media_id.starts_with("md-mmd-") => {
                found_mermaid_lightbox = true;
            }
            _ => {}
        });
        assert!(found_mermaid_stage);
        assert!(found_mermaid_lightbox);
        assert!(found_expandable_img);

        let mut dark_svg = String::new();
        visit_nodes(&dark_view.body, &mut |n| {
            if let UiNode::MediaStage {
                id,
                source: MediaSource::SvgMarkup { xml },
                ..
            } = n
                && id.starts_with("md-mmd-")
            {
                dark_svg = xml.clone();
            }
        });
        assert!(!dark_svg.is_empty(), "dark mode mermaid svg");
        assert_ne!(
            light_svg, dark_svg,
            "dark_mode must render Mermaid with dark theme palette"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
