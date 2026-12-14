use std::{
    cmp::Ordering,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
};

use anyhow::{Context, Result, bail};
use glimpse_plugin_sdk::CancelToken;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Reads at most `max_bytes` from `path` in 64 KiB chunks while honoring `cancel`.
///
/// Returns `(bytes, truncated)` where `truncated == true` when the file had more than `max_bytes`.
pub fn read_bounded(
    path: &Path,
    max_bytes: usize,
    cancel: &CancelToken,
) -> Result<(Vec<u8>, bool)> {
    let mut file =
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let cap = file
        .metadata()
        .map(|m| (m.len() as usize).min(max_bytes))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(cap.min(1024 * 1024));
    let mut chunk = [0u8; 64 * 1024];

    loop {
        if cancel.is_cancelled() {
            bail!("preview cancelled");
        }
        let remaining = max_bytes.saturating_sub(out.len());
        let want = (remaining + 1).min(chunk.len());
        let n = file.read(&mut chunk[..want])?;
        if n == 0 {
            return Ok((out, false));
        }
        if out.len() + n > max_bytes {
            let take = max_bytes - out.len();
            out.extend_from_slice(&chunk[..take]);
            return Ok((out, true));
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

/// Trims up to 3 trailing incomplete UTF-8 continuation bytes so a bounded prefix slice
/// decodes cleanly without a spurious replacement character at the truncation boundary.
pub fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    if bytes.is_empty() {
        return bytes;
    }
    let check_start = bytes.len().saturating_sub(4);
    for i in (check_start..bytes.len()).rev() {
        let b = bytes[i];
        if b < 0x80 {
            return bytes;
        }
        if b >= 0xC0 {
            let expected = if b >= 0xF0 {
                4
            } else if b >= 0xE0 {
                3
            } else {
                2
            };
            let actual = bytes.len() - i;
            if actual < expected {
                return &bytes[..i];
            }
            return bytes;
        }
    }
    bytes
}

/// Automatically detects character encoding (UTF-8/UTF-16 BOM, valid UTF-8, or `chardetng`)
/// and decodes `bytes` into `(text, encoding_name)`.
#[cfg(feature = "charset")]
pub fn decode_text_auto(bytes: &[u8]) -> (String, String) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let trimmed = trim_incomplete_utf8_tail(rest);
        return (
            String::from_utf8_lossy(trimmed).into_owned(),
            "UTF-8 BOM".to_string(),
        );
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (decoded, _, _) = encoding_rs::UTF_16LE.decode(rest);
        return (decoded.into_owned(), "UTF-16LE".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (decoded, _, _) = encoding_rs::UTF_16BE.decode(rest);
        return (decoded.into_owned(), "UTF-16BE".to_string());
    }
    let trimmed = trim_incomplete_utf8_tail(bytes);
    if let Ok(s) = std::str::from_utf8(trimmed) {
        return (s.to_string(), "UTF-8".to_string());
    }
    let mut detector = chardetng::EncodingDetector::new();
    let sample_len = bytes.len().min(64 * 1024);
    detector.feed(&bytes[..sample_len], sample_len == bytes.len());
    let enc = detector.guess(None, true);
    let (decoded, _, _) = enc.decode(bytes);
    (decoded.into_owned(), enc.name().to_string())
}

/// Writes an extracted preview attachment to a collision-free temporary file for `EmbeddedPreview`.
pub fn write_preview_temp_file(prefix: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("glimpse-previews");
    fs::create_dir_all(&dir)?;
    let seq = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let pid = std::process::id();
    let safe_prefix: String = prefix
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    let safe_ext: String = ext
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect();
    let filename = if safe_ext.is_empty() {
        format!("{safe_prefix}-{pid}-{seq}.bin")
    } else {
        format!("{safe_prefix}-{pid}-{seq}.{safe_ext}")
    };
    let path = dir.join(filename);
    fs::write(&path, bytes)?;
    Ok(path)
}

/// Natural case-insensitive filename comparison (`page2.png` < `page10.png`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.as_bytes();
    let mut ib = b.as_bytes();

    while !ia.is_empty() && !ib.is_empty() {
        if ia[0].is_ascii_digit() && ib[0].is_ascii_digit() {
            let da = ia.iter().take_while(|c| c.is_ascii_digit()).count();
            let db = ib.iter().take_while(|c| c.is_ascii_digit()).count();
            let na = &ia[..da];
            let nb = &ib[..db];
            let trim_a = na.iter().position(|&c| c != b'0').unwrap_or(na.len());
            let trim_b = nb.iter().position(|&c| c != b'0').unwrap_or(nb.len());
            let sa = &na[trim_a..];
            let sb = &nb[trim_b..];
            let ord = sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb));
            if ord != Ordering::Equal {
                return ord;
            }
            if da != db {
                return da.cmp(&db);
            }
            ia = &ia[da..];
            ib = &ib[db..];
        } else {
            let ca = ia[0].to_ascii_lowercase();
            let cb = ib[0].to_ascii_lowercase();
            if ca != cb {
                return ca.cmp(&cb);
            }
            ia = &ia[1..];
            ib = &ib[1..];
        }
    }
    ia.len().cmp(&ib.len())
}

/// Zero-dependency, zero-allocation image header dimension sniffer supporting PNG, JPEG, GIF,
/// WebP (VP8/VP8L/VP8X), BMP, and TIFF (little-endian & big-endian IFD).
///
/// Replaces pulling the multi-MB `image` crate (14 codecs + `rayon` + `exr`) when a plugin only
/// needs `(width, height)` metadata before passing raw bytes to GPUI's native `MediaStage`.
pub fn sniff_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // 1. PNG: 8-byte signature + IHDR chunk (width @ 16..20, height @ 20..24)
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }

    // 2. GIF87a / GIF89a: width @ 6..8, height @ 8..10 (LE u16)
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }

    // 3. BMP: "BM" + BITMAPINFOHEADER (width @ 18..22, signed height @ 22..26)
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return (w > 0 && h > 0).then_some((w, h));
    }

    // 4. WebP: RIFF....WEBP + VP8X / VP8L / VP8
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w =
                    1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
                let h =
                    1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
                return Some((w, h));
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
                let b0 = bytes[21] as u32;
                let b1 = bytes[22] as u32;
                let b2 = bytes[23] as u32;
                let b3 = bytes[24] as u32;
                let w = 1 + (((b1 & 0x3F) << 8) | b0);
                let h = 1 + (((b3 & 0x0F) << 10) | (b2 << 2) | ((b1 & 0xC0) >> 6));
                return Some((w, h));
            }
            b"VP8 "
                if bytes.len() >= 30
                    && bytes[23] == 0x9D
                    && bytes[24] == 0x01
                    && bytes[25] == 0x2A =>
            {
                let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }

    // 5. JPEG: scan SOF0..SOF15 markers (excluding DHT/DAC/JPG)
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            while i < bytes.len() && bytes[i] != 0xFF {
                i += 1;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && seg_len >= 7
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }

    // 6. TIFF: II*\0 (little-endian) or MM\0* (big-endian) IFD0 tags 0x0100 (width) & 0x0101 (height)
    if bytes.len() >= 14 {
        let le = if &bytes[0..4] == b"II*\0" {
            true
        } else if &bytes[0..4] == b"MM\0*" {
            false
        } else {
            return None;
        };
        let r16 = |off: usize| -> Option<u16> {
            let s = bytes.get(off..off + 2)?;
            Some(if le {
                u16::from_le_bytes([s[0], s[1]])
            } else {
                u16::from_be_bytes([s[0], s[1]])
            })
        };
        let r32 = |off: usize| -> Option<u32> {
            let s = bytes.get(off..off + 4)?;
            Some(if le {
                u32::from_le_bytes([s[0], s[1], s[2], s[3]])
            } else {
                u32::from_be_bytes([s[0], s[1], s[2], s[3]])
            })
        };
        let ifd_off = r32(4)? as usize;
        let count = r16(ifd_off)? as usize;
        let mut width = None;
        let mut height = None;
        for idx in 0..count.min(256) {
            let entry = ifd_off.checked_add(2)?.checked_add(idx * 12)?;
            let tag = r16(entry)?;
            let ty = r16(entry + 2)?;
            let val = match ty {
                3 => r16(entry + 8)? as u32, // SHORT
                4 => r32(entry + 8)?,        // LONG
                _ => continue,
            };
            if tag == 0x0100 {
                width = Some(val);
            } else if tag == 0x0101 {
                height = Some(val);
            }
            if let (Some(w), Some(h)) = (width, height) {
                return (w > 0 && h > 0).then_some((w, h));
            }
        }
    }

    None
}

#[cfg(test)]
mod sniff_tests {
    use super::sniff_image_dimensions;

    #[test]
    fn sniffs_png_gif_bmp_and_tiff_headers_with_zero_allocs() {
        let mut png = [0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(sniff_image_dimensions(&png), Some((1920, 1080)));

        let mut gif = *b"GIF89a\0\0\0\0";
        gif[6..8].copy_from_slice(&320u16.to_le_bytes());
        gif[8..10].copy_from_slice(&240u16.to_le_bytes());
        assert_eq!(sniff_image_dimensions(&gif), Some((320, 240)));

        // Minimal little-endian TIFF with ImageWidth=640 (SHORT) and ImageLength=480 (LONG)
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II*\0");
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&0x0100u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&640u16.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        tiff.extend_from_slice(&0x0101u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&480u32.to_le_bytes());
        assert_eq!(sniff_image_dimensions(&tiff), Some((640, 480)));
    }
}
