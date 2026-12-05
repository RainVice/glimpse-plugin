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
