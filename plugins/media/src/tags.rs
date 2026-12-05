//! Pure-Rust audio metadata tags (ID3v2 / FLAC Vorbis), embedded album art, and 64-bar WAV PCM
//! waveform extractor migrated cleanly from the legacy audio plugin.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use glimpse_plugin_sdk::ImageFormatKind;

const MAX_TAG_SCAN_BYTES: usize = 8 * 1024 * 1024;
pub const WAVEFORM_BARS: usize = 64;

#[derive(Default)]
pub struct AudioTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub cover_art: Option<(ImageFormatKind, Vec<u8>)>,
    pub waveform: Vec<u8>,
}

pub fn extract_audio_tags(path: &Path, ext: &str) -> AudioTags {
    let mut out = AudioTags::default();
    let Ok(mut file) = File::open(path) else {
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
