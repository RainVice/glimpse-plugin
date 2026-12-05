use anyhow::{Result, bail};

#[derive(Debug, Default)]
pub struct ChmInfo {
    pub version: u32,
    pub language_id: u32,
    pub entries: Vec<(String, u64)>,
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le_u64(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

fn read_encint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    for _ in 0..10 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        val = (val << 7) | u64::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Some(val);
        }
    }
    None
}

/// Pure-Rust Microsoft HTML Help (CHM / ITSF + ITSP + PMGL) directory parser.
pub fn parse_chm(bytes: &[u8]) -> Result<ChmInfo> {
    if bytes.len() < 96 || &bytes[0..4] != b"ITSF" {
        bail!("invalid CHM file (missing ITSF signature)");
    }
    let version = le_u32(bytes, 4).unwrap_or(0);
    let language_id = le_u32(bytes, 20).unwrap_or(0);

    // Header Section Table entry 1 (at offset 72..88) points to ITSP directory section
    let dir_offset = le_u64(bytes, 72).unwrap_or(0) as usize;
    let dir_len = le_u64(bytes, 80).unwrap_or(0) as usize;

    let mut info = ChmInfo {
        version,
        language_id,
        entries: Vec::new(),
    };

    if dir_offset == 0 || dir_offset + 84 > bytes.len() {
        return Ok(info);
    }
    let dir = &bytes[dir_offset..dir_offset.saturating_add(dir_len).min(bytes.len())];
    if dir.len() < 84 || &dir[0..4] != b"ITSP" {
        return Ok(info);
    }

    let header_len = le_u32(dir, 8).unwrap_or(84) as usize;
    let chunk_size = le_u32(dir, 16).unwrap_or(4096) as usize;
    let num_chunks = le_u32(dir, 36).unwrap_or(0).min(1024) as usize;
    if chunk_size < 64 {
        return Ok(info);
    }

    for c_idx in 0..num_chunks {
        let c_off = header_len + c_idx * chunk_size;
        if c_off + 20 > dir.len() {
            break;
        }
        let chunk = &dir[c_off..(c_off + chunk_size).min(dir.len())];
        if &chunk[0..4] != b"PMGL" {
            continue;
        }
        let quickref_free = le_u32(chunk, 4).unwrap_or(0) as usize;
        let data_end = chunk.len().saturating_sub(quickref_free);
        let mut p = 20usize;

        while p < data_end && info.entries.len() < 2_000 {
            let Some(name_len) = read_encint(chunk, &mut p) else {
                break;
            };
            let nlen = name_len as usize;
            if nlen == 0 || p + nlen > data_end {
                break;
            }
            let name = String::from_utf8_lossy(&chunk[p..p + nlen]).into_owned();
            p += nlen;
            let _section = read_encint(chunk, &mut p);
            let _offset = read_encint(chunk, &mut p);
            let Some(length) = read_encint(chunk, &mut p) else {
                break;
            };

            // Filter internal `::DataSpace` / `#` control streams from user-facing file list
            if !name.starts_with("::") && !name.starts_with("/#") && !name.starts_with("/$") {
                info.entries.push((name, length));
            }
        }
    }

    Ok(info)
}
