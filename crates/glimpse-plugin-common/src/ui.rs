use glimpse_plugin_sdk::{
    Align, Direction, EventTarget, HeaderItem, HostEffect, IconToken, InspectorField,
    InspectorSection, Justify, ListItem, Locale, SidebarSlot, SurfaceStyle, TextSize, TextWeight,
    UiNode, UiTone,
};

use crate::tr;

/// Standardized Word-Wrap + Minimap header toggle buttons shared by all source/text views.
pub fn source_toolbar_items(locale: Locale) -> [HeaderItem; 2] {
    [
        HeaderItem::icon_btn(
            "wrap",
            IconToken::TextWrap,
            tr(
                locale,
                "切换自动换行 (Alt+Z)",
                "切換自動換行 (Alt+Z)",
                "折り返し切替 (Alt+Z)",
                "Toggle Word Wrap (Alt+Z)",
            ),
            false,
            EventTarget::host(HostEffect::ToggleWordWrap),
        ),
        HeaderItem::icon_btn(
            "minimap",
            IconToken::Map,
            tr(
                locale,
                "切换迷你地图",
                "切換迷你地圖",
                "ミニマップ切替",
                "Toggle Minimap",
            ),
            false,
            EventTarget::host(HostEffect::ToggleMinimap),
        ),
    ]
}

/// Standardized collapsible left outline/TOC sidebar backed by a fixed-height `VirtualList`.
pub fn outline_sidebar(
    id: impl Into<String>,
    list_id: impl Into<String>,
    title: impl Into<String>,
    default_width: f32,
    max_width: f32,
    items: Vec<ListItem>,
    empty_message: Option<String>,
) -> SidebarSlot {
    SidebarSlot {
        id: id.into(),
        title: Some(title.into()),
        default_width,
        min_width: 150.0,
        max_width,
        default_open: true,
        body: Box::new(UiNode::VirtualList {
            id: list_id.into(),
            items,
            fixed_item_height: Some(28.0),
            empty_message,
            max_content_width: None,
            padding_x: Some(8.0),
            padding_y: Some(6.0),
            item_gap: Some(1.0),
        }),
    }
}

/// Centered, clean Islands notice card (used for empty states, encrypted files, or fallback notices).
pub fn notice_card(
    icon: IconToken,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    tone: UiTone,
) -> UiNode {
    let surface = match tone {
        UiTone::Warning => SurfaceStyle::WarningSoft,
        UiTone::Danger => SurfaceStyle::DangerSoft,
        UiTone::Accent => SurfaceStyle::AccentSoft,
        _ => SurfaceStyle::Card,
    };
    UiNode::Stack {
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
            gap: 10.0,
            padding: 20.0,
            align: Align::Center,
            justify: Justify::Center,
            surface,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(480.0),
            children: vec![
                UiNode::Icon {
                    icon,
                    size: 28.0,
                    tone,
                },
                UiNode::Text {
                    text: title.into(),
                    size: TextSize::Md,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
                UiNode::Text {
                    text: subtitle.into(),
                    size: TextSize::Sm,
                    weight: TextWeight::Normal,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: true,
                    truncate: false,
                },
            ],
        }],
    }
}

/// Builds an [`InspectorSection`] from `(label, value)` pairs, automatically omitting blank values.
pub fn kv_section<L: Into<String>>(
    id: impl Into<String>,
    title: impl Into<String>,
    priority: i32,
    fields: Vec<(L, String)>,
) -> InspectorSection {
    InspectorSection {
        id: id.into(),
        title: title.into(),
        priority,
        fields: fields
            .into_iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(k, v)| InspectorField::kv(k, v))
            .collect(),
    }
}

/// Standardized Header pagination stepper (`prev` / label / `next`) dispatching `event_id` with page index payload.
pub fn pagination_header_stepper(
    id: impl Into<String>,
    page: usize,
    total_pages: usize,
    label: impl Into<String>,
    event_id: impl Into<String>,
    tooltip: Option<String>,
) -> HeaderItem {
    let event = event_id.into();
    let prev_page = page.saturating_sub(1);
    let next_page = (page + 1).min(total_pages.saturating_sub(1));
    HeaderItem::Stepper {
        id: id.into(),
        label: label.into(),
        tooltip,
        dec_icon: IconToken::ChevronLeft,
        inc_icon: IconToken::ChevronRight,
        on_dec: EventTarget::plugin_with(event.clone(), prev_page.to_string()),
        on_reset: Some(EventTarget::plugin_with(event.clone(), "0")),
        on_inc: EventTarget::plugin_with(event, next_page.to_string()),
    }
}

/// Compact top filter bar (`UiNode::Input` + optional right-side count badge).
pub fn filter_bar(
    id: impl Into<String>,
    value: impl Into<String>,
    placeholder: impl Into<String>,
    event_id: impl Into<String>,
    summary: Option<String>,
) -> UiNode {
    let ev = event_id.into();
    let mut children = vec![UiNode::Input {
        id: id.into(),
        value: value.into(),
        placeholder: placeholder.into(),
        on_change: Some(EventTarget::plugin(ev.clone())),
        on_submit: Some(EventTarget::plugin(ev)),
    }];
    if let Some(text) = summary {
        children.push(UiNode::Badge {
            text,
            tone: UiTone::Muted,
        });
    }
    UiNode::Stack {
        direction: Direction::Row,
        gap: 8.0,
        padding: 8.0,
        align: Align::Center,
        justify: Justify::Between,
        surface: SurfaceStyle::PanelHeader,
        border: true,
        rounded: false,
        fill: false,
        max_width: None,
        children,
    }
}

/// Escapes HTML special characters for safe interpolation inside WebView templates or SVG text.
pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Standard RFC 4648 Base64 encoder (zero extra dependency, shared across plugins for data URIs).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Builds a `data:<mime>;base64,...` URI from raw bytes.
pub fn data_uri(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64_encode(bytes))
}

/// Standard RFC 4648 Base64 decoder (ignores ASCII whitespace, supports standard and URL-safe alphabets).
/// Bounded by `max_output_bytes` to protect against memory exhaustion on untrusted inputs.
pub fn base64_decode(input: &str, max_output_bytes: usize) -> Option<Vec<u8>> {
    fn decode_char(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity((input.len() / 4 * 3).min(max_output_bytes));
    let mut buf = [0u8; 4];
    let mut count = 0usize;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        buf[count] = decode_char(b)?;
        count += 1;
        if count == 4 {
            if out.len() + 3 > max_output_bytes {
                return None;
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            count = 0;
        }
    }

    match count {
        0 => Some(out),
        1 => None,
        2 => {
            if out.len() + 1 > max_output_bytes {
                return None;
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            Some(out)
        }
        3 => {
            if out.len() + 2 > max_output_bytes {
                return None;
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            Some(out)
        }
        _ => unreachable!(),
    }
}
