use std::{
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result, bail};
use glimpse_plugin_common::zip_util::{
    read_zip_entry_bounded, read_zip_index_bounded, zip_entry_name,
};
use glimpse_plugin_sdk::ImageFormatKind;
use quick_xml::{Reader, XmlVersion, events::Event};
use zip::ZipArchive;

use crate::axml::parse_android_manifest_axml;

const MAX_META_BYTES: usize = 8 * 1024 * 1024;
const MAX_FILES_LIST: usize = 2_000;

#[derive(Debug, Default)]
pub struct PackageInfo {
    pub platform_label: &'static str,
    pub app_name: Option<String>,
    pub package_id: Option<String>,
    pub version: Option<String>,
    pub min_os: Option<String>,
    pub architecture: Option<String>,
    pub description: Option<String>,
    pub permissions: Vec<String>,
    pub details: Vec<(String, String)>,
    pub icon: Option<(Vec<u8>, ImageFormatKind)>,
    pub files: Vec<(String, u64)>,
    pub total_entries: usize,
    pub is_zip_extractable: bool,
}

pub fn parse_package(path: &Path, ext: &str) -> Result<PackageInfo> {
    match ext {
        "apk" | "aab" => parse_apk_aab(path, ext == "aab"),
        "ipa" => parse_ipa(path),
        "msix" | "appx" => parse_msix(path),
        "msi" => parse_msi(path),
        "deb" => parse_deb(path),
        "rpm" => parse_rpm(path),
        "dmg" => parse_dmg(path),
        _ => bail!("unsupported package format `.{ext}`"),
    }
}

fn detect_img(bytes: &[u8]) -> Option<ImageFormatKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageFormatKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormatKind::Jpeg)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormatKind::Webp)
    } else {
        None
    }
}

fn list_zip_files<R: Read + std::io::Seek>(zip: &mut ZipArchive<R>, info: &mut PackageInfo) {
    info.is_zip_extractable = true;
    info.total_entries = zip.len();
    for i in 0..zip.len().min(MAX_FILES_LIST) {
        if let Ok(entry) = zip.by_index_raw(i)
            && !entry.is_dir()
        {
            info.files.push((zip_entry_name(&entry), entry.size()));
        }
    }
}

fn parse_apk_aab(path: &Path, is_aab: bool) -> Result<PackageInfo> {
    let file = File::open(path).context("failed to open Android package")?;
    let mut zip = ZipArchive::new(std::io::BufReader::with_capacity(64 * 1024, file))
        .context("invalid APK/AAB ZIP container")?;

    let mut info = PackageInfo {
        platform_label: if is_aab {
            "Android App Bundle (AAB)"
        } else {
            "Android Package (APK)"
        },
        ..Default::default()
    };

    if let Ok(manifest_bytes) =
        read_zip_entry_bounded(&mut zip, "AndroidManifest.xml", MAX_META_BYTES)
        && let Some(axml) = parse_android_manifest_axml(&manifest_bytes)
    {
        info.package_id = axml.package;
        info.app_name = axml.app_label;
        info.version = match (axml.version_name, axml.version_code) {
            (Some(vn), Some(vc)) => Some(format!("{vn} ({vc})")),
            (Some(vn), None) => Some(vn),
            (None, Some(vc)) => Some(vc),
            (None, None) => None,
        };
        if let Some(min) = axml.min_sdk {
            info.min_os = Some(format!("Android API {min}+"));
            info.details.push(("Min SDK".to_string(), min));
        }
        if let Some(target) = axml.target_sdk {
            info.details.push(("Target SDK".to_string(), target));
        }
        info.permissions = axml.permissions;
    }

    // Detect native ABIs + best launcher icon PNG
    let mut abis: Vec<String> = Vec::new();
    let mut best_icon: Option<(usize, u64)> = None;
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(i) else {
            continue;
        };
        let name = zip_entry_name(&entry);
        if let Some(rest) = name.strip_prefix("lib/")
            && let Some(abi) = rest.split('/').next()
            && !abi.is_empty()
            && !abis.iter().any(|a| a == abi)
        {
            abis.push(abi.to_string());
        }
        let lower = name.to_ascii_lowercase();
        if (lower.contains("ic_launcher") || lower.contains("app_icon"))
            && (lower.ends_with(".png") || lower.ends_with(".webp"))
            && entry.size() < 2 * 1024 * 1024
            && best_icon.is_none_or(|(_, sz)| entry.size() > sz)
        {
            best_icon = Some((i, entry.size()));
        }
    }
    if !abis.is_empty() {
        info.architecture = Some(abis.join(", "));
    }
    if let Some((idx, _)) = best_icon
        && let Ok((_, bytes)) = read_zip_index_bounded(&mut zip, idx, 2 * 1024 * 1024)
        && let Some(fmt) = detect_img(&bytes)
    {
        info.icon = Some((bytes, fmt));
    }

    list_zip_files(&mut zip, &mut info);
    Ok(info)
}

fn parse_ipa(path: &Path) -> Result<PackageInfo> {
    let file = File::open(path).context("failed to open IPA archive")?;
    let mut zip = ZipArchive::new(std::io::BufReader::with_capacity(64 * 1024, file))
        .context("invalid IPA ZIP container")?;

    let mut info = PackageInfo {
        platform_label: "iOS App Archive (IPA)",
        ..Default::default()
    };

    let mut plist_idx: Option<usize> = None;
    let mut icon_idx: Option<(usize, u64)> = None;
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(i) else {
            continue;
        };
        let name = zip_entry_name(&entry);
        let parts: Vec<&str> = name.split('/').collect();
        if parts.len() == 3
            && parts[0] == "Payload"
            && parts[1].ends_with(".app")
            && parts[2] == "Info.plist"
        {
            plist_idx = Some(i);
        }
        let lower = name.to_ascii_lowercase();
        if lower.contains("appicon")
            && lower.ends_with(".png")
            && entry.size() < 2 * 1024 * 1024
            && icon_idx.is_none_or(|(_, sz)| entry.size() > sz)
        {
            icon_idx = Some((i, entry.size()));
        }
    }

    if let Some(idx) = plist_idx
        && let Ok((_, bytes)) = read_zip_index_bounded(&mut zip, idx, MAX_META_BYTES)
        && let Ok(plist::Value::Dictionary(dict)) = plist::Value::from_reader(Cursor::new(&bytes))
    {
        let get_s = |k: &str| {
            dict.get(k)
                .and_then(|v| v.as_string())
                .map(ToString::to_string)
        };
        info.app_name = get_s("CFBundleDisplayName").or_else(|| get_s("CFBundleName"));
        info.package_id = get_s("CFBundleIdentifier");
        info.version = match (
            get_s("CFBundleShortVersionString"),
            get_s("CFBundleVersion"),
        ) {
            (Some(s), Some(b)) => Some(format!("{s} ({b})")),
            (Some(s), None) => Some(s),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(min) = get_s("MinimumOSVersion") {
            info.min_os = Some(format!("iOS {min}+"));
        }
        if let Some(sdk) = get_s("DTSDKName") {
            info.details.push(("SDK".to_string(), sdk));
        }
        for (k, _) in &dict {
            if k.starts_with("NS") && k.ends_with("UsageDescription") {
                info.permissions.push(k.clone());
            }
        }
    }

    if let Some((idx, _)) = icon_idx
        && let Ok((_, bytes)) = read_zip_index_bounded(&mut zip, idx, 2 * 1024 * 1024)
        && let Some(fmt) = detect_img(&bytes)
    {
        info.icon = Some((bytes, fmt));
    }

    list_zip_files(&mut zip, &mut info);
    Ok(info)
}

fn parse_msix(path: &Path) -> Result<PackageInfo> {
    let file = File::open(path).context("failed to open MSIX/APPX package")?;
    let mut zip = ZipArchive::new(std::io::BufReader::with_capacity(64 * 1024, file))
        .context("invalid MSIX/APPX ZIP container")?;

    let mut info = PackageInfo {
        platform_label: "Windows App Package (MSIX/APPX)",
        ..Default::default()
    };

    if let Ok(bytes) = read_zip_entry_bounded(&mut zip, "AppxManifest.xml", MAX_META_BYTES) {
        let xml = String::from_utf8_lossy(&bytes);
        let mut reader = Reader::from_str(&xml);
        let mut active_tag = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                    let tag = e.local_name().as_ref().to_string();
                    match tag.as_str() {
                        "Identity" => {
                            for a in e.attributes().flatten() {
                                let k = a.key.local_name();
                                let v = a
                                    .normalized_value(XmlVersion::default())
                                    .ok()
                                    .map(|c| c.into_owned())
                                    .unwrap_or_default();
                                match k.as_ref() {
                                    "Name" => info.package_id = Some(v),
                                    "Version" => info.version = Some(v),
                                    "ProcessorArchitecture" => info.architecture = Some(v),
                                    "Publisher" => info.details.push(("Publisher".to_string(), v)),
                                    _ => {}
                                }
                            }
                        }
                        "Capability" | "DeviceCapability" => {
                            for a in e.attributes().flatten() {
                                if a.key.local_name().as_ref() == "Name"
                                    && let Ok(v) = a.normalized_value(XmlVersion::default())
                                {
                                    info.permissions.push(v.into_owned());
                                }
                            }
                        }
                        "TargetDeviceFamily" => {
                            for a in e.attributes().flatten() {
                                if a.key.local_name().as_ref() == "MinVersion"
                                    && let Ok(v) = a.normalized_value(XmlVersion::default())
                                {
                                    info.min_os = Some(format!("Windows {v}+"));
                                }
                            }
                        }
                        _ => {}
                    }
                    active_tag = tag;
                }
                Ok(Event::Text(ref t)) => {
                    let s = t.as_ref().trim();
                    if s.is_empty() {
                        continue;
                    }
                    if active_tag == "DisplayName" && info.app_name.is_none() {
                        info.app_name = Some(s.to_string());
                    } else if active_tag == "PublisherDisplayName" {
                        info.details
                            .push(("Publisher Name".to_string(), s.to_string()));
                    } else if active_tag == "Description" && info.description.is_none() {
                        info.description = Some(s.to_string());
                    }
                }
                Ok(Event::End(_)) => active_tag.clear(),
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    list_zip_files(&mut zip, &mut info);
    Ok(info)
}

fn parse_msi(path: &Path) -> Result<PackageInfo> {
    let mut comp = cfb::open(path).context("invalid Windows Installer MSI compound file")?;
    let mut info = PackageInfo {
        platform_label: "Windows Installer (MSI)",
        ..Default::default()
    };

    let entries: Vec<(String, u64)> = comp
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| (e.path().to_string_lossy().into_owned(), e.len()))
        .collect();
    info.total_entries = entries.len();
    info.files = entries.into_iter().take(MAX_FILES_LIST).collect();

    // Parse OLE2 \x05SummaryInformation property stream for Title/Subject/Author/Comments
    if let Ok(mut stream) = comp.open_stream("/\x05SummaryInformation") {
        let mut buf = Vec::new();
        let _ = stream.by_ref().take(512 * 1024).read_to_end(&mut buf);
        parse_ole_summary_info(&buf, &mut info);
    }

    Ok(info)
}

fn parse_ole_summary_info(buf: &[u8], info: &mut PackageInfo) {
    if buf.len() < 48 {
        return;
    }
    let section_off = u32::from_le_bytes([buf[44], buf[45], buf[46], buf[47]]) as usize;
    if section_off + 8 > buf.len() {
        return;
    }
    let prop_count = u32::from_le_bytes([
        buf[section_off + 4],
        buf[section_off + 5],
        buf[section_off + 6],
        buf[section_off + 7],
    ])
    .min(64) as usize;

    for i in 0..prop_count {
        let off = section_off + 8 + i * 8;
        if off + 8 > buf.len() {
            break;
        }
        let pid = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
        let rel =
            u32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]) as usize;
        let v_off = section_off.saturating_add(rel);
        if v_off + 8 > buf.len() {
            continue;
        }
        let vt = u32::from_le_bytes([buf[v_off], buf[v_off + 1], buf[v_off + 2], buf[v_off + 3]]);
        if vt == 30 {
            // VT_LPSTR
            let len = u32::from_le_bytes([
                buf[v_off + 4],
                buf[v_off + 5],
                buf[v_off + 6],
                buf[v_off + 7],
            ])
            .min(4096) as usize;
            let end = (v_off + 8 + len).min(buf.len());
            let s = String::from_utf8_lossy(&buf[v_off + 8..end])
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if s.is_empty() {
                continue;
            }
            match pid {
                2 => info.details.push(("Title".to_string(), s)),
                3 => info.app_name = Some(s),
                4 => info.details.push(("Author".to_string(), s)),
                6 => info.description = Some(s),
                7 => info.architecture = Some(s),
                _ => {}
            }
        }
    }
}

fn parse_deb(path: &Path) -> Result<PackageInfo> {
    let file = File::open(path).context("failed to open DEB package")?;
    let mut archive = ar::Archive::new(std::io::BufReader::with_capacity(64 * 1024, file));
    let mut info = PackageInfo {
        platform_label: "Debian Package (DEB)",
        ..Default::default()
    };

    while let Some(entry_res) = archive.next_entry() {
        let mut entry = entry_res.context("corrupt DEB ar member")?;
        let name = String::from_utf8_lossy(entry.header().identifier())
            .trim_end_matches('/')
            .to_string();
        let size = entry.header().size();
        info.files.push((name.clone(), size));
        info.total_entries += 1;

        if name.starts_with("control.tar") && size <= MAX_META_BYTES as u64 {
            let mut raw = Vec::new();
            entry.read_to_end(&mut raw)?;
            if let Ok(tar_bytes) = decompress_tar_member(&name, &raw) {
                parse_deb_control_tar(&tar_bytes, &mut info);
            }
        }
    }

    Ok(info)
}

fn decompress_tar_member(name: &str, raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if name.ends_with(".gz") {
        let dec = flate2::read::GzDecoder::new(raw);
        dec.take(MAX_META_BYTES as u64).read_to_end(&mut out)?;
    } else if name.ends_with(".xz") {
        lzma_rs::xz_decompress(&mut Cursor::new(raw), &mut out)?;
    } else if name.ends_with(".zst") {
        let dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(raw))
            .map_err(|e| anyhow::anyhow!("zstd error: {e}"))?;
        dec.take(MAX_META_BYTES as u64).read_to_end(&mut out)?;
    } else if name.ends_with(".bz2") {
        let dec = bzip2_rs::DecoderReader::new(Cursor::new(raw));
        dec.take(MAX_META_BYTES as u64).read_to_end(&mut out)?;
    } else {
        out.extend_from_slice(raw);
    }
    Ok(out)
}

fn parse_deb_control_tar(tar_bytes: &[u8], info: &mut PackageInfo) {
    let mut tar = tar::Archive::new(Cursor::new(tar_bytes));
    let Ok(entries) = tar.entries() else {
        return;
    };
    for e_res in entries {
        let Ok(e) = e_res else {
            continue;
        };
        let Ok(p) = e.path() else {
            continue;
        };
        let p_str = p.to_string_lossy();
        if p_str == "control" || p_str == "./control" {
            let mut txt = String::new();
            if e.take(512 * 1024).read_to_string(&mut txt).is_ok() {
                for line in txt.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        let k = k.trim();
                        let v = v.trim();
                        match k {
                            "Package" => {
                                info.package_id = Some(v.to_string());
                                if info.app_name.is_none() {
                                    info.app_name = Some(v.to_string());
                                }
                            }
                            "Version" => info.version = Some(v.to_string()),
                            "Architecture" => info.architecture = Some(v.to_string()),
                            "Description" => info.description = Some(v.to_string()),
                            "Maintainer" | "Section" | "Depends" | "Homepage" => {
                                info.details.push((k.to_string(), v.to_string()));
                            }
                            _ => {}
                        }
                    }
                }
            }
            break;
        }
    }
}

fn parse_rpm(path: &Path) -> Result<PackageInfo> {
    let mut file = File::open(path).context("failed to open RPM package")?;
    let mut lead = [0u8; 96];
    file.read_exact(&mut lead)?;
    if lead[0..4] != [0xED, 0xAB, 0xEE, 0xDB] {
        bail!("invalid RPM magic header");
    }

    let mut info = PackageInfo {
        platform_label: "RPM Package",
        ..Default::default()
    };

    let lead_name = String::from_utf8_lossy(&lead[10..76])
        .trim_end_matches('\0')
        .to_string();
    if !lead_name.is_empty() {
        info.app_name = Some(lead_name);
    }

    // Skip signature header (aligned to 8 bytes), then read main RPM header
    if let Ok(sig_end) = skip_rpm_header(&mut file, true) {
        let _ = file.seek(SeekFrom::Start(sig_end));
        if let Ok(tags) = read_rpm_header_tags(&mut file) {
            for (tag, val) in tags {
                match tag {
                    1000 => {
                        info.package_id = Some(val.clone());
                        info.app_name = Some(val);
                    }
                    1001 => info.version = Some(val),
                    1002 => {
                        if let Some(v) = info.version.as_mut() {
                            v.push('-');
                            v.push_str(&val);
                        }
                    }
                    1004 => info.description = Some(val),
                    1014 => info.details.push(("License".to_string(), val)),
                    1022 => info.architecture = Some(val),
                    1011 => info.details.push(("Vendor".to_string(), val)),
                    1020 => info.details.push(("URL".to_string(), val)),
                    _ => {}
                }
            }
        }
    }

    Ok(info)
}

fn skip_rpm_header(file: &mut File, align8: bool) -> Result<u64> {
    let mut hdr = [0u8; 16];
    file.read_exact(&mut hdr)?;
    if hdr[0..3] != [0x8E, 0xAD, 0xE8] {
        bail!("missing RPM header magic");
    }
    let nindex = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as u64;
    let hsize = u32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as u64;
    let cur = file.stream_position()?;
    let mut end = cur + nindex * 16 + hsize;
    if align8 {
        let rem = end % 8;
        if rem != 0 {
            end += 8 - rem;
        }
    }
    Ok(end)
}

fn read_rpm_header_tags(file: &mut File) -> Result<Vec<(u32, String)>> {
    let mut hdr = [0u8; 16];
    file.read_exact(&mut hdr)?;
    if hdr[0..3] != [0x8E, 0xAD, 0xE8] {
        bail!("missing RPM main header magic");
    }
    let nindex = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]).min(4096) as usize;
    let hsize =
        u32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]).min(4 * 1024 * 1024) as usize;

    let mut idx_buf = vec![0u8; nindex * 16];
    file.read_exact(&mut idx_buf)?;
    let mut store = vec![0u8; hsize];
    file.read_exact(&mut store)?;

    let mut out = Vec::new();
    for entry in idx_buf.as_chunks::<16>().0 {
        let tag = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let ty = u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let off = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        // String (6) or I18NString (9)
        if matches!(ty, 6 | 9) && off < store.len() {
            let end = store[off..]
                .iter()
                .position(|&b| b == 0)
                .map(|p| off + p)
                .unwrap_or(store.len());
            let s = String::from_utf8_lossy(&store[off..end]).into_owned();
            if !s.is_empty() {
                out.push((tag, s));
            }
        }
    }
    Ok(out)
}

fn parse_dmg(path: &Path) -> Result<PackageInfo> {
    let mut file = File::open(path).context("failed to open DMG disk image")?;
    let file_len = file.metadata()?.len();
    if file_len < 512 {
        bail!("file too small to contain UDIF koly trailer");
    }
    file.seek(SeekFrom::End(-512))?;
    let mut koly = [0u8; 512];
    file.read_exact(&mut koly)?;
    if &koly[0..4] != b"koly" {
        bail!("missing Apple UDIF 'koly' trailer (may be raw HFS/APFS image)");
    }

    let version = u32::from_be_bytes([koly[4], koly[5], koly[6], koly[7]]);
    let data_fork_len = u64::from_be_bytes(koly[32..40].try_into().unwrap());
    let xml_offset = u64::from_be_bytes(koly[216..224].try_into().unwrap());
    let xml_length = u64::from_be_bytes(koly[224..232].try_into().unwrap());
    let sector_count = u64::from_be_bytes(koly[492..500].try_into().unwrap());

    let mut info = PackageInfo {
        platform_label: "macOS Disk Image (DMG)",
        version: Some(format!("UDIF v{version}")),
        ..Default::default()
    };
    info.details.push((
        "Data Fork".to_string(),
        glimpse_plugin_sdk::format_bytes(data_fork_len),
    ));
    info.details.push((
        "Uncompressed Sectors".to_string(),
        format!(
            "{sector_count} ({})",
            glimpse_plugin_sdk::format_bytes(sector_count.saturating_mul(512))
        ),
    ));

    if xml_length > 0 && xml_length <= 4 * 1024 * 1024 && xml_offset + xml_length <= file_len {
        file.seek(SeekFrom::Start(xml_offset))?;
        let mut xml_buf = vec![0u8; xml_length as usize];
        if file.read_exact(&mut xml_buf).is_ok()
            && let Ok(plist::Value::Dictionary(root)) =
                plist::Value::from_reader(Cursor::new(&xml_buf))
            && let Some(plist::Value::Dictionary(rf)) = root.get("resource-fork")
            && let Some(plist::Value::Array(blkx)) = rf.get("blkx")
        {
            for part in blkx {
                if let plist::Value::Dictionary(d) = part
                    && let Some(name) = d.get("Name").and_then(|v| v.as_string())
                {
                    info.files.push((name.to_string(), 0));
                    info.total_entries += 1;
                }
            }
        }
    }

    Ok(info)
}
