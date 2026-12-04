use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HostEffect,
    IconToken, ImageFormatKind, InspectorField, InspectorSection, Justify, Locale, MediaSource,
    PluginView, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

struct DesignStrings {
    no_thumb: &'static str,
    embedded_preview: &'static str,
    fit: &'static str,
    reset_zoom_tip: &'static str,
    checkerboard_tip: &'static str,
    inspector_title: &'static str,
    prop_format: &'static str,
    prop_thumb_src: &'static str,
    prop_file_size: &'static str,
    prop_entries: &'static str,
}

fn design_strings(locale: Locale) -> DesignStrings {
    match locale {
        Locale::ZhCn => DesignStrings {
            no_thumb: "此设计文件包内未找到嵌入缩略图。",
            embedded_preview: "内置缩略图",
            fit: "适应",
            reset_zoom_tip: "重置缩放以适应窗口 (0)",
            checkerboard_tip: "切换透明网格背景",
            inspector_title: "设计文件包",
            prop_format: "格式",
            prop_thumb_src: "缩略图来源",
            prop_file_size: "文件大小",
            prop_entries: "包内条目数",
        },
        Locale::ZhTw => DesignStrings {
            no_thumb: "此設計檔案封包內未找到內嵌縮圖。",
            embedded_preview: "內嵌縮圖",
            fit: "符合",
            reset_zoom_tip: "重設縮放以符合視窗 (0)",
            checkerboard_tip: "切換透明棋盤格背景",
            inspector_title: "設計檔案封包",
            prop_format: "格式",
            prop_thumb_src: "縮圖來源",
            prop_file_size: "檔案大小",
            prop_entries: "封包項目數",
        },
        Locale::Ja => DesignStrings {
            no_thumb: "パッケージ内に埋め込みサムネイルが見つかりませんでした。",
            embedded_preview: "埋め込みプレビュー",
            fit: "全体表示",
            reset_zoom_tip: "ウィンドウに合わせてリセット (0)",
            checkerboard_tip: "透過チェッカーボードを切替",
            inspector_title: "デザインパッケージ",
            prop_format: "形式",
            prop_thumb_src: "サムネイル元",
            prop_file_size: "ファイルサイズ",
            prop_entries: "パッケージ項目数",
        },
        Locale::En => DesignStrings {
            no_thumb: "No embedded preview thumbnail found inside package.",
            embedded_preview: "Embedded Preview",
            fit: "Fit",
            reset_zoom_tip: "Reset zoom to fit (0)",
            checkerboard_tip: "Toggle transparency checkerboard",
            inspector_title: "Design Package",
            prop_format: "Format",
            prop_thumb_src: "Thumbnail Source",
            prop_file_size: "File Size",
            prop_entries: "Package Entries",
        },
    }
}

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

pub fn open_design(probe: &FileProbe, locale: Locale, cancel: &CancelToken) -> Result<PluginView> {
    if probe.is_dir {
        bail!("design plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("thumbnail decode cancelled");
    }
    let (kind_label, candidates) =
        spec(probe).ok_or_else(|| anyhow::anyhow!("unsupported design file"))?;
    let s = design_strings(locale);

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
                        text: s.no_thumb.to_string(),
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
            title: s.inspector_title.to_string(),
            priority: 20,
            fields: vec![
                InspectorField::kv(s.prop_format, kind_label),
                InspectorField::kv(s.prop_file_size, format_bytes(probe.file_size)),
                InspectorField::kv(s.prop_entries, entry_count.to_string()),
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

    let caption = match locale {
        Locale::ZhCn => format!("提取自 {entry_name}"),
        Locale::ZhTw => format!("提取自 {entry_name}"),
        Locale::Ja => format!("{entry_name} から抽出"),
        Locale::En => format!("Extracted from {entry_name}"),
    };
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
        caption: Some(caption),
        on_click: None,
    };

    let mut view = PluginView::new("dev.glimpse.design", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{kind_label} · {} · {}",
        s.embedded_preview,
        format_bytes(probe.file_size)
    ));
    view.blobs.insert("thumbnail".to_string(), encoded_bytes);
    view.default_copy = Some(DefaultCopy::BlobImage {
        blob_id: "thumbnail".to_string(),
        format,
    });

    view.header_items.push(HeaderItem::Stepper {
        id: "design-zoom".to_string(),
        label: s.fit.to_string(),
        tooltip: Some(s.reset_zoom_tip.to_string()),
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
        tooltip: Some(s.checkerboard_tip.to_string()),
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
        title: s.inspector_title.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv(s.prop_format, kind_label),
            InspectorField::kv(s.prop_thumb_src, entry_name),
            InspectorField::kv(s.prop_file_size, format_bytes(probe.file_size)),
            InspectorField::kv(s.prop_entries, entry_count.to_string()),
        ],
    });

    Ok(view)
}
