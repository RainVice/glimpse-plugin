//! Shared zero-extra-dependency pure-Rust media container & stream header inspector.
//!
//! Reused across `plugins/audio`, `plugins/video`, and `plugins/mediainfo` so MP4/MKV/AVI/FLV/
//! WAV/FLAC/MP3/OGG/PNG/JPEG/WebP/GIF container probing is implemented exactly once.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use glimpse_plugin_sdk::{InspectorSection, Locale};

use crate::{CommonKey, common_str, tr, ui::kv_section};

/// Structured media container and stream characteristics extracted from file headers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaMeta {
    pub container: String,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration_secs: Option<f64>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
    pub bits_per_sample: Option<u16>,
    pub color_info: Option<String>,
    pub animated: Option<bool>,
}

/// Formats seconds as `MM:SS` or `HH:MM:SS`.
pub fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Probes container & stream metadata from `path` using fast bounded header/tail reads.
pub fn probe_media_meta(path: &Path) -> Option<MediaMeta> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 12 {
        return None;
    }

    let head_len = file_len.min(256 * 1024) as usize;
    let mut head = vec![0u8; head_len];
    let n = file.read(&mut head).ok()?;
    head.truncate(n);

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut meta = if head.len() >= 12 && &head[4..8] == b"ftyp" {
        parse_mp4(&mut file, file_len, &head)
    } else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        parse_ebml(&head, &ext)
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"AVI " {
        parse_avi(&head)
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        parse_wav(&head)
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        parse_webp(&head)
    } else if head.starts_with(b"fLaC") {
        parse_flac(&head)
    } else if head.starts_with(b"OggS") {
        parse_ogg(&mut file, file_len, &head)
    } else if head.starts_with(b"FLV") {
        parse_flv(&head)
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        parse_png(&head)
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        parse_jpeg(&head)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        parse_gif(&head)
    } else if head.starts_with(b"ID3")
        || matches!(ext.as_str(), "mp3" | "aac")
        || (head.len() >= 2 && head[0] == 0xFF && (head[1] & 0xE0) == 0xE0)
    {
        parse_mp3(&head, file_len)
    } else if ext == "ts" && head.len() >= 377 && head[0] == 0x47 && head[188] == 0x47 {
        Some(MediaMeta {
            container: "MPEG-TS".to_string(),
            ..Default::default()
        })
    } else if head.starts_with(&[
        0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA,
    ]) {
        Some(MediaMeta {
            container: "ASF / WMV".to_string(),
            ..Default::default()
        })
    } else {
        None
    }?;

    if meta.bitrate_kbps.is_none()
        && let Some(dur) = meta.duration_secs
        && dur > 0.1
    {
        let kbps = ((file_len as f64 * 8.0) / dur / 1000.0).round() as u32;
        if kbps > 0 {
            meta.bitrate_kbps = Some(kbps);
        }
    }

    Some(meta)
}

/// Converts [`MediaMeta`] into a localized right-hand Inspector section.
pub fn media_meta_to_inspector_section(meta: &MediaMeta, locale: Locale) -> InspectorSection {
    let mut fields: Vec<(&str, String)> = Vec::new();
    fields.push((
        common_str(locale, CommonKey::Container),
        meta.container.clone(),
    ));
    if let Some(vc) = &meta.video_codec {
        fields.push((
            tr(
                locale,
                "视频编码",
                "視訊編碼",
                "映像コーデック",
                "Video Codec",
            ),
            vc.clone(),
        ));
    }
    if let Some(ac) = &meta.audio_codec {
        fields.push((
            tr(
                locale,
                "音频编码",
                "音訊編碼",
                "音声コーデック",
                "Audio Codec",
            ),
            ac.clone(),
        ));
    }
    if let (Some(w), Some(h)) = (meta.width, meta.height) {
        let ratio = aspect_ratio_label(w, h);
        let val = if ratio.is_empty() {
            format!("{w} × {h}")
        } else {
            format!("{w} × {h} ({ratio})")
        };
        fields.push((common_str(locale, CommonKey::Dimensions), val));
    }
    if let Some(fps) = meta.fps
        && fps > 0.5
        && fps < 1000.0
    {
        fields.push((
            common_str(locale, CommonKey::FrameRate),
            format!("{fps:.2} fps"),
        ));
    }
    if let Some(dur) = meta.duration_secs
        && dur > 0.0
    {
        fields.push((
            common_str(locale, CommonKey::Duration),
            format_duration(dur),
        ));
    }
    if let Some(kbps) = meta.bitrate_kbps {
        let val = if kbps >= 1000 {
            format!("{:.2} Mbps", kbps as f64 / 1000.0)
        } else {
            format!("{kbps} kbps")
        };
        fields.push((common_str(locale, CommonKey::Bitrate), val));
    }
    if let Some(sr) = meta.sample_rate_hz {
        fields.push((
            common_str(locale, CommonKey::SampleRate),
            format!("{:.1} kHz", sr as f64 / 1000.0),
        ));
    }
    if let Some(ch) = meta.channels {
        let label = match ch {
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
            6 => "5.1 (6ch)".to_string(),
            8 => "7.1 (8ch)".to_string(),
            n => format!("{n}ch"),
        };
        fields.push((common_str(locale, CommonKey::Channels), label));
    }
    if let Some(bps) = meta.bits_per_sample {
        fields.push((
            tr(locale, "位深", "位元深度", "ビット深度", "Bit Depth"),
            format!("{bps}-bit"),
        ));
    }
    if let Some(color) = &meta.color_info {
        fields.push((tr(locale, "色彩", "色彩", "カラー", "Color"), color.clone()));
    }
    if let Some(anim) = meta.animated {
        fields.push((
            tr(locale, "动态图像", "動態影像", "アニメーション", "Animated"),
            if anim {
                tr(locale, "是", "是", "はい", "Yes").to_string()
            } else {
                tr(locale, "否", "否", "いいえ", "No").to_string()
            },
        ));
    }

    kv_section(
        "mediainfo",
        tr(
            locale,
            "媒体编码信息",
            "媒體編碼資訊",
            "メディア情報",
            "Media Info",
        ),
        25,
        fields,
    )
}

fn aspect_ratio_label(w: u32, h: u32) -> String {
    if w == 0 || h == 0 {
        return String::new();
    }
    fn gcd(mut a: u32, mut b: u32) -> u32 {
        while b != 0 {
            let r = a % b;
            a = b;
            b = r;
        }
        a.max(1)
    }
    let g = gcd(w, h);
    let rw = w / g;
    let rh = h / g;
    if rw <= 32 && rh <= 32 {
        format!("{rw}:{rh}")
    } else {
        format!("{:.2}:1", w as f64 / h as f64)
    }
}

// ── MP4 / MOV / M4A / M4V ───────────────────────────────────────────────────────────────────────

fn read_be_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn read_be_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
fn read_be_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(off..off + 8)?.try_into().ok()?))
}
fn read_le_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn read_le_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn parse_mp4(file: &mut File, file_len: u64, head: &[u8]) -> Option<MediaMeta> {
    let brand = std::str::from_utf8(head.get(8..12)?).unwrap_or("mp4 ");
    let container = match brand.trim() {
        "qt" => "QuickTime MOV",
        "M4A" => "MPEG-4 Audio (M4A)",
        "M4V" => "MPEG-4 Video (M4V)",
        "avif" | "avis" => "AVIF",
        "heic" | "heix" | "mif1" | "msf1" => "HEIF / HEIC",
        _ => "MP4 (ISO BMFF)",
    }
    .to_string();

    let mut meta = MediaMeta {
        container,
        ..Default::default()
    };

    // Locate `moov` atom by walking top-level boxes (supports fast-start AND moov-at-end files!)
    let mut offset = 0u64;
    let mut moov_bytes: Option<Vec<u8>> = None;
    let mut steps = 0usize;
    while offset + 8 <= file_len && steps < 64 {
        steps += 1;
        let mut hdr = [0u8; 16];
        if file.seek(SeekFrom::Start(offset)).is_err() {
            break;
        }
        let read_n = file.read(&mut hdr).unwrap_or(0);
        if read_n < 8 {
            break;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let fourcc = &hdr[4..8];
        let (box_size, hdr_len) = if size32 == 1 && read_n >= 16 {
            (u64::from_be_bytes(hdr[8..16].try_into().ok()?), 16u64)
        } else if size32 == 0 {
            (file_len - offset, 8u64)
        } else {
            (size32, 8u64)
        };
        if box_size < hdr_len || offset + box_size > file_len {
            break;
        }
        if fourcc == b"moov" {
            let payload_len = (box_size - hdr_len).min(2 * 1024 * 1024) as usize;
            let mut buf = vec![0u8; payload_len];
            if file.seek(SeekFrom::Start(offset + hdr_len)).is_ok()
                && file.read_exact(&mut buf).is_ok()
            {
                moov_bytes = Some(buf);
            }
            break;
        }
        offset += box_size;
    }

    if let Some(moov) = moov_bytes {
        walk_mp4_boxes(&moov, &mut meta, 0);
    } else {
        walk_mp4_boxes(head, &mut meta, 0);
    }
    Some(meta)
}

fn walk_mp4_boxes(data: &[u8], meta: &mut MediaMeta, depth: usize) {
    if depth > 6 {
        return;
    }
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let fourcc = &data[pos + 4..pos + 8];
        let (box_len, hdr_len) = if size32 == 0 {
            (data.len() - pos, 8)
        } else if size32 == 1 && pos + 16 <= data.len() {
            let s64 = read_be_u64(data, pos + 8).unwrap_or(0) as usize;
            (s64, 16)
        } else {
            (size32, 8)
        };
        if box_len < hdr_len || pos + box_len > data.len() {
            break;
        }
        let body = &data[pos + hdr_len..pos + box_len];
        match fourcc {
            b"mvhd" => {
                if let Some(&ver) = body.first() {
                    if ver == 0 && body.len() >= 20 {
                        let ts = read_be_u32(body, 12).unwrap_or(0);
                        let dur = read_be_u32(body, 16).unwrap_or(0);
                        if ts > 0 && dur > 0 {
                            meta.duration_secs = Some(dur as f64 / ts as f64);
                        }
                    } else if ver == 1 && body.len() >= 32 {
                        let ts = read_be_u32(body, 20).unwrap_or(0);
                        let dur = read_be_u64(body, 24).unwrap_or(0);
                        if ts > 0 && dur > 0 {
                            meta.duration_secs = Some(dur as f64 / ts as f64);
                        }
                    }
                }
            }
            b"tkhd" => {
                if let Some(&ver) = body.first() {
                    let dim_off = if ver == 1 { 88 } else { 76 };
                    if body.len() >= dim_off + 8 {
                        let w = read_be_u32(body, dim_off).unwrap_or(0) >> 16;
                        let h = read_be_u32(body, dim_off + 4).unwrap_or(0) >> 16;
                        if w > 0 && h > 0 && meta.width.is_none() {
                            meta.width = Some(w);
                            meta.height = Some(h);
                        }
                    }
                }
            }
            b"stsd" => {
                // FullBox: 4 bytes version/flags, 4 bytes entry_count, then sample entry boxes
                if body.len() >= 16 {
                    let entry_fourcc = &body[12..16];
                    match entry_fourcc {
                        b"avc1" | b"avc3" => meta.video_codec = Some("H.264 / AVC".into()),
                        b"hvc1" | b"hev1" => meta.video_codec = Some("H.265 / HEVC".into()),
                        b"av01" => meta.video_codec = Some("AV1".into()),
                        b"vp09" => meta.video_codec = Some("VP9".into()),
                        b"vp08" => meta.video_codec = Some("VP8".into()),
                        b"mp4v" => meta.video_codec = Some("MPEG-4 Visual".into()),
                        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" => {
                            meta.video_codec = Some("Apple ProRes".into());
                        }
                        b"mp4a" => {
                            meta.audio_codec = Some("AAC".into());
                            if body.len() >= 42 {
                                if let Some(ch) = read_be_u16(body, 32)
                                    && (1..=16).contains(&ch)
                                {
                                    meta.channels = Some(ch);
                                }
                                if let Some(sr) = read_be_u32(body, 38) {
                                    let hz = sr >> 16;
                                    if (8000..=384000).contains(&hz) {
                                        meta.sample_rate_hz = Some(hz);
                                    }
                                }
                            }
                        }
                        b"Opus" => meta.audio_codec = Some("Opus".into()),
                        b"fLaC" => meta.audio_codec = Some("FLAC".into()),
                        b"alac" => meta.audio_codec = Some("ALAC".into()),
                        b"ac-3" => meta.audio_codec = Some("Dolby AC-3".into()),
                        b"ec-3" => meta.audio_codec = Some("Dolby E-AC-3".into()),
                        b".mp3" => meta.audio_codec = Some("MP3".into()),
                        _ => {}
                    }
                    // VisualSampleEntry stores width/height at +32 / +34 from sample entry start (+8)
                    if matches!(
                        entry_fourcc,
                        b"avc1" | b"avc3" | b"hvc1" | b"hev1" | b"av01" | b"vp09" | b"vp08"
                    ) && body.len() >= 44
                    {
                        let w = read_be_u16(body, 32).unwrap_or(0) as u32;
                        let h = read_be_u16(body, 34).unwrap_or(0) as u32;
                        if w > 0 && h > 0 {
                            meta.width = Some(w);
                            meta.height = Some(h);
                        }
                    }
                }
            }
            b"ispe" => {
                // HEIF/AVIF ImageSpatialExtentsProperty
                if body.len() >= 12 {
                    let w = read_be_u32(body, 4).unwrap_or(0);
                    let h = read_be_u32(body, 8).unwrap_or(0);
                    if w > 0 && h > 0 {
                        meta.width = Some(w);
                        meta.height = Some(h);
                    }
                }
            }
            b"trak" | b"mdia" | b"minf" | b"stbl" | b"iprp" | b"ipco" => {
                walk_mp4_boxes(body, meta, depth + 1);
            }
            b"meta" if body.len() > 4 => {
                walk_mp4_boxes(&body[4..], meta, depth + 1);
            }
            _ => {}
        }
        pos += box_len;
    }
}

// ── MKV / WebM (EBML) ───────────────────────────────────────────────────────────────────────────

fn read_vint(data: &[u8], pos: usize, strip_marker: bool) -> Option<(u64, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if width > 8 || pos + width > data.len() {
        return None;
    }
    let mut val = if strip_marker {
        (first & ((1u8 << (8 - width)).wrapping_sub(1))) as u64
    } else {
        first as u64
    };
    for &b in &data[pos + 1..pos + width] {
        val = (val << 8) | b as u64;
    }
    Some((val, width))
}

fn parse_ebml(data: &[u8], ext: &str) -> Option<MediaMeta> {
    let container = if ext == "webm" || data.windows(4).any(|w| w == b"webm") {
        "WebM (Matroska)"
    } else {
        "Matroska (MKV)"
    }
    .to_string();
    let mut meta = MediaMeta {
        container,
        ..Default::default()
    };
    let mut timescale_ns: u64 = 1_000_000;
    let mut raw_duration: Option<f64> = None;

    fn scan_ebml(
        data: &[u8],
        meta: &mut MediaMeta,
        timescale_ns: &mut u64,
        raw_duration: &mut Option<f64>,
        depth: usize,
    ) {
        if depth > 5 {
            return;
        }
        let mut pos = 0usize;
        while pos < data.len() {
            let Some((id, id_len)) = read_vint(data, pos, false) else {
                break;
            };
            pos += id_len;
            let Some((size, sz_len)) = read_vint(data, pos, true) else {
                break;
            };
            pos += sz_len;
            let unknown_size = size == ((1u64 << (7 * sz_len)) - 1);
            let end = if unknown_size {
                data.len()
            } else {
                pos.saturating_add(size as usize).min(data.len())
            };
            let body = &data[pos..end];
            match id {
                // Master containers: Segment, Info, Tracks, TrackEntry, Video, Audio
                0x18538067 | 0x1549A966 | 0x1654AE6B | 0xAE | 0xE0 | 0xE1 => {
                    scan_ebml(body, meta, timescale_ns, raw_duration, depth + 1);
                }
                0x2AD7B1 => {
                    // TimestampScale
                    if let Some(v) = read_ebml_uint(body)
                        && v > 0
                    {
                        *timescale_ns = v;
                    }
                }
                0x4489 => {
                    // Duration (float4 or float8)
                    if body.len() == 4 {
                        *raw_duration = Some(f32::from_be_bytes(body.try_into().unwrap()) as f64);
                    } else if body.len() == 8 {
                        *raw_duration = Some(f64::from_be_bytes(body.try_into().unwrap()));
                    }
                }
                0x86 => {
                    // CodecID
                    let cid = String::from_utf8_lossy(body);
                    if cid.starts_with("V_") {
                        let nice = match cid.as_ref() {
                            "V_MPEG4/ISO/AVC" => "H.264 / AVC",
                            "V_MPEGH/ISO/HEVC" => "H.265 / HEVC",
                            "V_VP9" => "VP9",
                            "V_VP8" => "VP8",
                            "V_AV1" => "AV1",
                            other => other.trim_start_matches("V_"),
                        };
                        meta.video_codec = Some(nice.to_string());
                    } else if cid.starts_with("A_") {
                        let nice = match cid.as_ref() {
                            "A_OPUS" => "Opus",
                            "A_VORBIS" => "Vorbis",
                            "A_AAC" => "AAC",
                            "A_FLAC" => "FLAC",
                            "A_AC3" => "Dolby AC-3",
                            "A_EAC3" => "Dolby E-AC-3",
                            "A_MPEG/L3" => "MP3",
                            other => other.trim_start_matches("A_"),
                        };
                        meta.audio_codec = Some(nice.to_string());
                    }
                }
                0xB0 => {
                    if let Some(w) = read_ebml_uint(body) {
                        meta.width = Some(w as u32);
                    }
                }
                0xBA => {
                    if let Some(h) = read_ebml_uint(body) {
                        meta.height = Some(h as u32);
                    }
                }
                0x23E383 => {
                    // DefaultDuration (ns per frame)
                    if let Some(ns) = read_ebml_uint(body)
                        && ns > 0
                        && meta.fps.is_none()
                    {
                        let fps = 1_000_000_000.0 / ns as f64;
                        if (1.0..=240.0).contains(&fps) {
                            meta.fps = Some(fps);
                        }
                    }
                }
                0xB5 => {
                    let sr = if body.len() == 4 {
                        Some(f32::from_be_bytes(body.try_into().unwrap()) as f64)
                    } else if body.len() == 8 {
                        Some(f64::from_be_bytes(body.try_into().unwrap()))
                    } else {
                        None
                    };
                    if let Some(hz) = sr
                        && hz >= 8000.0
                    {
                        meta.sample_rate_hz = Some(hz.round() as u32);
                    }
                }
                0x9F => {
                    if let Some(ch) = read_ebml_uint(body) {
                        meta.channels = Some(ch as u16);
                    }
                }
                0x6264 => {
                    if let Some(bps) = read_ebml_uint(body) {
                        meta.bits_per_sample = Some(bps as u16);
                    }
                }
                0x1F43B675 => break, // Cluster reached — stop scanning metadata
                _ => {}
            }
            if unknown_size {
                break;
            }
            pos = end;
        }
    }

    scan_ebml(data, &mut meta, &mut timescale_ns, &mut raw_duration, 0);
    if let Some(dur) = raw_duration {
        meta.duration_secs = Some((dur * timescale_ns as f64) / 1_000_000_000.0);
    }
    Some(meta)
}

fn read_ebml_uint(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 8 {
        return None;
    }
    let mut v = 0u64;
    for &byte in b {
        v = (v << 8) | byte as u64;
    }
    Some(v)
}

// ── AVI ─────────────────────────────────────────────────────────────────────────────────────────

fn parse_avi(data: &[u8]) -> Option<MediaMeta> {
    let mut meta = MediaMeta {
        container: "AVI (RIFF)".to_string(),
        ..Default::default()
    };
    if let Some(pos) = find_bytes(data, b"avih")
        && pos + 48 <= data.len()
    {
        let body = &data[pos + 8..];
        let usec_per_frame = read_le_u32(body, 0).unwrap_or(0);
        let total_frames = read_le_u32(body, 16).unwrap_or(0);
        let w = read_le_u32(body, 32).unwrap_or(0);
        let h = read_le_u32(body, 36).unwrap_or(0);
        if w > 0 && h > 0 {
            meta.width = Some(w);
            meta.height = Some(h);
        }
        if usec_per_frame > 0 {
            meta.fps = Some(1_000_000.0 / usec_per_frame as f64);
            if total_frames > 0 {
                meta.duration_secs = Some((total_frames as f64 * usec_per_frame as f64) / 1e6);
            }
        }
    }
    if let Some(pos) = find_bytes(data, b"vids")
        && pos + 8 <= data.len()
    {
        let fourcc = String::from_utf8_lossy(&data[pos + 4..pos + 8])
            .trim()
            .to_string();
        if !fourcc.is_empty() {
            meta.video_codec = Some(fourcc);
        }
    }
    Some(meta)
}

// ── FLV ─────────────────────────────────────────────────────────────────────────────────────────

fn parse_flv(data: &[u8]) -> Option<MediaMeta> {
    if data.len() < 9 {
        return None;
    }
    let flags = data[4];
    let mut meta = MediaMeta {
        container: "Flash Video (FLV)".to_string(),
        video_codec: if (flags & 0x01) != 0 {
            Some("FLV Video".into())
        } else {
            None
        },
        audio_codec: if (flags & 0x04) != 0 {
            Some("FLV Audio".into())
        } else {
            None
        },
        ..Default::default()
    };
    // Quick AMF0 double scan for common keys
    if let Some(v) = find_amf0_number(data, b"duration") {
        meta.duration_secs = Some(v);
    }
    if let Some(v) = find_amf0_number(data, b"width") {
        meta.width = Some(v.round() as u32);
    }
    if let Some(v) = find_amf0_number(data, b"height") {
        meta.height = Some(v.round() as u32);
    }
    if let Some(v) = find_amf0_number(data, b"framerate") {
        meta.fps = Some(v);
    }
    Some(meta)
}

fn find_amf0_number(data: &[u8], key: &[u8]) -> Option<f64> {
    let pos = find_bytes(data, key)?;
    let val_pos = pos + key.len();
    if *data.get(val_pos)? != 0x00 || val_pos + 9 > data.len() {
        return None;
    }
    let v = f64::from_be_bytes(data[val_pos + 1..val_pos + 9].try_into().ok()?);
    v.is_finite().then_some(v)
}

// ── WAV / FLAC / MP3 / OGG ──────────────────────────────────────────────────────────────────────

fn parse_wav(data: &[u8]) -> Option<MediaMeta> {
    let mut meta = MediaMeta {
        container: "WAV (RIFF)".to_string(),
        ..Default::default()
    };
    let mut pos = 12usize;
    let mut byte_rate = 0u32;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = read_le_u32(data, pos + 4)? as usize;
        let body_start = pos + 8;
        if id == b"fmt " && body_start + 16 <= data.len() {
            let fmt_tag = read_le_u16(data, body_start)?;
            meta.audio_codec = Some(match fmt_tag {
                1 => "PCM".into(),
                3 => "IEEE Float PCM".into(),
                6 => "A-law".into(),
                7 => "u-law".into(),
                _ => format!("WAV (0x{fmt_tag:04X})"),
            });
            meta.channels = read_le_u16(data, body_start + 2);
            meta.sample_rate_hz = read_le_u32(data, body_start + 4);
            byte_rate = read_le_u32(data, body_start + 8).unwrap_or(0);
            meta.bits_per_sample = read_le_u16(data, body_start + 14);
            if byte_rate > 0 {
                meta.bitrate_kbps = Some((byte_rate * 8) / 1000);
            }
        } else if id == b"data" && byte_rate > 0 {
            meta.duration_secs = Some(size as f64 / byte_rate as f64);
            break;
        }
        let step = size + (size & 1);
        pos = body_start.saturating_add(step);
    }
    Some(meta)
}

fn parse_flac(data: &[u8]) -> Option<MediaMeta> {
    if data.len() < 42 {
        return None;
    }
    let block_type = data[4] & 0x7F;
    if block_type != 0 {
        return None;
    }
    let si = &data[8..42];
    let sr = ((si[10] as u32) << 12) | ((si[11] as u32) << 4) | ((si[12] as u32) >> 4);
    let ch = (((si[12] >> 1) & 0x07) + 1) as u16;
    let bps = ((((si[12] & 0x01) as u16) << 4) | ((si[13] >> 4) as u16)) + 1;
    let total_samples = (((si[13] & 0x0F) as u64) << 32)
        | ((si[14] as u64) << 24)
        | ((si[15] as u64) << 16)
        | ((si[16] as u64) << 8)
        | (si[17] as u64);
    let duration_secs = if sr > 0 && total_samples > 0 {
        Some(total_samples as f64 / sr as f64)
    } else {
        None
    };
    Some(MediaMeta {
        container: "FLAC".to_string(),
        audio_codec: Some("FLAC Lossless".to_string()),
        sample_rate_hz: (sr > 0).then_some(sr),
        channels: Some(ch),
        bits_per_sample: Some(bps),
        duration_secs,
        ..Default::default()
    })
}

fn parse_mp3(data: &[u8], file_len: u64) -> Option<MediaMeta> {
    let mut start = 0usize;
    if data.len() >= 10 && &data[0..3] == b"ID3" {
        let size = ((data[6] as usize & 0x7F) << 21)
            | ((data[7] as usize & 0x7F) << 14)
            | ((data[8] as usize & 0x7F) << 7)
            | (data[9] as usize & 0x7F);
        start = (10 + size).min(data.len());
    }
    let scan_end = data.len().saturating_sub(4);
    for i in start..scan_end {
        if data[i] != 0xFF || (data[i + 1] & 0xE0) != 0xE0 {
            continue;
        }
        let ver_bits = (data[i + 1] >> 3) & 0x03;
        let layer_bits = (data[i + 1] >> 1) & 0x03;
        let br_idx = (data[i + 2] >> 4) as usize;
        let sr_idx = ((data[i + 2] >> 2) & 0x03) as usize;
        let ch_mode = (data[i + 3] >> 6) & 0x03;
        if ver_bits == 1 || layer_bits == 0 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
            continue;
        }
        let is_v1 = ver_bits == 3;
        let sr_table = if is_v1 {
            [44100u32, 48000, 32000]
        } else if ver_bits == 2 {
            [22050, 24000, 16000]
        } else {
            [11025, 12000, 8000]
        };
        let br_v1_l3 = [
            0u32, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        let br_v2_l3 = [
            0u32, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160,
        ];
        let kbps = if is_v1 {
            br_v1_l3[br_idx]
        } else {
            br_v2_l3[br_idx]
        };
        let sr = sr_table[sr_idx];
        let audio_bytes = file_len.saturating_sub(start as u64);
        let duration_secs = if kbps > 0 {
            Some((audio_bytes as f64 * 8.0) / (kbps as f64 * 1000.0))
        } else {
            None
        };
        return Some(MediaMeta {
            container: "MP3".to_string(),
            audio_codec: Some("MPEG-1 Layer III".to_string()),
            bitrate_kbps: (kbps > 0).then_some(kbps),
            sample_rate_hz: Some(sr),
            channels: Some(if ch_mode == 3 { 1 } else { 2 }),
            duration_secs,
            ..Default::default()
        });
    }
    None
}

fn parse_ogg(file: &mut File, file_len: u64, head: &[u8]) -> Option<MediaMeta> {
    let mut meta = MediaMeta {
        container: "Ogg".to_string(),
        ..Default::default()
    };
    if let Some(p) = find_bytes(head, b"OpusHead")
        && p + 19 <= head.len()
    {
        meta.audio_codec = Some("Opus".to_string());
        meta.channels = Some(head[p + 9] as u16);
        meta.sample_rate_hz = Some(48_000);
    } else if let Some(p) = find_bytes(head, b"\x01vorbis")
        && p + 16 <= head.len()
    {
        meta.audio_codec = Some("Vorbis".to_string());
        meta.channels = Some(head[p + 11] as u16);
        meta.sample_rate_hz = read_le_u32(head, p + 12);
    } else if find_bytes(head, b"\x80theora").is_some() {
        meta.video_codec = Some("Theora".to_string());
    }

    // Read tail 64 KiB to find last OggS granule_position for duration
    let tail_len = file_len.min(64 * 1024) as usize;
    if file
        .seek(SeekFrom::Start(file_len - tail_len as u64))
        .is_ok()
    {
        let mut tail = vec![0u8; tail_len];
        if file.read_exact(&mut tail).is_ok()
            && let Some(idx) = tail.windows(4).rposition(|w| w == b"OggS")
            && idx + 14 <= tail.len()
            && let Some(sr) = meta.sample_rate_hz
            && sr > 0
        {
            let granule = u64::from_le_bytes(tail[idx + 6..idx + 14].try_into().unwrap());
            if granule > 0 && granule != u64::MAX {
                meta.duration_secs = Some(granule as f64 / sr as f64);
            }
        }
    }
    Some(meta)
}

// ── Image container fast headers (PNG / JPEG / WebP / GIF) ──────────────────────────────────────

fn parse_png(data: &[u8]) -> Option<MediaMeta> {
    if data.len() < 29 || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = read_be_u32(data, 16)?;
    let h = read_be_u32(data, 20)?;
    let bit_depth = data[24] as u16;
    let color_type = match data[25] {
        0 => "Grayscale",
        2 => "RGB",
        3 => "Indexed Palette",
        4 => "Grayscale + Alpha",
        6 => "RGBA",
        _ => "Unknown",
    };
    let animated = is_apng_animated(data);
    Some(MediaMeta {
        container: if animated { "APNG" } else { "PNG" }.to_string(),
        width: Some(w),
        height: Some(h),
        bits_per_sample: Some(bit_depth),
        color_info: Some(color_type.to_string()),
        animated: Some(animated),
        ..Default::default()
    })
}

fn parse_jpeg(data: &[u8]) -> Option<MediaMeta> {
    let mut pos = 2usize;
    while pos + 4 <= data.len() {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            break;
        }
        let marker = data[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        let seg_len = read_be_u16(data, pos)? as usize;
        if seg_len < 2 || pos + seg_len > data.len() {
            break;
        }
        // SOF0 / SOF1 / SOF2 / SOF3
        if matches!(marker, 0xC0..=0xC3) && seg_len >= 9 {
            let precision = data[pos + 2] as u16;
            let h = read_be_u16(data, pos + 3)? as u32;
            let w = read_be_u16(data, pos + 5)? as u32;
            let comps = data[pos + 7];
            let color = match comps {
                1 => "Grayscale",
                3 => "YCbCr (RGB)",
                4 => "CMYK / YCCK",
                _ => "JPEG",
            };
            return Some(MediaMeta {
                container: "JPEG".to_string(),
                width: Some(w),
                height: Some(h),
                bits_per_sample: Some(precision),
                color_info: Some(color.to_string()),
                ..Default::default()
            });
        }
        pos += seg_len;
    }
    None
}

fn parse_webp(data: &[u8]) -> Option<MediaMeta> {
    let mut meta = MediaMeta {
        container: "WebP".to_string(),
        ..Default::default()
    };
    let mut pos = 12usize;
    while pos + 8 <= data.len() {
        let chunk = &data[pos..pos + 4];
        let size = read_le_u32(data, pos + 4)? as usize;
        let body = pos + 8;
        match chunk {
            b"VP8X" if body + 10 <= data.len() => {
                let flags = data[body];
                meta.animated = Some((flags & 0x02) != 0);
                let w = 1
                    + (data[body + 4] as u32
                        | ((data[body + 5] as u32) << 8)
                        | ((data[body + 6] as u32) << 16));
                let h = 1
                    + (data[body + 7] as u32
                        | ((data[body + 8] as u32) << 8)
                        | ((data[body + 9] as u32) << 16));
                meta.width = Some(w);
                meta.height = Some(h);
                meta.color_info = Some(
                    if (flags & 0x10) != 0 {
                        "RGBA (Extended)"
                    } else {
                        "RGB (Extended)"
                    }
                    .into(),
                );
            }
            b"VP8 " if body + 10 <= data.len() && meta.width.is_none() => {
                let w = (read_le_u16(data, body + 6).unwrap_or(0) & 0x3FFF) as u32;
                let h = (read_le_u16(data, body + 8).unwrap_or(0) & 0x3FFF) as u32;
                if w > 0 && h > 0 {
                    meta.width = Some(w);
                    meta.height = Some(h);
                }
            }
            b"VP8L" if body + 5 <= data.len() && meta.width.is_none() => {
                let bits = read_le_u32(data, body + 1).unwrap_or(0);
                meta.width = Some((bits & 0x3FFF) + 1);
                meta.height = Some(((bits >> 14) & 0x3FFF) + 1);
                meta.color_info = Some("Lossless RGBA".into());
            }
            b"ANIM" => {
                meta.animated = Some(true);
            }
            _ => {}
        }
        pos = body.saturating_add(size + (size & 1));
    }
    Some(meta)
}

fn parse_gif(data: &[u8]) -> Option<MediaMeta> {
    if data.len() < 13 {
        return None;
    }
    let w = read_le_u16(data, 6)? as u32;
    let h = read_le_u16(data, 8)? as u32;
    let animated = is_gif_animated(data);
    Some(MediaMeta {
        container: if animated { "GIF (Animated)" } else { "GIF" }.to_string(),
        width: Some(w),
        height: Some(h),
        color_info: Some("Indexed 8-bit".to_string()),
        animated: Some(animated),
        ..Default::default()
    })
}

/// Fast detector for multi-frame APNG (`acTL` chunk with `num_frames > 1`).
pub fn is_apng_animated(bytes: &[u8]) -> bool {
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return false;
    }
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        if kind == b"acTL" && pos + 12 <= bytes.len() && len >= 4 {
            let num_frames = u32::from_be_bytes([
                bytes[pos + 8],
                bytes[pos + 9],
                bytes[pos + 10],
                bytes[pos + 11],
            ]);
            return num_frames > 1;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        let next = pos.saturating_add(12).saturating_add(len);
        if next <= pos || next > bytes.len() {
            break;
        }
        pos = next;
    }
    false
}

/// Fast detector for multi-frame animated GIF (more than 1 Image Descriptor / Graphic Control block).
pub fn is_gif_animated(bytes: &[u8]) -> bool {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) || bytes.len() < 14 {
        return false;
    }
    let mut frames = 0usize;
    let mut i = 13usize;
    // Skip Global Color Table if present
    let packed = bytes[10];
    if (packed & 0x80) != 0 {
        let gct_size = 3usize * (1usize << ((packed & 0x07) + 1));
        i = i.saturating_add(gct_size);
    }
    let limit = bytes.len().min(512 * 1024);
    while i + 2 < limit {
        match bytes[i] {
            0x21 => {
                // Extension block
                if i + 2 >= limit {
                    break;
                }
                i += 2;
                while i < limit && bytes[i] != 0 {
                    let sub_len = bytes[i] as usize;
                    i = i.saturating_add(1 + sub_len);
                }
                i = i.saturating_add(1);
            }
            0x2C => {
                // Image descriptor
                frames += 1;
                if frames > 1 {
                    return true;
                }
                if i + 10 >= limit {
                    break;
                }
                let lct_flag = bytes[i + 9];
                i += 10;
                if (lct_flag & 0x80) != 0 {
                    let lct_size = 3usize * (1usize << ((lct_flag & 0x07) + 1));
                    i = i.saturating_add(lct_size);
                }
                i = i.saturating_add(1); // LZW min code size
                while i < limit && bytes[i] != 0 {
                    let sub_len = bytes[i] as usize;
                    i = i.saturating_add(1 + sub_len);
                }
                i = i.saturating_add(1);
            }
            0x3B => break,
            _ => i += 1,
        }
    }
    false
}

/// Fast detector for animated WebP (`VP8X` animation bit or `ANIM` chunk).
pub fn is_webp_animated(bytes: &[u8]) -> bool {
    if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    if &bytes[12..16] == b"VP8X" && (bytes[20] & 0x02) != 0 {
        return true;
    }
    find_bytes(&bytes[..bytes.len().min(4096)], b"ANIM").is_some()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wav_flac_png_and_duration_formatting() {
        assert_eq!(format_duration(65.0), "1:05");
        assert_eq!(format_duration(3661.0), "1:01:01");

        // Synthetic 44.1kHz stereo 16-bit 2-second WAV
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + 352800).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // Stereo
        wav.extend_from_slice(&44100u32.to_le_bytes());
        wav.extend_from_slice(&176400u32.to_le_bytes()); // byte_rate
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&352800u32.to_le_bytes());
        let meta = parse_wav(&wav).unwrap();
        assert_eq!(meta.sample_rate_hz, Some(44100));
        assert_eq!(meta.channels, Some(2));
        assert_eq!(meta.bits_per_sample, Some(16));
        assert!((meta.duration_secs.unwrap() - 2.0).abs() < 0.01);

        // Synthetic PNG IHDR 1920x1080 RGBA 8-bit
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0, 0, 0, 0]);
        let pmeta = parse_png(&png).unwrap();
        assert_eq!(pmeta.width, Some(1920));
        assert_eq!(pmeta.height, Some(1080));
        assert_eq!(pmeta.animated, Some(false));
    }
}
