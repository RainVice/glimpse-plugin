use std::path::{Path, PathBuf};

use anyhow::Result;
use glimpse_plugin_common::io::read_bounded;
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HostEffect,
    IconToken, InspectorField, InspectorSection, Justify, Locale, PluginView, SurfaceStyle,
    TextSize, TextWeight, UiNode, UiTone, WebFrameSource, format_bytes,
};

use crate::decoder::html_strings;

const MAX_LNK_BYTES: usize = 256 * 1024;
const MAX_URL_BYTES: usize = 64 * 1024;

pub(crate) fn decode_lnk_shortcut(
    probe: &FileProbe,
    locale: Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let s = html_strings(locale);
    let (bytes, _) = read_bounded(&probe.path, MAX_LNK_BYTES, cancel)?;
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

pub(crate) fn decode_url_shortcut(
    probe: &FileProbe,
    locale: Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let s = html_strings(locale);
    let (raw_bytes, _) = read_bounded(&probe.path, MAX_URL_BYTES, cancel)?;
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
            binding: None,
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
