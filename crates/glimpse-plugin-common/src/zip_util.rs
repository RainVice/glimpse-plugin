use std::{
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};

use anyhow::{Context, Result, bail};
use zip::{ZipArchive, result::ZipError};

/// Standard buffered reader capacity for ZIP central-directory & local-header I/O.
/// Reduces thousands of tiny unbuffered `read()` syscalls on large archives/APKs/CBZs to ~10–30.
const ZIP_BUF_CAPACITY: usize = 64 * 1024;

/// Opens a ZIP archive wrapped in a 64 KiB [`BufReader`] to avoid unbuffered per-entry syscalls.
pub fn open_zip_buffered(path: &Path) -> Result<ZipArchive<BufReader<File>>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    ZipArchive::new(BufReader::with_capacity(ZIP_BUF_CAPACITY, file))
        .with_context(|| format!("invalid ZIP archive {}", path.display()))
}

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

/// Scans a ZIP container in a single central-directory pass (`by_index_raw`, zero local seeks or
/// decompression) and extracts ONLY the highest-priority entry matching `candidates` within
/// `max_bytes`.
pub fn extract_first_matching_entry(
    path: &Path,
    candidates: &[&str],
    max_bytes: usize,
) -> Result<Option<(String, Vec<u8>)>> {
    let mut archive = open_zip_buffered(path)?;
    extract_first_matching_from_archive(&mut archive, candidates, max_bytes)
}

/// Same single-pass extraction operating on an already-open [`ZipArchive`] so callers needing
/// multiple entries (e.g. dotLottie thumbnail + animation JSON) never open the ZIP twice.
pub fn extract_first_matching_from_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    candidates: &[&str],
    max_bytes: usize,
) -> Result<Option<(String, Vec<u8>)>> {
    let lower_candidates: Vec<String> = candidates.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut best: Option<(usize, usize)> = None; // (candidate_rank, archive_index)

    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(i) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let name = zip_entry_name(&entry);
        let norm = name.replace('\\', "/").to_ascii_lowercase();
        let max_rank = best.map_or(lower_candidates.len(), |(r, _)| r);
        for (rank, cand) in lower_candidates[..max_rank].iter().enumerate() {
            let matched = norm == *cand
                || norm.ends_with(&format!("/{cand}"))
                || (cand.starts_with('*') && norm.ends_with(&cand[1..]));
            if matched {
                best = Some((rank, i));
                break;
            }
        }
        if matches!(best, Some((0, _))) {
            break;
        }
    }

    if let Some((_, idx)) = best {
        let (name, bytes) = read_zip_index_bounded(archive, idx, max_bytes)?;
        return Ok(Some((name, bytes)));
    }
    Ok(None)
}

/// Returns `true` if a `zip::result::ZipError` indicates an encrypted/password-protected entry.
pub fn is_zip_password_error(err: &ZipError) -> bool {
    matches!(err, ZipError::UnsupportedArchive(_))
        && err.to_string().to_ascii_lowercase().contains("password")
}
