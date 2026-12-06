use anyhow::{Result, bail};
use glimpse_plugin_sdk::format_bytes;
use goblin::{Object, mach::Mach, options::ParseMode, pe::options::ParseOptions};

#[derive(Debug, Default)]
pub struct ExecSection {
    pub name: String,
    pub vaddr: String,
    pub vsize: u64,
    pub raw_size: u64,
    pub flags: String,
}

#[derive(Debug, Default)]
pub struct ExecInfo {
    pub format: String,
    pub arch: String,
    pub entry_point: String,
    pub security_flags: Vec<String>,
    pub details: Vec<(String, String)>,
    pub sections: Vec<ExecSection>,
    pub imports: Vec<(String, String)>, // (library, symbol)
    pub exports: Vec<String>,
}

pub fn parse_executable(bytes: &[u8], file_size: u64, truncated: bool) -> Result<ExecInfo> {
    if bytes.starts_with(b"\0asm") {
        return parse_wasm(bytes);
    }
    // Large Windows signed installers (>64 MiB) place their Authenticode certificate table at EOF
    // past the bounded read prefix; permissive PE parsing skips out-of-range certificates cleanly
    // while still reporting headers, sections, imports, signature presence, and overlay payload.
    if bytes.starts_with(b"MZ") {
        let mut opts = ParseOptions::default().with_parse_mode(ParseMode::Permissive);
        opts.parse_attribute_certificates = !truncated;
        let pe = goblin::pe::PE::parse_with_opts(bytes, &opts)
            .map_err(|e| anyhow::anyhow!("binary parse failed: {e}"))?;
        return Ok(from_pe(pe, file_size));
    }
    let obj = Object::parse(bytes).map_err(|e| anyhow::anyhow!("binary parse failed: {e}"))?;
    match obj {
        Object::PE(pe) => Ok(from_pe(pe, file_size)),
        Object::Elf(elf) => Ok(from_elf(elf)),
        Object::Mach(Mach::Binary(macho)) => Ok(from_macho(macho)),
        Object::Mach(Mach::Fat(fat)) => {
            let mut info = ExecInfo {
                format: "Mach-O Universal (Fat)".to_string(),
                arch: format!("{} slices", fat.narches),
                entry_point: "—".to_string(),
                ..Default::default()
            };
            if let Ok(arches) = fat.arches() {
                let names: Vec<String> = arches
                    .iter()
                    .map(|a| format!("cpu=0x{:x} ({} B)", a.cputype, a.size))
                    .collect();
                info.details.push(("Slices".to_string(), names.join(", ")));
            }
            if let Ok(goblin::mach::SingleArch::MachO(first)) = fat.get(0) {
                let sub = from_macho(first);
                info.sections = sub.sections;
                info.imports = sub.imports;
                info.exports = sub.exports;
            }
            Ok(info)
        }
        _ => bail!("unsupported object format"),
    }
}

fn from_pe(pe: goblin::pe::PE<'_>, file_size: u64) -> ExecInfo {
    let arch = match pe.header.coff_header.machine {
        0x8664 => "x86_64 (AMD64)",
        0x014c => "x86 (i386)",
        0xaa64 => "ARM64 (AArch64)",
        0x01c4 => "ARMv7 Thumb-2",
        other => {
            return ExecInfo {
                format: if pe.is_lib {
                    "PE DLL".into()
                } else {
                    "PE Executable".into()
                },
                arch: format!("Machine 0x{other:04x}"),
                entry_point: format!("0x{:x}", pe.entry),
                ..Default::default()
            };
        }
    };

    let mut security_flags = Vec::new();
    let mut details = Vec::new();
    let mut cert_dir_size = 0u64;
    if let Some(opt) = pe.header.optional_header {
        let dc = opt.windows_fields.dll_characteristics;
        if (dc & 0x0020) != 0 {
            security_flags.push("HighEntropyVA".to_string());
        }
        if (dc & 0x0040) != 0 {
            security_flags.push("ASLR".to_string());
        }
        if (dc & 0x0100) != 0 {
            security_flags.push("DEP / NX".to_string());
        }
        if (dc & 0x4000) != 0 {
            security_flags.push("CFG".to_string());
        }
        if (dc & 0x0080) != 0 {
            security_flags.push("ForceIntegrity".to_string());
        }
        if let Some(cert_dir) = opt.data_directories.get_certificate_table()
            && cert_dir.size > 0
        {
            security_flags.push("Authenticode Signed".to_string());
            cert_dir_size = u64::from(cert_dir.size);
        }
        let subsys = match opt.windows_fields.subsystem {
            1 => "Native Driver",
            2 => "Windows GUI",
            3 => "Windows Console",
            10 => "EFI Application",
            n => return_subsys(n),
        };
        details.push(("Subsystem".to_string(), subsys.to_string()));
        details.push((
            "Image Base".to_string(),
            format!("0x{:016x}", opt.windows_fields.image_base),
        ));
    }

    let sections_end = pe
        .sections
        .iter()
        .map(|s| u64::from(s.pointer_to_raw_data).saturating_add(u64::from(s.size_of_raw_data)))
        .max()
        .unwrap_or(0);
    if sections_end > 0 && file_size > sections_end.saturating_add(cert_dir_size) {
        let overlay = file_size
            .saturating_sub(sections_end)
            .saturating_sub(cert_dir_size);
        if overlay >= 4096 {
            details.push(("Overlay Payload".to_string(), format_bytes(overlay)));
        }
    }

    let sections = pe
        .sections
        .iter()
        .map(|s| {
            let mut fl = String::new();
            if (s.characteristics & 0x4000_0000) != 0 {
                fl.push('R');
            }
            if (s.characteristics & 0x8000_0000) != 0 {
                fl.push('W');
            }
            if (s.characteristics & 0x2000_0000) != 0 {
                fl.push('X');
            }
            ExecSection {
                name: s.name().unwrap_or("?").to_string(),
                vaddr: format!("0x{:08x}", s.virtual_address),
                vsize: u64::from(s.virtual_size),
                raw_size: u64::from(s.size_of_raw_data),
                flags: if fl.is_empty() { "—".into() } else { fl },
            }
        })
        .collect();

    let imports: Vec<(String, String)> = pe
        .imports
        .iter()
        .take(2_000)
        .map(|imp| (imp.dll.to_string(), imp.name.to_string()))
        .collect();
    let exports: Vec<String> = pe
        .exports
        .iter()
        .take(2_000)
        .filter_map(|e| e.name.map(ToString::to_string))
        .collect();

    ExecInfo {
        format: if pe.is_lib {
            "PE Dynamic Library (DLL)".to_string()
        } else {
            "PE Executable (Windows)".to_string()
        },
        arch: format!("{arch} ({}-bit)", if pe.is_64 { 64 } else { 32 }),
        entry_point: format!("0x{:x}", pe.entry),
        security_flags,
        details,
        sections,
        imports,
        exports,
    }
}

const fn return_subsys(n: u16) -> &'static str {
    match n {
        5 => "OS/2 Console",
        7 => "POSIX Console",
        9 => "Windows CE",
        11 => "EFI Boot Driver",
        12 => "EFI Runtime Driver",
        _ => "Other",
    }
}

fn from_elf(elf: goblin::elf::Elf<'_>) -> ExecInfo {
    let arch = goblin::elf::header::machine_to_str(elf.header.e_machine).to_string();
    let kind = match elf.header.e_type {
        1 => "ELF Relocatable Object (.o)",
        2 => "ELF Executable",
        3 => "ELF Shared Object / PIE",
        4 => "ELF Core Dump",
        _ => "ELF Binary",
    };

    let mut security_flags = Vec::new();
    if elf.header.e_type == 3 {
        security_flags.push("PIE / Shared".to_string());
    }
    if elf
        .program_headers
        .iter()
        .any(|p| p.p_type == goblin::elf::program_header::PT_GNU_STACK && (p.p_flags & 1) == 0)
    {
        security_flags.push("NX Stack".to_string());
    }
    if elf
        .program_headers
        .iter()
        .any(|p| p.p_type == goblin::elf::program_header::PT_GNU_RELRO)
    {
        security_flags.push("RELRO".to_string());
    }

    let mut details = Vec::new();
    if let Some(interp) = elf.interpreter {
        details.push(("Interpreter".to_string(), interp.to_string()));
    }
    if !elf.libraries.is_empty() {
        details.push((
            "Needed Libraries".to_string(),
            elf.libraries.len().to_string(),
        ));
    }

    let sections = elf
        .section_headers
        .iter()
        .filter(|sh| sh.sh_type != 0)
        .map(|sh| {
            let name = elf.shdr_strtab.get_at(sh.sh_name).unwrap_or("").to_string();
            let mut fl = String::new();
            if (sh.sh_flags & 0x2) != 0 {
                fl.push('A');
            }
            if (sh.sh_flags & 0x1) != 0 {
                fl.push('W');
            }
            if (sh.sh_flags & 0x4) != 0 {
                fl.push('X');
            }
            ExecSection {
                name,
                vaddr: format!("0x{:08x}", sh.sh_addr),
                vsize: sh.sh_size,
                raw_size: sh.sh_size,
                flags: if fl.is_empty() { "—".into() } else { fl },
            }
        })
        .collect();

    let mut imports: Vec<(String, String)> = elf
        .libraries
        .iter()
        .map(|lib| ((*lib).to_string(), "<NEEDED>".to_string()))
        .collect();
    for sym in elf.dynsyms.iter().take(1500) {
        if sym.is_import()
            && let Some(name) = elf.dynstrtab.get_at(sym.st_name)
            && !name.is_empty()
        {
            imports.push(("dynsym".to_string(), name.to_string()));
        }
    }

    let exports: Vec<String> = elf
        .dynsyms
        .iter()
        .filter(|s| {
            !s.is_import() && s.st_bind() == goblin::elf::sym::STB_GLOBAL && s.st_value != 0
        })
        .filter_map(|s| elf.dynstrtab.get_at(s.st_name))
        .filter(|n| !n.is_empty())
        .take(2_000)
        .map(ToString::to_string)
        .collect();

    ExecInfo {
        format: kind.to_string(),
        arch: format!("{arch} ({}-bit)", if elf.is_64 { 64 } else { 32 }),
        entry_point: format!("0x{:x}", elf.entry),
        security_flags,
        details,
        sections,
        imports,
        exports,
    }
}

fn from_macho(macho: goblin::mach::MachO<'_>) -> ExecInfo {
    let arch = goblin::mach::cputype::get_arch_name_from_types(
        macho.header.cputype(),
        macho.header.cpusubtype(),
    )
    .unwrap_or("unknown")
    .to_string();

    let mut security_flags = Vec::new();
    if (macho.header.flags & goblin::mach::header::MH_PIE) != 0 {
        security_flags.push("PIE".to_string());
    }
    if (macho.header.flags & goblin::mach::header::MH_ALLOW_STACK_EXECUTION) == 0 {
        security_flags.push("NX Stack".to_string());
    }

    let mut sections = Vec::new();
    for seg in &macho.segments {
        if let Ok(secs) = seg.sections() {
            for (sec, _) in secs {
                sections.push(ExecSection {
                    name: format!(
                        "{}.{}",
                        sec.segname().unwrap_or(""),
                        sec.name().unwrap_or("")
                    ),
                    vaddr: format!("0x{:08x}", sec.addr),
                    vsize: sec.size,
                    raw_size: sec.size,
                    flags: format!("0x{:x}", sec.flags),
                });
            }
        }
    }

    let imports: Vec<(String, String)> = macho
        .libs
        .iter()
        .skip(1)
        .map(|l| ((*l).to_string(), "<dylib>".to_string()))
        .collect();

    let exports: Vec<String> = macho
        .exports()
        .unwrap_or_default()
        .into_iter()
        .take(2_000)
        .map(|e| e.name)
        .collect();

    ExecInfo {
        format: "Mach-O Binary (macOS/iOS)".to_string(),
        arch: format!("{arch} ({}-bit)", if macho.is_64 { 64 } else { 32 }),
        entry_point: format!("0x{:x}", macho.entry),
        security_flags,
        details: Vec::new(),
        sections,
        imports,
        exports,
    }
}

fn parse_wasm(bytes: &[u8]) -> Result<ExecInfo> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        bail!("invalid WebAssembly header");
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let mut pos = 8usize;
    let mut sections = Vec::new();
    let mut exports = Vec::new();

    while pos < bytes.len() {
        let sec_id = bytes[pos];
        pos += 1;
        let Some(sec_len) = read_leb128_u32(bytes, &mut pos) else {
            break;
        };
        let end = pos.saturating_add(sec_len as usize).min(bytes.len());
        let payload = &bytes[pos..end];

        let sec_name = match sec_id {
            0 => {
                let mut p = 0usize;
                if let Some(nlen) = read_leb128_u32(payload, &mut p)
                    && p + nlen as usize <= payload.len()
                {
                    format!(
                        "custom({})",
                        String::from_utf8_lossy(&payload[p..p + nlen as usize])
                    )
                } else {
                    "custom".to_string()
                }
            }
            1 => "Type".into(),
            2 => "Import".into(),
            3 => "Function".into(),
            4 => "Table".into(),
            5 => "Memory".into(),
            6 => "Global".into(),
            7 => {
                // Parse export names
                let mut p = 0usize;
                if let Some(cnt) = read_leb128_u32(payload, &mut p) {
                    for _ in 0..cnt.min(500) {
                        let Some(nlen) = read_leb128_u32(payload, &mut p) else {
                            break;
                        };
                        let nend = p + nlen as usize;
                        if nend > payload.len() {
                            break;
                        }
                        let name = String::from_utf8_lossy(&payload[p..nend]).into_owned();
                        p = nend;
                        let kind = payload.get(p).copied().unwrap_or(0);
                        p += 1;
                        let _ = read_leb128_u32(payload, &mut p);
                        let kind_lbl = match kind {
                            0 => "fn",
                            1 => "table",
                            2 => "mem",
                            3 => "global",
                            _ => "sym",
                        };
                        exports.push(format!("{kind_lbl} {name}"));
                    }
                }
                "Export".into()
            }
            8 => "Start".into(),
            9 => "Element".into(),
            10 => "Code".into(),
            11 => "Data".into(),
            12 => "DataCount".into(),
            other => format!("Section #{other}"),
        };

        sections.push(ExecSection {
            name: sec_name,
            vaddr: format!("0x{pos:08x}"),
            vsize: u64::from(sec_len),
            raw_size: u64::from(sec_len),
            flags: format!("id={sec_id}"),
        });
        pos = end;
    }

    Ok(ExecInfo {
        format: format!("WebAssembly Module (v{version})"),
        arch: "wasm32 / wasm64".to_string(),
        entry_point: "—".to_string(),
        security_flags: vec!["Sandboxed".to_string()],
        details: Vec::new(),
        sections,
        imports: Vec::new(),
        exports,
    })
}

fn read_leb128_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let mut out = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        out |= u32::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Some(out);
        }
        shift += 7;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Crafts a minimal valid PE32+ executable whose Security Directory (Authenticode signature)
    /// lives at EOF (~209 MiB), mirroring large Windows SFX installers truncated at 64 MiB.
    #[test]
    fn parses_truncated_large_signed_pe_with_eof_security_directory() {
        let mut buf = vec![0u8; 1024];
        // DOS header: "MZ" + e_lfanew = 0x80
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        // PE signature at 0x80
        let pe = 0x80usize;
        buf[pe..pe + 4].copy_from_slice(b"PE\0\0");

        // COFF header (20 bytes at 0x84): AMD64, 1 section, OptionalHeader size = 240 (0xF0)
        let coff = pe + 4;
        buf[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine = AMD64
        buf[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
        buf[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader
        buf[coff + 18..coff + 20].copy_from_slice(&0x0022u16.to_le_bytes()); // Characteristics = EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE

        // Optional header PE32+ (240 bytes at 0x98)
        let opt = coff + 20;
        buf[opt..opt + 2].copy_from_slice(&0x020bu16.to_le_bytes()); // Magic = PE32+
        buf[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // AddressOfEntryPoint
        buf[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes()); // ImageBase
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        buf[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
        buf[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes()); // SizeOfImage
        buf[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
        buf[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes()); // Subsystem = Windows GUI
        buf[opt + 70..opt + 72].copy_from_slice(&0x8160u16.to_le_bytes()); // ASLR + DEP + HighEntropyVA
        buf[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes

        // DataDirectory[4] = Certificate Table (offset opt + 112 + 4 * 8 = opt + 144)
        let cert_dd = opt + 112 + 4 * 8;
        let fake_eof_cert_offset: u32 = 209 * 1024 * 1024;
        let fake_cert_size: u32 = 12_288;
        buf[cert_dd..cert_dd + 4].copy_from_slice(&fake_eof_cert_offset.to_le_bytes());
        buf[cert_dd + 4..cert_dd + 8].copy_from_slice(&fake_cert_size.to_le_bytes());

        // Section header #0 (40 bytes at opt + 240)
        let sec = opt + 240;
        buf[sec..sec + 5].copy_from_slice(b".text");
        buf[sec + 8..sec + 12].copy_from_slice(&0x200u32.to_le_bytes()); // VirtualSize
        buf[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        buf[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfRawData
        buf[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes()); // PointerToRawData
        buf[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // R | X | CODE

        let total_size = u64::from(fake_eof_cert_offset) + u64::from(fake_cert_size);
        let info =
            parse_executable(&buf, total_size, true).expect("truncated signed PE must parse");
        assert!(info.format.contains("PE Executable"));
        assert!(info.arch.contains("x86_64"));
        assert!(
            info.security_flags
                .iter()
                .any(|f| f == "Authenticode Signed")
        );
        assert!(info.details.iter().any(|(k, _)| k == "Overlay Payload"));
        assert_eq!(info.sections.len(), 1);
        assert_eq!(info.sections[0].name, ".text");
    }
}
