use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, locale_of,
    media_meta::{format_duration, probe_media_meta},
    tr,
    ui::{data_uri, kv_section},
    webview::{MediaPlayerKind, MediaPlayerMeta, build_media_player_html},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, HeaderItem, HostBridge, IconToken,
    ImageFormatKind, Justify, Locale, MediaSource, PluginView, RenderContext, SegmentOption,
    StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, VectorShape, WebFrameSource,
    format_bytes,
};
use serde::{Deserialize, Serialize};

const MAX_TAG_SCAN_BYTES: usize = 8 * 1024 * 1024;
const WAVEFORM_BARS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSession {
    /// `"player"` (Web Audio hardware streaming player) or `"card"` (zero-WebView GPUI info card).
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "player".to_string()
}

impl Default for AudioSession {
    fn default() -> Self {
        Self {
            mode: default_mode(),
        }
    }
}

#[derive(Default)]
struct AudioTags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover_art: Option<(ImageFormatKind, Vec<u8>)>,
    waveform: Vec<u8>,
}

pub fn dispatch_audio(
    _probe: &FileProbe,
    session: &mut AudioSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    if event_id == "mode"
        && let Some(m) = payload
    {
        session.mode = if m == "card" {
            "card".to_string()
        } else {
            "player".to_string()
        };
        return Ok(DispatchOutcome::Render);
    }
    bail!("unknown audio event `{event_id}`")
}

pub fn open_audio(
    probe: &FileProbe,
    session: &AudioSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("audio plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("audio decode cancelled");
    }
    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("audio");
    let meta = probe_media_meta(&probe.path);
    let tags = extract_tags(probe, ext);

    let format_label = meta
        .as_ref()
        .map(|m| {
            m.audio_codec
                .as_deref()
                .map(|c| format!("{} ({c})", m.container))
                .unwrap_or_else(|| m.container.clone())
        })
        .unwrap_or_else(|| ext.to_ascii_uppercase());

    let display_title = tags
        .title
        .clone()
        .unwrap_or_else(|| probe.file_name.clone());

    let duration_secs = meta.as_ref().and_then(|m| m.duration_secs);
    let sample_rate = meta.as_ref().and_then(|m| m.sample_rate_hz);
    let channels = meta.as_ref().and_then(|m| m.channels);
    let bitrate_kbps = meta.as_ref().and_then(|m| m.bitrate_kbps);
    let bits_per_sample = meta.as_ref().and_then(|m| m.bits_per_sample);

    let mut parts = vec![format_label.clone()];
    if let Some(dur) = duration_secs {
        parts.push(format_duration(dur));
    }
    if let Some(sr) = sample_rate {
        parts.push(format!("{:.1} kHz", f64::from(sr) / 1000.0));
    }
    if let Some(br) = bitrate_kbps {
        parts.push(format!("{br} kbps"));
    }
    parts.push(format_bytes(probe.file_size));
    let subtitle_str = parts.join(" · ");

    let mut cover_blob: Option<Vec<u8>> = None;
    let body = if session.mode == "card" {
        build_gpui_card(
            &display_title,
            &format_label,
            duration_secs,
            sample_rate,
            channels,
            bitrate_kbps,
            &tags,
            locale,
            &mut cover_blob,
        )
    } else {
        let cover_uri = tags.cover_art.as_ref().map(|(fmt, bytes)| {
            let mime = match fmt {
                ImageFormatKind::Png => "image/png",
                ImageFormatKind::Webp => "image/webp",
                _ => "image/jpeg",
            };
            data_uri(mime, bytes)
        });
        let codec_badge = Some(match (sample_rate, bits_per_sample, bitrate_kbps) {
            (Some(sr), Some(bps), _) => {
                format!("{format_label} · {:.1} kHz · {bps}-bit", sr as f64 / 1000.0)
            }
            (Some(sr), None, Some(br)) => {
                format!("{format_label} · {:.1} kHz · {br} kbps", sr as f64 / 1000.0)
            }
            _ => format_label.clone(),
        });
        let player_meta = MediaPlayerMeta {
            title: display_title.clone(),
            subtitle: subtitle_str.clone(),
            artist: tags.artist.clone(),
            album: tags.album.clone(),
            codec_badge,
            duration_secs,
        };
        let html = build_media_player_html(
            MediaPlayerKind::Audio,
            ctx.dark_mode,
            locale,
            &player_meta,
            cover_uri.as_deref(),
        );
        UiNode::WebFrame {
            id: "audio-player".to_string(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: false,
            wait_ipc_ready: true,
        }
    };

    let mut view = PluginView::new("dev.glimpse.audio", display_title, body);
    view.title_icon = Some(IconToken::Music);
    view.subtitle = Some(subtitle_str);
    if let Some(bytes) = cover_blob {
        view.blobs.insert("cover".to_string(), bytes);
    }

    view.header_items.push(HeaderItem::Segmented {
        id: "audio-mode".to_string(),
        selected: session.mode.clone(),
        options: vec![
            SegmentOption {
                value: "player".to_string(),
                icon: Some(IconToken::Music),
                label: tr(locale, "播放器", "播放器", "プレーヤー", "Player").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("mode", "player"),
            },
            SegmentOption {
                value: "card".to_string(),
                icon: Some(IconToken::Info),
                label: tr(locale, "信息卡", "資訊卡", "情報カード", "Card").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("mode", "card"),
            },
        ],
    });

    let mut fmt_st = StatusItem::left("audio-fmt", format_label.clone());
    fmt_st.priority = 10;
    view.status_items.push(fmt_st);
    if let Some(dur) = duration_secs {
        let mut dur_st = StatusItem::left("audio-dur", format_duration(dur));
        dur_st.priority = 20;
        view.status_items.push(dur_st);
    }

    let mut fields = vec![
        (common_str(locale, CommonKey::Format), format_label),
        (
            common_str(locale, CommonKey::FileSize),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(t) = tags.title {
        fields.push((tr(locale, "标题", "標題", "タイトル", "Title"), t));
    }
    if let Some(a) = tags.artist {
        fields.push((tr(locale, "艺术家", "演出者", "アーティスト", "Artist"), a));
    }
    if let Some(alb) = tags.album {
        fields.push((tr(locale, "专辑", "專輯", "アルバム", "Album"), alb));
    }
    if let Some(dur) = duration_secs {
        fields.push((
            common_str(locale, CommonKey::Duration),
            format_duration(dur),
        ));
    }
    if let Some(sr) = sample_rate {
        fields.push((
            common_str(locale, CommonKey::SampleRate),
            format!("{sr} Hz"),
        ));
    }
    if let Some(ch) = channels {
        let ch_label = match ch {
            1 => tr(
                locale,
                "单声道 (1ch)",
                "單聲道 (1ch)",
                "モノラル (1ch)",
                "Mono (1ch)",
            )
            .to_string(),
            2 => tr(
                locale,
                "立体声 (2ch)",
                "立體聲 (2ch)",
                "ステレオ (2ch)",
                "Stereo (2ch)",
            )
            .to_string(),
            n => format!("{n} ch"),
        };
        fields.push((common_str(locale, CommonKey::Channels), ch_label));
    }
    if let Some(br) = bitrate_kbps {
        fields.push((common_str(locale, CommonKey::Bitrate), format!("{br} kbps")));
    }
    view.inspector_sections.push(kv_section(
        "audio-details",
        tr(locale, "音频", "音訊", "オーディオ", "Audio"),
        20,
        fields,
    ));

    Ok(view)
}

#[allow(clippy::too_many_arguments)]
fn build_gpui_card(
    display_title: &str,
    format_label: &str,
    duration_secs: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    bitrate_kbps: Option<u32>,
    tags: &AudioTags,
    locale: Locale,
    cover_blob: &mut Option<Vec<u8>>,
) -> UiNode {
    let mut meta_badges = vec![UiNode::Badge {
        text: format_label.to_string(),
        tone: UiTone::Accent,
    }];
    if let Some(dur) = duration_secs {
        meta_badges.push(UiNode::Badge {
            text: format_duration(dur),
            tone: UiTone::Default,
        });
    }
    if let Some(sr) = sample_rate {
        meta_badges.push(UiNode::Badge {
            text: format!("{:.1} kHz", f64::from(sr) / 1000.0),
            tone: UiTone::Muted,
        });
    }
    if let Some(ch) = channels {
        meta_badges.push(UiNode::Badge {
            text: match ch {
                1 => tr(locale, "单声道", "單聲道", "モノラル", "Mono").to_string(),
                2 => tr(locale, "立体声", "立體聲", "ステレオ", "Stereo").to_string(),
                n => format!("{n} ch"),
            },
            tone: UiTone::Muted,
        });
    }
    if let Some(br) = bitrate_kbps {
        meta_badges.push(UiNode::Badge {
            text: format!("{br} kbps"),
            tone: UiTone::Muted,
        });
    }

    let mut text_col = vec![UiNode::Text {
        text: display_title.to_string(),
        size: TextSize::Xl,
        weight: TextWeight::Semibold,
        tone: UiTone::Default,
        monospace: false,
        font_family: None,
        selectable: true,
        truncate: false,
    }];
    if let Some(artist) = &tags.artist {
        let line = match &tags.album {
            Some(album) => format!("{artist} — {album}"),
            None => artist.clone(),
        };
        text_col.push(UiNode::Text {
            text: line,
            size: TextSize::Sm,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        });
    }
    text_col.push(UiNode::Stack {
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
        children: meta_badges,
    });

    let artwork_node = if let Some((fmt, bytes)) = &tags.cover_art {
        *cover_blob = Some(bytes.clone());
        UiNode::MediaStage {
            id: "audio-cover".to_string(),
            source: MediaSource::Blob {
                blob_id: "cover".to_string(),
                format: *fmt,
            },
            width: Some(128),
            height: Some(128),
            interactive: false,
            max_height: Some(128.0),
            caption: None,
            on_click: None,
        }
    } else {
        UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 28.0,
            align: Align::Center,
            justify: Justify::Center,
            surface: SurfaceStyle::AccentSoft,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(120.0),
            children: vec![UiNode::Icon {
                icon: IconToken::Music,
                size: 40.0,
                tone: UiTone::Accent,
            }],
        }
    };

    let mut card_children = vec![UiNode::Stack {
        direction: Direction::Row,
        gap: 18.0,
        padding: 0.0,
        align: Align::Center,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            artwork_node,
            UiNode::Stack {
                direction: Direction::Column,
                gap: 8.0,
                padding: 0.0,
                align: Align::Stretch,
                justify: Justify::Center,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: text_col,
            },
        ],
    }];

    if !tags.waveform.is_empty() {
        let count = tags.waveform.len() as f32;
        let slot_w = 1.0 / count;
        let bar_w = slot_w * 0.62;
        let shapes: Vec<VectorShape> = tags
            .waveform
            .iter()
            .enumerate()
            .map(|(idx, &peak)| {
                let h = (f32::from(peak) / 100.0).clamp(0.08, 0.94);
                let y = (1.0 - h) * 0.5;
                let x = idx as f32 * slot_w + (slot_w - bar_w) * 0.5;
                VectorShape::Rect {
                    x,
                    y,
                    w: bar_w,
                    h,
                    radius: 2.0,
                    tone: UiTone::Accent,
                    opacity: 0.88,
                    normalized: true,
                }
            })
            .collect();
        card_children.push(UiNode::Divider);
        card_children.push(UiNode::VectorCanvas {
            width: None,
            height: 88.0,
            shapes,
        });
    }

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
            gap: 16.0,
            padding: 24.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(620.0),
            children: card_children,
        }],
    }
}

fn extract_tags(probe: &FileProbe, ext: &str) -> AudioTags {
    let mut out = AudioTags::default();
    let Ok(mut file) = File::open(&probe.path) else {
        return out;
    };
    match ext {
        "wav" => extract_wav_waveform(&mut file, &mut out),
        "flac" => extract_flac_tags(&mut file, &mut out),
        "mp3" => extract_id3v2_tags(&mut file, &mut out),
        _ => {}
    }
    out
}

fn extract_wav_waveform(file: &mut File, out: &mut AudioTags) {
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err()
        || &header[0..4] != b"RIFF"
        || &header[8..12] != b"WAVE"
    {
        return;
    }
    let mut bits_per_sample: u16 = 16;
    loop {
        let mut chunk_hdr = [0u8; 8];
        if file.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let id = &chunk_hdr[0..4];
        let size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let pos = file.stream_position().unwrap_or(0);
        if id == b"fmt " && size >= 16 {
            let mut fmt_buf = [0u8; 16];
            if file.read_exact(&mut fmt_buf).is_ok() {
                bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            }
        } else if id == b"data" && size > 0 && bits_per_sample == 16 {
            out.waveform = sample_wav_pcm16_waveform(file, pos, u64::from(size));
            break;
        }
        let next = pos.saturating_add(u64::from(size) + (u64::from(size) & 1));
        if file.seek(SeekFrom::Start(next)).is_err() {
            break;
        }
    }
}

fn sample_wav_pcm16_waveform(file: &mut File, offset: u64, data_size: u64) -> Vec<u8> {
    let mut peaks = Vec::with_capacity(WAVEFORM_BARS);
    let step = (data_size / WAVEFORM_BARS as u64).max(2);
    let mut buf = [0u8; 512];
    for i in 0..WAVEFORM_BARS {
        let pos = offset + (i as u64).saturating_mul(step);
        if file.seek(SeekFrom::Start(pos)).is_err() {
            peaks.push(8);
            continue;
        }
        let n = file.read(&mut buf).unwrap_or(0);
        let mut peak: i32 = 0;
        for &[lo, hi] in buf[..n].as_chunks::<2>().0 {
            let sample = i16::from_le_bytes([lo, hi]) as i32;
            peak = peak.max(sample.abs());
        }
        let norm = ((peak as f32 / i16::MAX as f32) * 100.0).clamp(6.0, 100.0) as u8;
        peaks.push(norm);
    }
    peaks
}

fn extract_flac_tags(file: &mut File, out: &mut AudioTags) {
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() || &magic != b"fLaC" {
        return;
    }
    loop {
        let mut hdr = [0u8; 4];
        if file.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        let len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);
        if len > MAX_TAG_SCAN_BYTES {
            let _ = file.seek(SeekFrom::Current(len as i64));
        } else {
            let mut body = vec![0u8; len];
            if file.read_exact(&mut body).is_err() {
                break;
            }
            match block_type {
                4 => parse_vorbis_comment(&body, out),
                6 if out.cover_art.is_none() => out.cover_art = parse_flac_picture(&body),
                _ => {}
            }
        }
        if is_last {
            break;
        }
    }
}

fn parse_vorbis_comment(data: &[u8], out: &mut AudioTags) {
    if data.len() < 4 {
        return;
    }
    let vendor_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut pos = 4usize.saturating_add(vendor_len);
    if pos + 4 > data.len() {
        return;
    }
    let count = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    pos += 4;
    for _ in 0..count.min(128) {
        if pos + 4 > data.len() {
            break;
        }
        let len =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if pos + len > data.len() {
            break;
        }
        if let Ok(entry) = std::str::from_utf8(&data[pos..pos + len])
            && let Some((key, val)) = entry.split_once('=')
        {
            let value = val.trim().to_string();
            if !value.is_empty() {
                match key.to_ascii_uppercase().as_str() {
                    "TITLE" => out.title = Some(value),
                    "ARTIST" => out.artist = Some(value),
                    "ALBUM" => out.album = Some(value),
                    _ => {}
                }
            }
        }
        pos += len;
    }
}

fn parse_flac_picture(data: &[u8]) -> Option<(ImageFormatKind, Vec<u8>)> {
    if data.len() < 32 {
        return None;
    }
    let mime_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let mut pos = 8usize.checked_add(mime_len)?;
    if pos + 4 > data.len() {
        return None;
    }
    let mime = std::str::from_utf8(&data[8..8 + mime_len]).unwrap_or("");
    let desc_len =
        u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
    pos = pos.checked_add(4 + desc_len + 16)?;
    if pos + 4 > data.len() {
        return None;
    }
    let img_len =
        u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
    pos += 4;
    if pos + img_len > data.len() || img_len == 0 {
        return None;
    }
    let bytes = data[pos..pos + img_len].to_vec();
    let kind = detect_cover_format(mime, &bytes)?;
    Some((kind, bytes))
}

fn extract_id3v2_tags(file: &mut File, out: &mut AudioTags) {
    let mut hdr = [0u8; 10];
    if file.read_exact(&mut hdr).is_err() || &hdr[0..3] != b"ID3" {
        return;
    }
    let major_ver = hdr[3];
    let tag_size = decode_synchsafe(&hdr[6..10]);
    if tag_size <= MAX_TAG_SCAN_BYTES {
        let mut tag_buf = vec![0u8; tag_size];
        if file.read_exact(&mut tag_buf).is_ok() {
            parse_id3v2_frames(&tag_buf, major_ver, out);
        }
    }
}

fn decode_synchsafe(bytes: &[u8]) -> usize {
    ((bytes[0] as usize & 0x7F) << 21)
        | ((bytes[1] as usize & 0x7F) << 14)
        | ((bytes[2] as usize & 0x7F) << 7)
        | (bytes[3] as usize & 0x7F)
}

fn parse_id3v2_frames(data: &[u8], major_ver: u8, out: &mut AudioTags) {
    if major_ver < 3 {
        return;
    }
    let mut pos = 0usize;
    while pos + 10 <= data.len() {
        let frame_id = &data[pos..pos + 4];
        if frame_id == [0, 0, 0, 0] {
            break;
        }
        let size = if major_ver >= 4 {
            decode_synchsafe(&data[pos + 4..pos + 8])
        } else {
            u32::from_be_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                as usize
        };
        pos += 10;
        if size == 0 || pos + size > data.len() {
            break;
        }
        let body = &data[pos..pos + size];
        match frame_id {
            b"TIT2" => out.title = decode_id3_text(body),
            b"TPE1" => out.artist = decode_id3_text(body),
            b"TALB" => out.album = decode_id3_text(body),
            b"APIC" if out.cover_art.is_none() => out.cover_art = decode_id3_apic(body),
            _ => {}
        }
        pos += size;
    }
}

fn decode_id3_text(body: &[u8]) -> Option<String> {
    if body.len() < 2 {
        return None;
    }
    let enc = body[0];
    let raw = &body[1..];
    let decoded = match enc {
        0 => raw.iter().map(|&b| b as char).collect::<String>(),
        1 | 2 => {
            let (le, slice) = if raw.starts_with(&[0xFF, 0xFE]) {
                (true, &raw[2..])
            } else if raw.starts_with(&[0xFE, 0xFF]) {
                (false, &raw[2..])
            } else {
                (enc == 1, raw)
            };
            let u16s: Vec<u16> = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[b0, b1]| {
                    if le {
                        u16::from_le_bytes([b0, b1])
                    } else {
                        u16::from_be_bytes([b0, b1])
                    }
                })
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        3 => String::from_utf8_lossy(raw).into_owned(),
        _ => return None,
    };
    let clean = decoded.trim_matches('\0').trim().to_string();
    (!clean.is_empty()).then_some(clean)
}

fn decode_id3_apic(body: &[u8]) -> Option<(ImageFormatKind, Vec<u8>)> {
    if body.len() < 8 {
        return None;
    }
    let enc = body[0];
    let mime_end = body[1..].iter().position(|&b| b == 0)? + 1;
    let mime = std::str::from_utf8(&body[1..mime_end]).unwrap_or("");
    let desc_start = mime_end + 2;
    if desc_start >= body.len() {
        return None;
    }
    let img_start = if enc == 1 || enc == 2 {
        let mut i = desc_start;
        while i + 1 < body.len() {
            if body[i] == 0 && body[i + 1] == 0 {
                i += 2;
                break;
            }
            i += 2;
        }
        i
    } else {
        body[desc_start..].iter().position(|&b| b == 0)? + desc_start + 1
    };
    if img_start >= body.len() {
        return None;
    }
    let bytes = body[img_start..].to_vec();
    let kind = detect_cover_format(mime, &bytes)?;
    Some((kind, bytes))
}

fn detect_cover_format(mime: &str, bytes: &[u8]) -> Option<ImageFormatKind> {
    if bytes.starts_with(b"\x89PNG") || mime.contains("png") {
        Some(ImageFormatKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || mime.contains("jpeg")
        || mime.contains("jpg")
    {
        Some(ImageFormatKind::Jpeg)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageFormatKind::Webp)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn renders_streaming_player_and_gpui_card_fallback_for_wav() {
        let path =
            std::env::temp_dir().join(format!("glimpse-audio-p1-{}.wav", std::process::id()));
        let sample_rate: u32 = 8000;
        let samples = 4000usize;
        let data_bytes = (samples * 2) as u32;

        let mut f = File::create(&path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&sample_rate.to_le_bytes()).unwrap();
        f.write_all(&(sample_rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_bytes.to_le_bytes()).unwrap();
        for i in 0..samples {
            let v: i16 = if (i / 100) % 2 == 0 { 16000 } else { -16000 };
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        drop(f);

        let probe = FileProbe::from_path(&path).unwrap();
        let ctx = RenderContext::default();
        let host = HostBridge::noop();

        // Default mode: WebFrame hardware player with Web Audio visualizer
        let player_view = open_audio(
            &probe,
            &AudioSession::default(),
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            player_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("8.0 kHz")
        );
        assert!(matches!(
            &player_view.body,
            UiNode::WebFrame { source: WebFrameSource::Html { html }, .. } if html.contains("createAnalyser")
        ));

        // Card mode: zero-WebView GPUI card with 64-bar VectorCanvas waveform
        let card_view = open_audio(
            &probe,
            &AudioSession {
                mode: "card".into(),
            },
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        let has_waveform = match &card_view.body {
            UiNode::Stack { children, .. } => match children.first() {
                Some(UiNode::Stack { children: card, .. }) => card.iter().any(|n| {
                    matches!(n, UiNode::VectorCanvas { shapes, .. } if shapes.len() == WAVEFORM_BARS)
                }),
                _ => false,
            },
            _ => false,
        };
        assert!(has_waveform);

        let _ = std::fs::remove_file(&path);
    }
}
