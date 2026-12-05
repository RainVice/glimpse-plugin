use anyhow::{Result, bail};

#[derive(Debug, Default)]
pub struct DumpModule {
    pub name: String,
    pub base_addr: String,
    pub size: u64,
    pub version: String,
}

#[derive(Debug, Default)]
pub struct MinidumpInfo {
    pub version: String,
    pub stream_count: u32,
    pub architecture: String,
    pub processors: u8,
    pub os_version: String,
    pub exception_code: Option<String>,
    pub exception_addr: Option<String>,
    pub thread_count: Option<u32>,
    pub modules: Vec<DumpModule>,
}

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn le_u64(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

pub fn parse_minidump(bytes: &[u8]) -> Result<MinidumpInfo> {
    if bytes.len() < 32 || &bytes[0..4] != b"MDMP" {
        bail!("invalid Windows Minidump header (missing MDMP signature)");
    }
    let ver = le_u16(bytes, 4).unwrap_or(0);
    let stream_count = le_u32(bytes, 8).unwrap_or(0);
    let dir_rva = le_u32(bytes, 12).unwrap_or(0) as usize;

    let mut info = MinidumpInfo {
        version: format!("0x{ver:04x}"),
        stream_count,
        architecture: "Unknown".to_string(),
        ..Default::default()
    };

    for i in 0..stream_count.min(128) as usize {
        let entry_off = dir_rva + i * 12;
        if entry_off + 12 > bytes.len() {
            break;
        }
        let stream_type = le_u32(bytes, entry_off).unwrap_or(0);
        let data_size = le_u32(bytes, entry_off + 4).unwrap_or(0) as usize;
        let rva = le_u32(bytes, entry_off + 8).unwrap_or(0) as usize;
        if rva + data_size > bytes.len() {
            continue;
        }
        let s = &bytes[rva..rva + data_size];

        match stream_type {
            3 => {
                // ThreadListStream
                info.thread_count = le_u32(s, 0);
            }
            4 => {
                // ModuleListStream
                let count = le_u32(s, 0).unwrap_or(0).min(1_000) as usize;
                for m in 0..count {
                    let off = 4 + m * 108;
                    if off + 108 > s.len() {
                        break;
                    }
                    let base = le_u64(s, off).unwrap_or(0);
                    let size = le_u32(s, off + 8).unwrap_or(0) as u64;
                    let name_rva = le_u32(s, off + 20).unwrap_or(0) as usize;
                    let ver_ms = le_u32(s, off + 32).unwrap_or(0);
                    let ver_ls = le_u32(s, off + 36).unwrap_or(0);
                    let version = format!(
                        "{}.{}.{}.{}",
                        ver_ms >> 16,
                        ver_ms & 0xFFFF,
                        ver_ls >> 16,
                        ver_ls & 0xFFFF
                    );
                    let name =
                        read_mdmp_string(bytes, name_rva).unwrap_or_else(|| format!("module_{m}"));
                    info.modules.push(DumpModule {
                        name,
                        base_addr: format!("0x{base:016x}"),
                        size,
                        version,
                    });
                }
            }
            6 => {
                // ExceptionStream
                if s.len() >= 32 {
                    let code = le_u32(s, 8).unwrap_or(0);
                    let addr = le_u64(s, 24).unwrap_or(0);
                    info.exception_code =
                        Some(format!("0x{code:08X} ({})", exception_code_name(code)));
                    info.exception_addr = Some(format!("0x{addr:016x}"));
                }
            }
            7 => {
                // SystemInfoStream
                if s.len() >= 24 {
                    let arch = le_u16(s, 0).unwrap_or(0);
                    info.architecture = match arch {
                        0 => "x86 (Intel)",
                        5 => "ARM",
                        9 => "x86_64 (AMD64)",
                        12 => "ARM64",
                        _ => "Other",
                    }
                    .to_string();
                    info.processors = s[6];
                    let major = le_u32(s, 8).unwrap_or(0);
                    let minor = le_u32(s, 12).unwrap_or(0);
                    let build = le_u32(s, 16).unwrap_or(0);
                    info.os_version = format!("Windows {major}.{minor} (Build {build})");
                }
            }
            _ => {}
        }
    }

    Ok(info)
}

fn read_mdmp_string(all: &[u8], rva: usize) -> Option<String> {
    let byte_len = le_u32(all, rva)? as usize;
    let slice = all.get(rva + 4..rva + 4 + byte_len.min(1024))?;
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

const fn exception_code_name(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "STATUS_ACCESS_VIOLATION",
        0xC000_00FD => "STATUS_STACK_OVERFLOW",
        0xC000_0094 => "STATUS_INTEGER_DIVIDE_BY_ZERO",
        0xC000_001D => "STATUS_ILLEGAL_INSTRUCTION",
        0x8000_0003 => "STATUS_BREAKPOINT",
        0xC000_0409 => "STATUS_STACK_BUFFER_OVERRUN",
        0xC000_0374 => "STATUS_HEAP_CORRUPTION",
        _ => "Exception",
    }
}
