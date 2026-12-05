use anyhow::{Result, bail};
use goblin::{Object, mach::Mach};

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

pub fn parse_executable(bytes: &[u8]) -> Result<ExecInfo> {
    if bytes.starts_with(b"\0asm") {
        return parse_wasm(bytes);
    }
    let obj = Object::parse(bytes).map_err(|e| anyhow::anyhow!("binary parse failed: {e}"))?;
    match obj {
        Object::PE(pe) => Ok(from_pe(pe)),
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

fn from_pe(pe: goblin::pe::PE<'_>) -> ExecInfo {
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
