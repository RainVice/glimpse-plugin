use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HostEffect,
    IconToken, ImageFormatKind, InspectorField, InspectorSection, Justify, MediaSource, PluginView,
    StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

const DESIGN_EXTENSIONS: &[(&str, &str, &[&str])] = &[
    ("fig", "Figma Design", &["thumbnail.png", "canvas.png"]),
    (
        "sketch",
        "Sketch Document",
        &["previews/preview.png", "preview.png"],
    ),
    (
        "xmind",
        "XMind Mind Map",
        &["Thumbnails/thumbnail.png", "thumbnail.png"],
    ),
    ("kra", "Krita Document", &["mergedimage.png", "preview.png"]),
];

fn spec(probe: &FileProbe) -> Option<(&'static str, &'static [&'static str])> {
    let ext = probe.extension.as_deref()?;
    DESIGN_EXTENSIONS
        .iter()
        .find(|(e, _, _)| *e == ext)
        .map(|(_, label, candidates)| (*label, *candidates))
}

pub fn open_design(probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView> {
    if probe.is_dir {
        bail!("design plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("thumbnail decode cancelled");
    }
    let (kind_label, candidates) =
        spec(probe).ok_or_else(|| anyhow::anyhow!("unsupported design file"))?;

    let file = File::open(&probe.path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let entry_count = archive.len();

    let mut extracted: Option<(String, Vec<u8>)> = None;
    for &candidate in candidates {
        if let Ok(mut entry) = archive.by_name(candidate) {
            let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            entry.read_to_end(&mut bytes)?;
            extracted = Some((candidate.to_string(), bytes));
            break;
        }
    }

    let Some((entry_name, encoded_bytes)) = extracted else {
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
                        text: kind_label.to_string(),
                        size: TextSize::Md,
                        weight: TextWeight::Semibold,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                    UiNode::Text {
                        text: "No embedded preview thumbnail found inside package.".to_string(),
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
        let mut view = PluginView::new("dev.glimpse.design", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!("{kind_label} · {}", format_bytes(probe.file_size)));
        view.inspector_sections.push(InspectorSection {
            id: "design-details".to_string(),
            title: "Design Package".to_string(),
            priority: 20,
            fields: vec![
                InspectorField::kv("Format", kind_label),
                InspectorField::kv("File Size", format_bytes(probe.file_size)),
                InspectorField::kv("Package Entries", entry_count.to_string()),
            ],
        });
        return Ok(view);
    };

    let format = if encoded_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormatKind::Jpeg
    } else {
        ImageFormatKind::Png
    };

    let dims = image::ImageReader::new(std::io::Cursor::new(&encoded_bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());

    let body = UiNode::MediaStage {
        id: "design-thumb".to_string(),
        source: MediaSource::Blob {
            blob_id: "thumbnail".to_string(),
            format,
        },
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        interactive: true,
        max_height: None,
        caption: Some(format!("Extracted from {entry_name}")),
        on_click: None,
    };

    let mut view = PluginView::new("dev.glimpse.design", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{kind_label} · Embedded Preview · {}",
        format_bytes(probe.file_size)
    ));
    view.blobs.insert("thumbnail".to_string(), encoded_bytes);
    view.default_copy = Some(DefaultCopy::BlobImage {
        blob_id: "thumbnail".to_string(),
        format,
    });

    view.header_items.push(HeaderItem::Stepper {
        id: "design-zoom".to_string(),
        label: "Fit".to_string(),
        tooltip: Some("Reset zoom to fit (0)".to_string()),
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: EventTarget::host(HostEffect::MediaZoom {
            media_id: "design-thumb".to_string(),
            delta: -1,
        }),
        on_reset: Some(EventTarget::host(HostEffect::MediaReset {
            media_id: "design-thumb".to_string(),
        })),
        on_inc: EventTarget::host(HostEffect::MediaZoom {
            media_id: "design-thumb".to_string(),
            delta: 1,
        }),
    });
    view.header_items.push(HeaderItem::Button {
        id: "checkerboard".to_string(),
        icon: Some(IconToken::Grid2x2),
        label: None,
        tooltip: Some("Toggle transparency checkerboard".to_string()),
        active: false,
        primary: false,
        disabled: false,
        action: EventTarget::host(HostEffect::MediaToggleCheckerboard {
            media_id: "design-thumb".to_string(),
        }),
    });

    let mut kind_status = StatusItem::left("design-kind", kind_label);
    kind_status.priority = 10;
    view.status_items.push(kind_status);

    view.inspector_sections.push(InspectorSection {
        id: "design-details".to_string(),
        title: "Design Package".to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv("Format", kind_label),
            InspectorField::kv("Thumbnail Source", entry_name),
            InspectorField::kv("File Size", format_bytes(probe.file_size)),
            InspectorField::kv("Package Entries", entry_count.to_string()),
        ],
    });

    Ok(view)
}
