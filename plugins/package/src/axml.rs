/// Pure-Rust Android Binary XML (AXML) parser for `AndroidManifest.xml`.
#[derive(Debug, Default)]
pub struct AndroidManifestInfo {
    pub package: Option<String>,
    pub version_name: Option<String>,
    pub version_code: Option<String>,
    pub min_sdk: Option<String>,
    pub target_sdk: Option<String>,
    pub app_label: Option<String>,
    pub permissions: Vec<String>,
}

const RES_XML_TYPE: u16 = 0x0003;
const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;
const TYPE_INT_BOOL: u8 = 0x12;

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub fn parse_android_manifest_axml(data: &[u8]) -> Option<AndroidManifestInfo> {
    if data.len() < 8 || le_u16(data, 0)? != RES_XML_TYPE {
        return None;
    }

    let mut info = AndroidManifestInfo::default();
    let mut strings: Vec<String> = Vec::new();
    let mut pos = le_u16(data, 2)? as usize;

    while pos + 8 <= data.len() {
        let chunk_type = le_u16(data, pos)?;
        let header_size = le_u16(data, pos + 2)? as usize;
        let chunk_size = le_u32(data, pos + 4)? as usize;
        if chunk_size < 8 || pos + chunk_size > data.len() {
            break;
        }
        let chunk = &data[pos..pos + chunk_size];

        match chunk_type {
            RES_STRING_POOL_TYPE => {
                strings = parse_string_pool(chunk);
            }
            RES_XML_START_ELEMENT_TYPE if header_size + 20 <= chunk.len() => {
                let body = &chunk[header_size..];
                let name_idx = le_u32(body, 4)? as usize;
                let attr_start = le_u16(body, 8)? as usize;
                let attr_size = le_u16(body, 10)? as usize;
                let attr_count = le_u16(body, 12)? as usize;
                let tag_name = strings.get(name_idx).map(String::as_str).unwrap_or("");

                if attr_size >= 20 {
                    for i in 0..attr_count.min(64) {
                        let off = attr_start + i * attr_size;
                        if off + 20 > body.len() {
                            break;
                        }
                        let a_name_idx = le_u32(body, off + 4)? as usize;
                        let a_raw_str = le_u32(body, off + 8)?;
                        let a_val_type = body[off + 15];
                        let a_val_data = le_u32(body, off + 16)?;

                        let attr_name = strings.get(a_name_idx).map(String::as_str).unwrap_or("");
                        let val_str = if a_raw_str != u32::MAX {
                            strings.get(a_raw_str as usize).cloned()
                        } else {
                            match a_val_type {
                                TYPE_STRING => strings.get(a_val_data as usize).cloned(),
                                TYPE_INT_DEC => Some((a_val_data as i32).to_string()),
                                TYPE_INT_HEX => Some(format!("0x{a_val_data:x}")),
                                TYPE_INT_BOOL => {
                                    Some(if a_val_data != 0 { "true" } else { "false" }.into())
                                }
                                _ => None,
                            }
                        };
                        let Some(val) = val_str else {
                            continue;
                        };

                        match (tag_name, attr_name) {
                            ("manifest", "package") => info.package = Some(val),
                            ("manifest", "versionName") => info.version_name = Some(val),
                            ("manifest", "versionCode") => info.version_code = Some(val),
                            ("uses-sdk", "minSdkVersion") => info.min_sdk = Some(val),
                            ("uses-sdk", "targetSdkVersion") => info.target_sdk = Some(val),
                            ("application", "label") => info.app_label = Some(val),
                            ("uses-permission" | "uses-permission-sdk-23", "name")
                                if !info.permissions.contains(&val) =>
                            {
                                info.permissions.push(val);
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }

        pos += chunk_size;
    }

    Some(info)
}

fn parse_string_pool(chunk: &[u8]) -> Vec<String> {
    if chunk.len() < 28 {
        return Vec::new();
    }
    let string_count = le_u32(chunk, 8).unwrap_or(0).min(20_000) as usize;
    let flags = le_u32(chunk, 16).unwrap_or(0);
    let strings_start = le_u32(chunk, 20).unwrap_or(0) as usize;
    let is_utf8 = (flags & (1 << 8)) != 0;

    let mut out = Vec::with_capacity(string_count);
    for i in 0..string_count {
        let Some(rel_off) = le_u32(chunk, 28 + i * 4) else {
            break;
        };
        let s_off = strings_start.saturating_add(rel_off as usize);
        if s_off >= chunk.len() {
            out.push(String::new());
            continue;
        }
        if is_utf8 {
            let mut p = s_off;
            // Skip char length (1 or 2 bytes)
            if chunk.get(p).is_some_and(|&b| (b & 0x80) != 0) {
                p += 2;
            } else {
                p += 1;
            }
            let byte_len = if let Some(&b0) = chunk.get(p) {
                if (b0 & 0x80) != 0 {
                    let b1 = *chunk.get(p + 1).unwrap_or(&0) as usize;
                    p += 2;
                    (((b0 & 0x7F) as usize) << 8) | b1
                } else {
                    p += 1;
                    b0 as usize
                }
            } else {
                0
            };
            let end = p.saturating_add(byte_len).min(chunk.len());
            out.push(String::from_utf8_lossy(&chunk[p..end]).into_owned());
        } else {
            let mut p = s_off;
            let char_len = if let Some(u) = le_u16(chunk, p) {
                if (u & 0x8000) != 0 {
                    let u2 = le_u16(chunk, p + 2).unwrap_or(0) as usize;
                    p += 4;
                    (((u & 0x7FFF) as usize) << 16) | u2
                } else {
                    p += 2;
                    u as usize
                }
            } else {
                0
            };
            let byte_len = char_len.saturating_mul(2);
            let end = p.saturating_add(byte_len).min(chunk.len());
            let units: Vec<u16> = chunk[p..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
                .collect();
            out.push(String::from_utf16_lossy(&units));
        }
    }
    out
}
