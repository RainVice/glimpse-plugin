use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
};

use anyhow::{Context, Result, bail};
use zip::{ZipArchive, result::ZipError};

/// Reads a single named ZIP entry with strict decompression byte cap (prevents Zip-Bombs).
pub fn read_zip_entry_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let entry = archive
        .by_name(name)
        .with_context(|| format!("missing ZIP entry `{name}`"))?;
    read_bounded_zip_file(entry, max_bytes)
}

/// Reads a single ZIP entry by index with strict decompression byte cap (prevents Zip-Bombs).
pub fn read_zip_index_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    max_bytes: usize,
) -> Result<(String, Vec<u8>)> {
    let entry = archive
        .by_index(index)
        .with_context(|| format!("invalid ZIP entry index {index}"))?;
    let name = zip_entry_name(&entry);
    let bytes = read_bounded_zip_file(entry, max_bytes)?;
    Ok((name, bytes))
}

/// Safely decodes a `zip` v9.9 entry name (falling back to lossy UTF-8 of raw bytes).
pub fn zip_entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> String {
    entry
        .name()
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(entry.name_raw()).into_owned())
}

fn read_bounded_zip_file<R: Read>(mut reader: R, max_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut limited = (&mut reader).take(max_bytes as u64 + 1);
    limited.read_to_end(&mut out)?;
    if out.len() > max_bytes {
        bail!("ZIP entry exceeds safety cap ({max_bytes} bytes)");
    }
    Ok(out)
}

/// Scans a ZIP container and extracts the first entry matching any candidate name or suffix
/// (case-insensitive) within `max_bytes`.
pub fn extract_first_matching_entry(
    path: &Path,
    candidates: &[&str],
    max_bytes: usize,
) -> Result<Option<(String, Vec<u8>)>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut archive = ZipArchive::new(file)?;
    let lower_candidates: Vec<String> = candidates.iter().map(|s| s.to_ascii_lowercase()).collect();

    for cand in &lower_candidates {
        for i in 0..archive.len() {
            let Ok(entry) = archive.by_index(i) else {
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            let name = zip_entry_name(&entry);
            let norm = name.replace('\\', "/").to_ascii_lowercase();
            let matched = norm == *cand
                || norm.ends_with(&format!("/{cand}"))
                || (cand.starts_with('*') && norm.ends_with(&cand[1..]));
            if matched {
                let bytes = read_bounded_zip_file(entry, max_bytes)?;
                return Ok(Some((name, bytes)));
            }
        }
    }
    Ok(None)
}

/// Returns `true` if a `zip::result::ZipError` indicates an encrypted/password-protected entry.
pub fn is_zip_password_error(err: &ZipError) -> bool {
    matches!(err, ZipError::UnsupportedArchive(_))
        && err.to_string().to_ascii_lowercase().contains("password")
}
