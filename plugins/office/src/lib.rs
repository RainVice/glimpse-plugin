mod doc_ir;
mod odf;
mod ooxml_ppt;
mod ooxml_word;
mod rtf;

use anyhow::{Result, bail};
use doc_ir::{DocBlock, OfficeDoc};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin, locale_of, tr,
    ui::{kv_section, notice_card, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HostBridge, HostEffect,
    IconToken, ImageFormatKind, InlineSpan, Justify, ListItem, Locale, MediaSource, PluginView,
    RenderContext, SidebarSlot, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone,
    format_bytes, spans_plain_text,
};
use serde::{Deserialize, Serialize};

const SLIDES_PER_PAGE: usize = 30;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfficeSession {
    #[serde(default)]
    pub page: usize,
}

fn dispatch_office(
    _probe: &FileProbe,
    session: &mut OfficeSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.page = p;
            }
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown office event `{other}`"),
    }
}

pub fn open_office(
    probe: &FileProbe,
    session: &OfficeSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("office plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("office decode cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    let parsed = match ext {
        "docx" | "docm" => ooxml_word::parse_docx(&probe.path),
        "pptx" | "pptm" => ooxml_ppt::parse_pptx(&probe.path),
        "odt" => odf::parse_odf(&probe.path, false),
        "odp" => odf::parse_odf(&probe.path, true),
        "rtf" => rtf::parse_rtf(&probe.path, cancel),
        _ => bail!("unsupported office extension `.{ext}`"),
    };

    let doc = match parsed {
        Ok(d) => d,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无法解析此 Office 文档",
                    "無法解析此 Office 文件",
                    "この Office ドキュメントを解析できません",
                    "Unable to parse this Office document",
                ),
                format!(
                    "{}\n({err})",
                    tr(
                        locale,
                        "文档可能已加密、损坏或使用不受支持的旧版二进制格式，请点击右上角用默认应用打开。",
                        "文件可能已加密、損毀或使用不受支援的舊版二進位格式，請點擊右上角以預設應用開啟。",
                        "暗号化・破損、または未対応形式の可能性があります。既定のアプリで開いてください。",
                        "The file may be encrypted, corrupted, or unsupported. Use Open in Default App.",
                    )
                ),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.office", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::File);
            view.subtitle = Some(format!(
                "{} · {}",
                ext.to_ascii_uppercase(),
                format_bytes(probe.file_size)
            ));
            return Ok(view);
        }
    };

    build_office_view(probe, session, doc, locale)
}

fn build_office_view(
    probe: &FileProbe,
    session: &OfficeSession,
    doc: OfficeDoc,
    locale: Locale,
) -> Result<PluginView> {
    let total_blocks = doc.blocks.len();
    let plain_copy = doc.plain_text_summary();

    let (page_count, cur_page, slice_start, slice_end) = if doc.is_presentation && total_blocks > 0
    {
        let pages = total_blocks.div_ceil(SLIDES_PER_PAGE);
        let cur = session.page.min(pages.saturating_sub(1));
        let start = cur * SLIDES_PER_PAGE;
        let end = (start + SLIDES_PER_PAGE).min(total_blocks);
        (pages, cur, start, end)
    } else {
        (1, 0, 0, total_blocks)
    };

    let mut list_items = Vec::with_capacity(slice_end.saturating_sub(slice_start));
    let mut toc_items = Vec::new();
    let mut heading_count = 0usize;

    for (local_idx, blk) in doc.blocks[slice_start..slice_end].iter().enumerate() {
        match blk {
            DocBlock::Heading { level, text } => {
                heading_count += 1;
                let (size, mt, mb, divider) = match level {
                    1 => (
                        TextSize::H1,
                        if local_idx == 0 { 0.0 } else { 22.0 },
                        8.0,
                        true,
                    ),
                    2 => (
                        TextSize::H2,
                        if local_idx == 0 { 0.0 } else { 18.0 },
                        6.0,
                        true,
                    ),
                    3 => (
                        TextSize::H3,
                        if local_idx == 0 { 0.0 } else { 14.0 },
                        4.0,
                        false,
                    ),
                    _ => (
                        TextSize::Lg,
                        if local_idx == 0 { 0.0 } else { 10.0 },
                        4.0,
                        false,
                    ),
                };
                toc_items.push(ListItem {
                    id: format!("office-toc-{local_idx}"),
                    depth: level.saturating_sub(1).min(4),
                    selected: false,
                    searchable_text: text.clone(),
                    on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                        list_id: "office-body".to_string(),
                        index: local_idx,
                    })),
                    content: UiNode::Text {
                        text: text.clone(),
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
                    id: format!("office-blk-{local_idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: text.clone(),
                    on_click: None,
                    content: UiNode::RichText {
                        spans: vec![InlineSpan::Bold { text: text.clone() }],
                        size,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: mt,
                        margin_bottom: mb,
                        line_height: None,
                        bottom_divider: divider,
                    },
                });
            }
            DocBlock::Paragraph { spans } => {
                list_items.push(ListItem {
                    id: format!("office-blk-{local_idx}"),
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
                        line_height: Some(1.65),
                        bottom_divider: false,
                    },
                });
            }
            DocBlock::ListItem {
                depth,
                bullet,
                spans,
            } => {
                list_items.push(ListItem {
                    id: format!("office-blk-{local_idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: spans_plain_text(spans),
                    on_click: None,
                    content: UiNode::RichText {
                        spans: spans.clone(),
                        size: TextSize::Md,
                        quote_bar: false,
                        indent_level: *depth,
                        prefix: Some(bullet.clone()),
                        checked: None,
                        monospace: false,
                        margin_top: 0.0,
                        margin_bottom: 4.0,
                        line_height: Some(1.58),
                        bottom_divider: false,
                    },
                });
            }
            DocBlock::Table { rows } => {
                let search = rows
                    .iter()
                    .flat_map(|r| r.iter())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
                list_items.push(ListItem {
                    id: format!("office-blk-{local_idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: search,
                    on_click: None,
                    content: render_table(rows),
                });
            }
            DocBlock::Image { blob_id, alt } => {
                if let Some((_, fmt)) = doc.blobs.get(blob_id) {
                    list_items.push(ListItem {
                        id: format!("office-blk-{local_idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: alt.clone(),
                        on_click: None,
                        content: UiNode::MediaStage {
                            id: format!("office-media-{local_idx}"),
                            source: MediaSource::Blob {
                                blob_id: blob_id.clone(),
                                format: *fmt,
                            },
                            width: None,
                            height: None,
                            interactive: false,
                            max_height: Some(460.0),
                            caption: (!alt.is_empty()).then(|| alt.clone()),
                            on_click: None,
                        },
                    });
                }
            }
            DocBlock::SlideCard {
                number,
                title,
                bullets,
                tables,
                images,
                notes,
            } => {
                let slide_lbl = title
                    .as_deref()
                    .map(|t| format!("{number}. {t}"))
                    .unwrap_or_else(|| format!("Slide {number}"));
                toc_items.push(ListItem {
                    id: format!("office-toc-{local_idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: slide_lbl.clone(),
                    on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                        list_id: "office-body".to_string(),
                        index: local_idx,
                    })),
                    content: UiNode::Text {
                        text: slide_lbl.clone(),
                        size: TextSize::Xs,
                        weight: TextWeight::Medium,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                });
                let card = render_slide_card(
                    *number,
                    title.as_deref(),
                    bullets,
                    tables,
                    images,
                    notes.as_deref(),
                    &doc.blobs,
                    locale,
                );
                let mut search = slide_lbl;
                for b in bullets {
                    search.push(' ');
                    search.push_str(b);
                }
                if let Some(n) = notes {
                    search.push(' ');
                    search.push_str(n);
                }
                list_items.push(ListItem {
                    id: format!("office-slide-{number}"),
                    depth: 0,
                    selected: false,
                    searchable_text: search,
                    on_click: None,
                    content: card,
                });
            }
        }
    }

    let body = UiNode::VirtualList {
        id: "office-body".to_string(),
        items: list_items,
        fixed_item_height: None,
        empty_message: Some(
            tr(
                locale,
                "空白文档",
                "空白文件",
                "空のドキュメント",
                "Empty document",
            )
            .to_string(),
        ),
        max_content_width: Some(if doc.is_presentation { 860.0 } else { 780.0 }),
        padding_x: Some(36.0),
        padding_y: Some(24.0),
        item_gap: Some(if doc.is_presentation { 18.0 } else { 6.0 }),
    };

    let count_str = if doc.is_presentation {
        match locale {
            Locale::ZhCn => format!("{total_blocks} 页幻灯片"),
            Locale::ZhTw => format!("{total_blocks} 頁投影片"),
            Locale::Ja => format!("{total_blocks} スライド"),
            Locale::En => format!("{total_blocks} slides"),
        }
    } else {
        match locale {
            Locale::ZhCn => format!("{total_blocks} 个段落/块"),
            Locale::ZhTw => format!("{total_blocks} 個段落/區塊"),
            Locale::Ja => format!("{total_blocks} ブロック"),
            Locale::En => format!("{total_blocks} blocks"),
        }
    };

    let mut view = PluginView::new("dev.glimpse.office", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format!(
        "{} · {} · {}",
        doc.format_label,
        count_str,
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = (!plain_copy.trim().is_empty()).then_some(DefaultCopy::Text {
        text: plain_copy,
        toast: None,
    });

    if !toc_items.is_empty() {
        view.left_sidebar = Some(SidebarSlot {
            id: "office-toc".to_string(),
            title: Some(
                if doc.is_presentation {
                    tr(locale, "幻灯片", "投影片", "スライド", "Slides")
                } else {
                    tr(locale, "目录大纲", "目錄大綱", "目次", "Outline")
                }
                .to_string(),
            ),
            default_width: 224.0,
            min_width: 150.0,
            max_width: 340.0,
            default_open: true,
            body: Box::new(UiNode::VirtualList {
                id: "office-toc-list".to_string(),
                items: toc_items,
                fixed_item_height: Some(28.0),
                empty_message: None,
                max_content_width: None,
                padding_x: Some(8.0),
                padding_y: Some(6.0),
                item_gap: Some(1.0),
            }),
        });
    }

    if page_count > 1 {
        view.header_items.push(pagination_header_stepper(
            "office-page",
            cur_page,
            page_count,
            format!("{}/{}", cur_page + 1, page_count),
            "page",
            None,
        ));
    }

    let mut st_fmt = StatusItem::left("office-fmt", doc.format_label);
    st_fmt.priority = 10;
    let mut st_cnt = StatusItem::left("office-cnt", count_str);
    st_cnt.priority = 20;
    view.status_items.push(st_fmt);
    view.status_items.push(st_cnt);

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            doc.format_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(t) = doc.title {
        kv.push((
            tr(locale, "标题", "標題", "タイトル", "Title").to_string(),
            t,
        ));
    }
    if let Some(a) = doc.author {
        kv.push((
            tr(locale, "作者", "作者", "作成者", "Author").to_string(),
            a,
        ));
    }
    if let Some(s) = doc.subject {
        kv.push((tr(locale, "主题", "主題", "件名", "Subject").to_string(), s));
    }
    if heading_count > 0 {
        kv.push((
            tr(locale, "标题数", "標題數", "見出し数", "Headings").to_string(),
            heading_count.to_string(),
        ));
    }
    if !doc.blobs.is_empty() {
        kv.push((
            tr(locale, "内嵌图片", "內嵌圖片", "埋め込み画像", "Images").to_string(),
            doc.blobs.len().to_string(),
        ));
    }
    view.inspector_sections.push(kv_section(
        "office-meta",
        tr(
            locale,
            "Office 文档信息",
            "Office 文件資訊",
            "Office ドキュメント情報",
            "Office Document",
        ),
        20,
        kv,
    ));

    for (blob_id, (bytes, _)) in doc.blobs {
        view.blobs.insert(blob_id, bytes);
    }

    Ok(view)
}

fn render_table(rows: &[Vec<String>]) -> UiNode {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).clamp(1, 20);
    let mut children = Vec::with_capacity(rows.len() * 2);
    for (r_idx, row) in rows.iter().take(200).enumerate() {
        if r_idx > 0 {
            children.push(UiNode::Divider);
        }
        let is_header = r_idx == 0;
        let cells: Vec<UiNode> = (0..cols)
            .map(|c| {
                let text = row.get(c).cloned().unwrap_or_default();
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 0.0,
                    padding: 8.0,
                    align: Align::Center,
                    justify: Justify::Start,
                    surface: SurfaceStyle::None,
                    border: false,
                    rounded: false,
                    fill: true,
                    max_width: None,
                    children: vec![UiNode::Text {
                        text,
                        size: TextSize::Sm,
                        weight: if is_header {
                            TextWeight::Semibold
                        } else {
                            TextWeight::Normal
                        },
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: true,
                        truncate: false,
                    }],
                }
            })
            .collect();
        children.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 4.0,
            padding: 2.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: if is_header {
                SurfaceStyle::Secondary
            } else {
                SurfaceStyle::None
            },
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
        children,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_slide_card(
    number: usize,
    title: Option<&str>,
    bullets: &[String],
    tables: &[Vec<Vec<String>>],
    images: &[String],
    notes: Option<&str>,
    blobs: &std::collections::HashMap<String, (Vec<u8>, ImageFormatKind)>,
    locale: Locale,
) -> UiNode {
    let mut body_children = Vec::new();

    body_children.push(UiNode::Stack {
        direction: Direction::Row,
        gap: 8.0,
        padding: 10.0,
        align: Align::Center,
        justify: Justify::Between,
        surface: SurfaceStyle::Secondary,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            UiNode::Text {
                text: title.unwrap_or("").to_string(),
                size: TextSize::Lg,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: None,
                selectable: true,
                truncate: true,
            },
            UiNode::Badge {
                text: format!("#{number}"),
                tone: UiTone::Accent,
            },
        ],
    });
    body_children.push(UiNode::Divider);

    let mut content_nodes = Vec::new();
    for b in bullets {
        content_nodes.push(UiNode::RichText {
            spans: vec![InlineSpan::Plain { text: b.clone() }],
            size: TextSize::Md,
            quote_bar: false,
            indent_level: 0,
            prefix: Some("•".to_string()),
            checked: None,
            monospace: false,
            margin_top: 0.0,
            margin_bottom: 4.0,
            line_height: Some(1.58),
            bottom_divider: false,
        });
    }
    for tbl in tables {
        content_nodes.push(render_table(tbl));
    }
    for (img_idx, blob_id) in images.iter().enumerate() {
        if let Some((_, fmt)) = blobs.get(blob_id) {
            content_nodes.push(UiNode::MediaStage {
                id: format!("slide-{number}-img-{img_idx}"),
                source: MediaSource::Blob {
                    blob_id: blob_id.clone(),
                    format: *fmt,
                },
                width: None,
                height: None,
                interactive: false,
                max_height: Some(360.0),
                caption: None,
                on_click: None,
            });
        }
    }
    if content_nodes.is_empty() && title.is_none() {
        content_nodes.push(UiNode::Text {
            text: tr(
                locale,
                "（空白幻灯片）",
                "（空白投影片）",
                "（空のスライド）",
                "(Empty slide)",
            )
            .to_string(),
            size: TextSize::Sm,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: false,
            truncate: false,
        });
    }

    body_children.push(UiNode::Stack {
        direction: Direction::Column,
        gap: 10.0,
        padding: 18.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: content_nodes,
    });

    if let Some(n) = notes {
        body_children.push(UiNode::Divider);
        body_children.push(UiNode::Stack {
            direction: Direction::Column,
            gap: 4.0,
            padding: 12.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Secondary,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Text {
                    text: tr(
                        locale,
                        "演讲者备注",
                        "演講者備註",
                        "発表者ノート",
                        "Speaker Notes",
                    )
                    .to_string(),
                    size: TextSize::Xs,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
                UiNode::RichText {
                    spans: vec![InlineSpan::Plain {
                        text: n.to_string(),
                    }],
                    size: TextSize::Sm,
                    quote_bar: true,
                    indent_level: 0,
                    prefix: None,
                    checked: None,
                    monospace: false,
                    margin_top: 0.0,
                    margin_bottom: 0.0,
                    line_height: Some(1.5),
                    bottom_divider: false,
                },
            ],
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
        children: body_children,
    }
}

export_stateful_plugin!(
    "dev.glimpse.office",
    OfficeSession,
    open_office,
    dispatch_office
);

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn write_zip(path: &std::path::Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn parses_docx_pptx_odt_and_rtf_end_to_end() {
        let dir = std::env::temp_dir().join(format!("glimpse-office-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. DOCX
        let docx_path = dir.join("spec.docx");
        let docx_xml = r#"<?xml version="1.0"?>
        <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
          <w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Architecture</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Glimpse</w:t></w:r><w:r><w:t> rocks.</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Val</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          </w:body>
        </w:document>"#;
        let core_xml = r#"<cp:coreProperties xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Design Spec</dc:title><dc:creator>RainVice</dc:creator></cp:coreProperties>"#;
        write_zip(
            &docx_path,
            &[
                ("word/document.xml", docx_xml.as_bytes()),
                ("docProps/core.xml", core_xml.as_bytes()),
            ],
        );
        let probe = FileProbe::from_path(&docx_path).unwrap();
        let view = open_office(
            &probe,
            &OfficeSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.left_sidebar.is_some());
        assert!(
            view.subtitle
                .as_deref()
                .unwrap_or("")
                .contains("Word Document")
        );

        // 2. PPTX
        let pptx_path = dir.join("deck.pptx");
        let slide1 = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <p:cSld><p:spTree>
            <p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Hello Slides</a:t></a:r></a:p></p:txBody></p:sp>
            <p:sp><p:txBody><a:p><a:r><a:t>First bullet point</a:t></a:r></a:p></p:txBody></p:sp>
          </p:spTree></p:cSld>
        </p:sld>"#;
        let slide1_rels = r#"<Relationships><Relationship Id="rId1" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#;
        let notes1 = r#"<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:p><a:r><a:t>Remember to smile</a:t></a:r></a:p></p:notes>"#;
        write_zip(
            &pptx_path,
            &[
                ("ppt/slides/slide1.xml", slide1.as_bytes()),
                ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
                ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
            ],
        );
        let p_probe = FileProbe::from_path(&pptx_path).unwrap();
        let p_view = open_office(
            &p_probe,
            &OfficeSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            p_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 slides")
        );

        // 3. ODT
        let odt_path = dir.join("memo.odt");
        let odt_xml = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
          <office:body><office:text><text:h text:outline-level="1">Memo</text:h><text:p>Body paragraph.</text:p></office:text></office:body>
        </office:document-content>"#;
        write_zip(&odt_path, &[("content.xml", odt_xml.as_bytes())]);
        let o_probe = FileProbe::from_path(&odt_path).unwrap();
        let o_view = open_office(
            &o_probe,
            &OfficeSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(o_view.left_sidebar.is_some());

        // 4. RTF
        let rtf_path = dir.join("note.rtf");
        std::fs::write(
            &rtf_path,
            r"{\rtf1\ansi{\fonttbl\f0 Arial;}\b Hello \b0 Glimpse \u20013? \par Second line}",
        )
        .unwrap();
        let r_probe = FileProbe::from_path(&rtf_path).unwrap();
        let r_view = open_office(
            &r_probe,
            &OfficeSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match r_view.default_copy {
            Some(DefaultCopy::Text { text, .. }) => {
                assert!(text.contains("Hello Glimpse 中"));
                assert!(text.contains("Second line"));
            }
            other => panic!("expected RTF copy text, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
