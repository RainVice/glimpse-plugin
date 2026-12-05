//! Pure-Rust read-only ISO 9660 (`.iso`) and Electron ASAR (`.asar`) archive readers & extractors.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::CancelToken;
use serde_json::Value;

use crate::decoder::ArchiveEntry;

const ISO_SECTOR_SIZE: u64 = 2048;
const MAX_ASAR_HEADER_BYTES: usize = 32 * 1024 * 1024;
const MAX_ISO_DIR_DEPTH: usize = 16;

// ── Electron ASAR (Chromium Pickle JSON header + raw byte payloads) ─────────────────────────────

struct AsarHeader {
    data_offset: u64,
    root: Value,
}

fn parse_asar_header(file: &mut File) -> Result<AsarHeader> {
    // Chromium Pickle layout:
    // [0..4]   size_pickle_payload_size (u32 LE, typically 4)
    // [4..8]   header_pickle_total_size (u32 LE)
    // [8..12]  header_pickle_payload_size (u32 LE)
    // [12..16] header_json_byte_len (u32 LE)
    // [16..]   UTF-8 JSON header
    // Data starts at: 8 + header_pickle_total_size
    let mut hdr = [0u8; 16];
    file.read_exact(&mut hdr)?;
    let header_pickle_size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    let json_len = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
    if json_len == 0 || json_len > MAX_ASAR_HEADER_BYTES || header_pickle_size < json_len {
        bail!("invalid ASAR header dimensions");
    }
    let mut json_buf = vec![0u8; json_len];
    file.read_exact(&mut json_buf)?;
    let root: Value = serde_json::from_slice(&json_buf)?;
    let data_offset = 8u64.saturating_add(header_pickle_size as u64);
    Ok(AsarHeader { data_offset, root })
}

pub fn read_asar(
    path: &Path,
    max_entries: usize,
    cancel: &CancelToken,
) -> Result<(Vec<ArchiveEntry>, usize, u64)> {
    let mut file = File::open(path)?;
    let hdr = parse_asar_header(&mut file)?;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_bytes = 0u64;

    fn walk(
        node: &Value,
        prefix: &str,
        max_entries: usize,
        entries: &mut Vec<ArchiveEntry>,
        total_entries: &mut usize,
        total_bytes: &mut u64,
        cancel: &CancelToken,
    ) -> Result<()> {
        if cancel.is_cancelled() {
            bail!("asar scan cancelled");
        }
        let Some(files) = node.get("files").and_then(Value::as_object) else {
            return Ok(());
        };
        for (name, child) in files {
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if child.get("files").is_some() {
                *total_entries += 1;
                if entries.len() < max_entries {
                    entries.push(ArchiveEntry {
                        path: full.clone(),
                        is_dir: true,
                        uncompressed_size: 0,
                        compressed_size: 0,
                    });
                }
                walk(
                    child,
                    &full,
                    max_entries,
                    entries,
                    total_entries,
                    total_bytes,
                    cancel,
                )?;
            } else {
                let sz = child.get("size").and_then(Value::as_u64).unwrap_or(0);
                *total_entries += 1;
                *total_bytes = total_bytes.saturating_add(sz);
                if entries.len() < max_entries {
                    entries.push(ArchiveEntry {
                        path: full,
                        is_dir: false,
                        uncompressed_size: sz,
                        compressed_size: sz,
                    });
                }
            }
        }
        Ok(())
    }

    walk(
        &hdr.root,
        "",
        max_entries,
        &mut entries,
        &mut total_entries,
        &mut total_bytes,
        cancel,
    )?;
    Ok((entries, total_entries, total_bytes))
}

pub fn extract_asar_entry(
    archive_path: &Path,
    entry_path: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<()> {
    let mut file = File::open(archive_path)?;
    let hdr = parse_asar_header(&mut file)?;
    let mut cur = &hdr.root;
    for seg in entry_path.split('/').filter(|s| !s.is_empty()) {
        cur = cur
            .get("files")
            .and_then(|f| f.get(seg))
            .ok_or_else(|| anyhow::anyhow!("ASAR entry `{entry_path}` not found"))?;
    }
    if cur.get("files").is_some() {
        bail!("cannot preview directory entry");
    }
    if cur
        .get("unpacked")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        bail!("ASAR entry `{entry_path}` is stored outside the archive (unpacked)");
    }
    let offset: u64 = cur
        .get("offset")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| v.as_u64())
        })
        .ok_or_else(|| anyhow::anyhow!("ASAR entry missing offset"))?;
    let size = cur.get("size").and_then(Value::as_u64).unwrap_or(0);
    if size > max_bytes {
        bail!("ASAR entry exceeds preview size limit");
    }
    file.seek(SeekFrom::Start(hdr.data_offset.saturating_add(offset)))?;
    let mut buf = vec![0u8; size as usize];
    file.read_exact(&mut buf)?;
    std::fs::write(dest, buf)?;
    Ok(())
}

// ── ISO 9660 (Primary / Joliet Volume Descriptor + Directory Record Tree) ───────────────────────

#[derive(Clone)]
struct IsoFileLoc {
    lba: u32,
    size: u32,
}

fn find_iso_root_dir(file: &mut File) -> Result<(u32, u32, bool)> {
    // Scan Volume Descriptors starting at sector 16. Prefer Joliet SVD (type 2, UCS-2) over PVD (type 1).
    let mut primary: Option<(u32, u32)> = None;
    let mut joliet: Option<(u32, u32)> = None;
    let mut sector = [0u8; 2048];

    for idx in 16u64..48 {
        if file.seek(SeekFrom::Start(idx * ISO_SECTOR_SIZE)).is_err()
            || file.read_exact(&mut sector).is_err()
        {
            break;
        }
        if &sector[1..6] != b"CD001" {
            break;
        }
        let vtype = sector[0];
        if vtype == 255 {
            break;
        }
        let root_lba = u32::from_le_bytes(sector[158..162].try_into().unwrap());
        let root_size = u32::from_le_bytes(sector[166..170].try_into().unwrap());
        if vtype == 1 && primary.is_none() {
            primary = Some((root_lba, root_size));
        } else if vtype == 2 {
            // Check Joliet escape sequences (%/@, %/C, %/E) at bytes 88..120
            let esc = &sector[88..120];
            if esc
                .windows(3)
                .any(|w| w == b"%/@" || w == b"%/C" || w == b"%/E")
            {
                joliet = Some((root_lba, root_size));
            }
        }
    }

    if let Some((lba, sz)) = joliet {
        Ok((lba, sz, true))
    } else if let Some((lba, sz)) = primary {
        Ok((lba, sz, false))
    } else {
        bail!("not a valid ISO 9660 image (missing CD001 Primary Volume Descriptor)")
    }
}

fn decode_iso_name(raw: &[u8], joliet: bool) -> String {
    let s = if joliet && raw.len() >= 2 {
        let u16s: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    // Strip `;1` version suffix and trailing dot for extensionless names
    let stripped = s.split(';').next().unwrap_or(&s);
    stripped.trim_end_matches('.').to_string()
}

#[allow(clippy::too_many_arguments)]
fn walk_iso_dir(
    file: &mut File,
    lba: u32,
    size: u32,
    joliet: bool,
    prefix: &str,
    depth: usize,
    max_entries: usize,
    entries: &mut Vec<ArchiveEntry>,
    total_entries: &mut usize,
    total_bytes: &mut u64,
    find_target: Option<&str>,
    found: &mut Option<IsoFileLoc>,
    cancel: &CancelToken,
) -> Result<()> {
    if depth > MAX_ISO_DIR_DEPTH || size == 0 || size > 16 * 1024 * 1024 {
        return Ok(());
    }
    if cancel.is_cancelled() {
        bail!("iso scan cancelled");
    }
    file.seek(SeekFrom::Start(u64::from(lba) * ISO_SECTOR_SIZE))?;
    let mut buf = vec![0u8; size as usize];
    file.read_exact(&mut buf)?;

    let mut pos = 0usize;
    while pos < buf.len() {
        let rec_len = buf[pos] as usize;
        if rec_len == 0 {
            // Advance to next 2048-byte sector boundary
            let next_sector = ((pos / 2048) + 1) * 2048;
            if next_sector <= pos || next_sector >= buf.len() {
                break;
            }
            pos = next_sector;
            continue;
        }
        if rec_len < 34 || pos + rec_len > buf.len() {
            break;
        }
        let rec = &buf[pos..pos + rec_len];
        let ext_lba = u32::from_le_bytes(rec[2..6].try_into().unwrap());
        let data_len = u32::from_le_bytes(rec[10..14].try_into().unwrap());
        let flags = rec[25];
        let name_len = rec[32] as usize;
        pos += rec_len;

        if 33 + name_len > rec.len() || name_len == 0 {
            continue;
        }
        let raw_name = &rec[33..33 + name_len];
        // Skip `.` (0x00) and `..` (0x01)
        if raw_name == [0x00] || raw_name == [0x01] {
            continue;
        }
        let name = decode_iso_name(raw_name, joliet);
        if name.is_empty() {
            continue;
        }
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let is_dir = (flags & 0x02) != 0;

        if let Some(target) = find_target {
            if !is_dir && full == target {
                *found = Some(IsoFileLoc {
                    lba: ext_lba,
                    size: data_len,
                });
                return Ok(());
            }
            if is_dir && target.starts_with(&format!("{full}/")) {
                walk_iso_dir(
                    file,
                    ext_lba,
                    data_len,
                    joliet,
                    &full,
                    depth + 1,
                    max_entries,
                    entries,
                    total_entries,
                    total_bytes,
                    find_target,
                    found,
                    cancel,
                )?;
                if found.is_some() {
                    return Ok(());
                }
            }
            continue;
        }

        *total_entries += 1;
        if !is_dir {
            *total_bytes = total_bytes.saturating_add(u64::from(data_len));
        }
        if entries.len() < max_entries {
            entries.push(ArchiveEntry {
                path: full.clone(),
                is_dir,
                uncompressed_size: if is_dir { 0 } else { u64::from(data_len) },
                compressed_size: if is_dir { 0 } else { u64::from(data_len) },
            });
        }
        if is_dir && *total_entries < max_entries * 4 {
            walk_iso_dir(
                file,
                ext_lba,
                data_len,
                joliet,
                &full,
                depth + 1,
                max_entries,
                entries,
                total_entries,
                total_bytes,
                None,
                found,
                cancel,
            )?;
        }
    }
    Ok(())
}

pub fn read_iso(
    path: &Path,
    max_entries: usize,
    cancel: &CancelToken,
) -> Result<(Vec<ArchiveEntry>, usize, u64)> {
    let mut file = File::open(path)?;
    let (root_lba, root_size, joliet) = find_iso_root_dir(&mut file)?;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_bytes = 0u64;
    let mut found = None;
    walk_iso_dir(
        &mut file,
        root_lba,
        root_size,
        joliet,
        "",
        0,
        max_entries,
        &mut entries,
        &mut total_entries,
        &mut total_bytes,
        None,
        &mut found,
        cancel,
    )?;
    Ok((entries, total_entries, total_bytes))
}

pub fn extract_iso_entry(
    archive_path: &Path,
    entry_path: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<()> {
    let mut file = File::open(archive_path)?;
    let (root_lba, root_size, joliet) = find_iso_root_dir(&mut file)?;
    let mut entries = Vec::new();
    let mut total = 0;
    let mut bytes = 0;
    let mut found = None;
    walk_iso_dir(
        &mut file,
        root_lba,
        root_size,
        joliet,
        "",
        0,
        1,
        &mut entries,
        &mut total,
        &mut bytes,
        Some(entry_path),
        &mut found,
        &CancelToken::new(),
    )?;
    let loc = found.ok_or_else(|| anyhow::anyhow!("ISO entry `{entry_path}` not found"))?;
    if u64::from(loc.size) > max_bytes {
        bail!("ISO entry exceeds preview size limit");
    }
    file.seek(SeekFrom::Start(u64::from(loc.lba) * ISO_SECTOR_SIZE))?;
    let mut buf = vec![0u8; loc.size as usize];
    file.read_exact(&mut buf)?;
    std::fs::write(dest, buf)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_extracts_electron_asar_archive() {
        let dir = std::env::temp_dir().join(format!("glimpse-asar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.asar");

        let payload = b"console.log('glimpse');";
        let header_json = format!(
            r#"{{"files":{{"src":{{"files":{{"index.js":{{"size":{},"offset":"0"}}}}}}}}}}"#,
            payload.len()
        );
        let jbytes = header_json.as_bytes();
        let pad = (4 - (jbytes.len() % 4)) % 4;
        let string_pickle_payload = 4 + jbytes.len() + pad;
        let header_pickle_total = 4 + string_pickle_payload;

        let mut buf = Vec::new();
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&(header_pickle_total as u32).to_le_bytes());
        buf.extend_from_slice(&(string_pickle_payload as u32).to_le_bytes());
        buf.extend_from_slice(&(jbytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(jbytes);
        buf.resize(buf.len() + pad, 0);
        buf.extend_from_slice(payload);
        std::fs::write(&path, buf).unwrap();

        let (entries, total, bytes) = read_asar(&path, 100, &CancelToken::new()).unwrap();
        assert_eq!(total, 2);
        assert_eq!(bytes, payload.len() as u64);
        assert!(
            entries
                .iter()
                .any(|e| e.path == "src/index.js" && !e.is_dir)
        );

        let out = dir.join("out.js");
        extract_asar_entry(&path, "src/index.js", &out, 1024).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), payload);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_and_extracts_iso9660_image() {
        let dir = std::env::temp_dir().join(format!("glimpse-iso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("disc.iso");

        // 20 sectors = 40 KiB synthetic ISO 9660 image:
        // Sector 16: PVD, Sector 17: Terminator, Sector 18: Root Dir, Sector 19: HELLO.TXT
        let mut img = vec![0u8; 20 * 2048];
        let pvd = &mut img[16 * 2048..17 * 2048];
        pvd[0] = 1; // Primary Volume Descriptor
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[6] = 1;
        // Root dir record at offset 156: LBA=18 at +2..+6 (158..162), size=2048 at +10..+14 (166..170)
        pvd[156] = 34;
        pvd[158..162].copy_from_slice(&18u32.to_le_bytes());
        pvd[166..170].copy_from_slice(&2048u32.to_le_bytes());
        pvd[181] = 0x02;

        let term = &mut img[17 * 2048..18 * 2048];
        term[0] = 255;
        term[1..6].copy_from_slice(b"CD001");

        // Root directory record for HELLO.TXT;1 at sector 19 (11 bytes)
        let content = b"Hello ISO!!";
        let name = b"HELLO.TXT;1";
        let rec_len = (33 + name.len() + 1) & !1;
        let root = &mut img[18 * 2048..19 * 2048];
        root[0] = rec_len as u8;
        root[2..6].copy_from_slice(&19u32.to_le_bytes());
        root[10..14].copy_from_slice(&(content.len() as u32).to_le_bytes());
        root[25] = 0x00; // regular file
        root[32] = name.len() as u8;
        root[33..33 + name.len()].copy_from_slice(name);

        img[19 * 2048..19 * 2048 + content.len()].copy_from_slice(content);
        std::fs::write(&path, img).unwrap();

        let (entries, total, bytes) = read_iso(&path, 100, &CancelToken::new()).unwrap();
        assert_eq!(total, 1);
        assert_eq!(bytes, content.len() as u64);
        assert_eq!(entries[0].path, "HELLO.TXT");

        let out = dir.join("hello.txt");
        extract_iso_entry(&path, "HELLO.TXT", &out, 1024).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), content);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
