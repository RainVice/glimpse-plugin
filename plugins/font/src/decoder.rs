use std::fs;

use anyhow::{Context, Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, FontAsset, IconToken, InspectorField,
    InspectorSection, Justify, PluginView, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode,
    UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};
use ttf_parser::{Face, name_id};

const MAX_FONT_BYTES: u64 = 48 * 1024 * 1024;
const MAX_EMBED_FONT_BYTES: usize = 24 * 1024 * 1024;
const DEFAULT_SAMPLE_LATIN: &str = "The quick brown fox jumps over the lazy dog 0123456789";
const DEFAULT_SAMPLE_CJK: &str = "天地玄黄 宇宙洪荒 · The quick brown fox 0123456789";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FontSession {
    pub sample_text: String,
}

pub fn open_font(
    probe: &FileProbe,
    session: &FontSession,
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

    let data = fs::read(&probe.path)
        .with_context(|| format!("failed to read font: {}", probe.path.display()))?;
    let face =
        Face::parse(&data, 0).map_err(|err| anyhow::anyhow!("failed to parse font face: {err}"))?;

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

    let format_label = match probe.extension.as_deref() {
        Some("otf") => "OpenType Font (OTF)",
        Some("ttc" | "otc") => "Font Collection (TTC)",
        _ => "TrueType Font (TTF)",
    };

    let embedded_family = (data.len() <= MAX_EMBED_FONT_BYTES).then(|| family.clone());
    let sample = if session.sample_text.trim().is_empty() {
        if has_cjk {
            DEFAULT_SAMPLE_CJK.to_string()
        } else {
            DEFAULT_SAMPLE_LATIN.to_string()
        }
    } else {
        session.sample_text.clone()
    };

    let mut badges = vec![
        UiNode::Badge {
            text: subfamily.clone(),
            tone: UiTone::Accent,
        },
        UiNode::Badge {
            text: format!("Weight {weight}"),
            tone: UiTone::Default,
        },
        UiNode::Badge {
            text: format!("{glyph_count} glyphs"),
            tone: UiTone::Muted,
        },
        UiNode::Badge {
            text: if is_monospace {
                "Monospace".to_string()
            } else {
                "Proportional".to_string()
            },
            tone: UiTone::Muted,
        },
    ];
    if is_italic {
        badges.push(UiNode::Badge {
            text: "Italic".to_string(),
            tone: UiTone::Muted,
        });
    }
    if has_cjk {
        badges.push(UiNode::Badge {
            text: "CJK".to_string(),
            tone: UiTone::Accent,
        });
    }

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
                text: full_name.clone(),
                size: TextSize::H1,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: embedded_family.clone(),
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
                value: session.sample_text.clone(),
                placeholder: "Type custom preview text and press Enter…".to_string(),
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
                    text: sample.clone(),
                    size: sz,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: embedded_family.clone(),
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
                font_family: embedded_family.clone(),
                selectable: true,
                truncate: false,
            })
            .collect(),
    };

    let body = UiNode::Scroll {
        id: "font-scroll".to_string(),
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
    };

    let mut view = PluginView::new("dev.glimpse.font", full_name, body);
    view.title_icon = Some(IconToken::Type);
    view.subtitle = Some(format!(
        "{subfamily} · {glyph_count} glyphs · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    if let Some(fam) = embedded_family {
        view.font_assets.push(FontAsset {
            family: fam,
            blob_id: "font".to_string(),
        });
        view.blobs.insert("font".to_string(), data);
    }

    let mut fmt_st = StatusItem::left("font-fmt", format_label);
    fmt_st.priority = 10;
    let mut glyph_st = StatusItem::left("font-glyphs", format!("{glyph_count} glyphs"));
    glyph_st.priority = 20;
    view.status_items.push(fmt_st);
    view.status_items.push(glyph_st);

    let mut fields = vec![
        InspectorField::kv("Format", format_label),
        InspectorField::kv("Family", family),
        InspectorField::kv("Style", subfamily),
        InspectorField::kv("Weight", weight.to_string()),
        InspectorField::kv("Glyphs", glyph_count.to_string()),
        InspectorField::kv(
            "Spacing",
            if is_monospace {
                "Monospace"
            } else {
                "Proportional"
            },
        ),
        InspectorField::kv("CJK Support", if has_cjk { "Yes" } else { "Latin / Basic" }),
        InspectorField::kv("Size", format_bytes(probe.file_size)),
    ];
    if let Some(v) = version {
        fields.push(InspectorField::kv("Version", v));
    }
    if let Some(d) = designer {
        fields.push(InspectorField::kv("Designer", d));
    }
    if let Some(c) = copyright {
        fields.push(InspectorField::kv("Copyright", c));
    }
    view.inspector_sections.push(InspectorSection {
        id: "font-details".to_string(),
        title: "Font Face".to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
}

fn find_name(face: &Face<'_>, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == id && n.is_unicode())
        .find_map(|n| n.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
