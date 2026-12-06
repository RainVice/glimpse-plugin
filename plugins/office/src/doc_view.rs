//! Pure-Rust document & presentation GPUI view builder for Word (`.docx`/`.docm`/`.odt`/`.rtf`)
//! and PowerPoint (`.pptx`/`.pptm`/`.odp`).

use anyhow::Result;
use glimpse_plugin_common::{
    CommonKey, common_str, tr,
    ui::{kv_section, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, DefaultCopy, Direction, EventTarget, FileProbe, HostEffect, IconToken, ImageFormatKind,
    InlineSpan, Justify, ListItem, Locale, MediaSource, PluginView, SidebarSlot, StatusItem,
    SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, format_bytes, spans_plain_text,
};

use crate::{
    OfficeSession,
    doc_ir::{DocBlock, OfficeDoc},
};

const SLIDES_PER_PAGE: usize = 30;

pub fn build_doc_view(
    probe: &FileProbe,
    session: &OfficeSession,
    doc: OfficeDoc,
    locale: Locale,
    banner: Option<UiNode>,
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

    let list_body = UiNode::VirtualList {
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

    let body = if let Some(top_banner) = banner {
        UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![top_banner, list_body],
        }
    } else {
        list_body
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
