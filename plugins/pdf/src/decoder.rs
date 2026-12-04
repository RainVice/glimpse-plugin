use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HostEffect,
    IconToken, ImageFormatKind, InspectorField, InspectorSection, Justify, ListItem, MediaSource,
    PluginView, SidebarSlot, StatusItem, SurfaceStyle, TabItem, TextSize, TextWeight, UiNode,
    UiTone, format_bytes,
};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::InterpreterSettings,
    hayro_syntax::{
        Pdf,
        object::{Array, Dict, Name, ObjRef, Object, String as PdfString},
    },
    render,
    vello_cpu::color::palette::css::WHITE,
};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};
use serde::{Deserialize, Serialize};

const MAX_PDF_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RENDERED_PAGES: usize = 32;
const TARGET_MAX_EDGE_PX: f32 = 1240.0;
const MAX_OUTLINE_ITEMS: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfSession {
    pub nav_tab: String,
    pub zoom_pct: u32,
}

impl Default for PdfSession {
    fn default() -> Self {
        Self {
            nav_tab: "thumbs".to_string(),
            zoom_pct: 100,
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
}

pub fn open_pdf(
    probe: &FileProbe,
    session: &PdfSession,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("pdf plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("PDF decode cancelled");
    }
    if probe.file_size > MAX_PDF_BYTES {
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
                max_width: Some(480.0),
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
                        text: format!(
                            "PDF exceeds {} instant-preview limit — press Enter to open in your default PDF reader.",
                            format_bytes(MAX_PDF_BYTES)
                        ),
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
        let mut view = PluginView::new("dev.glimpse.pdf", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::File);
        view.subtitle = Some(format!("PDF · {}", format_bytes(probe.file_size)));
        return Ok(view);
    }

    let bytes = fs::read(&probe.path)
        .with_context(|| format!("failed to read PDF: {}", probe.path.display()))?;
    let pdf =
        Pdf::new(Arc::new(bytes)).map_err(|err| anyhow::anyhow!("failed to parse PDF: {err:?}"))?;

    let outlines = extract_pdf_outlines(&pdf);
    let all_pages = pdf.pages();
    let page_count = all_pages.len();
    let render_count = page_count.min(MAX_RENDERED_PAGES);
    let truncated = page_count > render_count;

    let cache = RenderCache::new();
    let interp_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    let mut pages = Vec::with_capacity(render_count);
    for (idx, page) in all_pages.iter().take(render_count).enumerate() {
        if cancel.is_cancelled() {
            bail!("PDF page rendering cancelled");
        }
        let (raw_w, raw_h) = page.render_dimensions();
        let max_dim = raw_w.max(raw_h).max(1.0);
        let scale = (TARGET_MAX_EDGE_PX / max_dim).clamp(1.0, 1.85);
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

        pages.push(PdfPagePreview {
            page_number: idx + 1,
            width,
            height,
            png_bytes,
        });
    }

    let first_dims = pages.first().map(|p| (p.width, p.height));
    let zoom_factor = (session.zoom_pct.clamp(50, 240) as f32) / 100.0;
    let base_max_h = 840.0 * zoom_factor;

    let mut blobs = HashMap::with_capacity(pages.len());
    let mut page_items = Vec::with_capacity(pages.len());
    let mut thumb_items = Vec::with_capacity(pages.len());

    for (idx, page) in pages.into_iter().enumerate() {
        let blob_id = format!("page_{}", page.page_number);
        blobs.insert(blob_id.clone(), page.png_bytes);

        page_items.push(ListItem {
            id: format!("pdf-page-{}", page.page_number),
            depth: 0,
            selected: false,
            searchable_text: format!("Page {}", page.page_number),
            on_click: None,
            content: UiNode::Stack {
                direction: Direction::Column,
                gap: 6.0,
                padding: 10.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: vec![
                    UiNode::MediaStage {
                        id: format!("pdf-img-{}", page.page_number),
                        source: MediaSource::Blob {
                            blob_id: blob_id.clone(),
                            format: ImageFormatKind::Png,
                        },
                        width: Some(page.width),
                        height: Some(page.height),
                        interactive: false,
                        max_height: Some(base_max_h),
                        caption: None,
                        on_click: Some(EventTarget::host(HostEffect::OpenLightbox {
                            blob_id: blob_id.clone(),
                            format: ImageFormatKind::Png,
                            width: page.width,
                            height: page.height,
                            caption: format!("Page {} / {page_count}", page.page_number),
                        })),
                    },
                    UiNode::Text {
                        text: format!("Page {} / {page_count}", page.page_number),
                        size: TextSize::Xs,
                        weight: TextWeight::Medium,
                        tone: UiTone::Muted,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            },
        });

        thumb_items.push(ListItem {
            id: format!("pdf-thumb-{}", page.page_number),
            depth: 0,
            selected: false,
            searchable_text: format!("Page {}", page.page_number),
            on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                list_id: "pdf-pages".to_string(),
                index: idx,
            })),
            content: UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 4.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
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
                        max_height: Some(112.0),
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

    let body = UiNode::VirtualList {
        id: "pdf-pages".to_string(),
        items: page_items,
        fixed_item_height: None,
        empty_message: Some("PDF contains no renderable pages".to_string()),
    };

    let thumbs_list = UiNode::VirtualList {
        id: "pdf-thumbs-list".to_string(),
        items: thumb_items,
        fixed_item_height: None,
        empty_message: Some("No pages".to_string()),
    };

    let sidebar_body = if outlines.is_empty() {
        thumbs_list
    } else {
        let outline_items: Vec<ListItem> = outlines
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let target_idx = item
                    .page_number
                    .saturating_sub(1)
                    .min(render_count.saturating_sub(1));
                ListItem {
                    id: format!("pdf-bm-{i}"),
                    depth: item.level.min(5),
                    selected: false,
                    searchable_text: item.title.clone(),
                    on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                        list_id: "pdf-pages".to_string(),
                        index: target_idx,
                    })),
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
            empty_message: Some("No bookmarks".to_string()),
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
                    label: "Pages".to_string(),
                    icon: Some(IconToken::LayoutGrid),
                    on_select: Some(EventTarget::plugin_with("nav_tab", "thumbs")),
                    body: thumbs_list,
                },
                TabItem {
                    id: "outline".to_string(),
                    label: "Outline".to_string(),
                    icon: Some(IconToken::TableOfContents),
                    on_select: Some(EventTarget::plugin_with("nav_tab", "outline")),
                    body: outline_list,
                },
            ],
        }
    };

    let subtitle = format!(
        "PDF · {} {} · {}",
        page_count,
        if page_count == 1 { "page" } else { "pages" },
        format_bytes(probe.file_size)
    );

    let mut view = PluginView::new("dev.glimpse.pdf", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(subtitle);
    view.session_state = serde_json::to_string(session).ok();
    view.blobs = blobs;
    if render_count > 0 {
        view.default_copy = Some(DefaultCopy::BlobImage {
            blob_id: "page_1".to_string(),
            format: ImageFormatKind::Png,
        });
    }
    if render_count > 1 || !outlines.is_empty() {
        view.left_sidebar = Some(SidebarSlot {
            id: "pdf-nav".to_string(),
            title: Some("PDF Navigation".to_string()),
            default_width: 210.0,
            min_width: 150.0,
            max_width: 340.0,
            default_open: true,
            body: Box::new(sidebar_body),
        });
    }

    view.header_items.push(HeaderItem::Stepper {
        id: "pdf-zoom".to_string(),
        label: format!("{}%", session.zoom_pct),
        tooltip: Some("Reset page scale to 100%".to_string()),
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: EventTarget::plugin("zoom_out"),
        on_reset: Some(EventTarget::plugin("zoom_reset")),
        on_inc: EventTarget::plugin("zoom_in"),
    });

    let mut pages_st = StatusItem::left(
        "pdf-pages",
        format!(
            "{page_count} {}",
            if page_count == 1 { "page" } else { "pages" }
        ),
    );
    pages_st.priority = 10;
    view.status_items.push(pages_st);
    if truncated {
        let mut trunc_st = StatusItem::left(
            "pdf-trunc",
            format!("Rendered first {MAX_RENDERED_PAGES} pages"),
        );
        trunc_st.tone = UiTone::Warning;
        trunc_st.priority = 20;
        view.status_items.push(trunc_st);
    }

    let mut fields = vec![
        InspectorField::kv("Format", "PDF Document"),
        InspectorField::kv("Pages", page_count.to_string()),
        InspectorField::kv("Size", format_bytes(probe.file_size)),
    ];
    if !outlines.is_empty() {
        fields.push(InspectorField::kv("Bookmarks", outlines.len().to_string()));
    }
    if let Some((w, h)) = first_dims {
        fields.push(InspectorField::kv(
            "Rendered Page Size",
            format!("{w} × {h} px"),
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "pdf-details".to_string(),
        title: "PDF Document".to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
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

    // Build page ObjRef -> 1-based page number index by walking `/Pages` -> `/Kids`.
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

    fn minimal_valid_pdf() -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

        offsets.push(pdf.len());
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R >>\nendobj\n",
        );

        let stream = b"0.1 0.4 0.9 rg 20 20 160 80 re f\n";
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!("4 0 obj\n<< /Length {} >>\nstream\n", stream.len()).as_bytes(),
        );
        pdf.extend_from_slice(stream);
        pdf.extend_from_slice(b"endstream\nendobj\n");

        let xref_offset = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n")
                .as_bytes(),
        );
        pdf
    }

    #[test]
    fn rasterizes_pdf_page_to_png_with_hayro() {
        let dir = std::env::temp_dir().join(format!("glimpse-pdf-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.pdf");
        fs::write(&path, minimal_valid_pdf()).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_pdf(&probe, &PdfSession::default(), &CancelToken::new()).unwrap();
        match &view.body {
            UiNode::VirtualList { items, .. } => {
                assert_eq!(items.len(), 1);
            }
            other => panic!("expected VirtualList body, got {other:?}"),
        }
        let png = view.blobs.get("page_1").expect("expected page_1 PNG blob");
        assert!(png.starts_with(b"\x89PNG"));

        let _ = fs::remove_dir_all(&dir);
    }
}
