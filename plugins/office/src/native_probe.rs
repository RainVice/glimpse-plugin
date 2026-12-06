//! Lightweight platform probe for native OS Office preview engines (<0.1 ms, zero COM spawn).
//!
//! - **Windows**: queries standard Shell `IPreviewHandler` registry associations (`.ext` ->
//!   `ProgID` -> `SystemFileAssociations`), validates the CLSID exists, and automatically rescues
//!   installed Microsoft Office preview handlers when WPS Office overrides default associations
//!   without shipping a working `IPreviewHandler`. Also provides NTFS `:Zone.Identifier` detection
//!   and explicit user-initiated unblocking.
//! - **macOS**: uses Apple's built-in `QLPreviewView` (no MS Office installation required) for
//!   Office/RTF/ODT formats natively rendered by Quartz QuickLook.

use std::path::Path;

/// Result of probing native OS high-fidelity Office preview capability for an extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeProbeResult {
    pub available: bool,
    pub clsid: Option<String>,
    pub provider_label: &'static str,
    pub default_prefer_native: bool,
}

impl NativeProbeResult {
    pub const fn unavailable() -> Self {
        Self {
            available: false,
            clsid: None,
            provider_label: "",
            default_prefer_native: false,
        }
    }
}

/// Probes whether a native high-fidelity OS Office preview engine is available for `ext`.
pub fn probe_native_engine(ext: &str) -> NativeProbeResult {
    let ext = ext.to_ascii_lowercase();
    if matches!(ext.as_str(), "csv" | "tsv") {
        return NativeProbeResult::unavailable();
    }

    #[cfg(target_os = "windows")]
    {
        win::probe_windows(&ext)
    }

    #[cfg(target_os = "macos")]
    {
        mac::probe_macos(&ext)
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = ext;
        NativeProbeResult::unavailable()
    }
}

/// Returns `true` on Windows when `path` carries an Internet Mark-of-the-Web (`:Zone.Identifier`
/// with `ZoneId >= 3`), which Microsoft Office's `IPreviewHandler` blocks under Protected View.
pub fn is_zone_blocked(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        win::is_zone_blocked(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        false
    }
}

/// Explicitly removes NTFS `:Zone.Identifier` (equivalent to checking "Unblock" in Windows File
/// Properties). Invoked ONLY when the user clicks the manual "Unblock & View Native" button.
pub fn unblock_zone_identifier(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        win::unblock_zone_identifier(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::path::Path;

    use windows::Win32::{
        Foundation::ERROR_SUCCESS,
        Storage::FileSystem::DeleteFileW,
        System::Registry::{
            HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
            RegOpenKeyExW, RegQueryValueExW,
        },
    };
    use windows_core::{HSTRING, PCWSTR};

    use super::NativeProbeResult;

    const PREVIEW_HANDLER_IID: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";
    const MS_WORD_HANDLER: &str = "{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}";
    const MS_EXCEL_HANDLER: &str = "{00020827-0000-0000-C000-000000000046}";
    const MS_PPT_HANDLER: &str = "{65235197-874B-4A07-BDC5-E65EA825B718}";

    fn read_hkcr_default_string(subkey: &str) -> Option<String> {
        let wide_key = HSTRING::from(subkey);
        let mut hkey = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CLASSES_ROOT,
                PCWSTR(wide_key.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }

        let mut reg_type = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        let rc_len = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut reg_type),
                None,
                Some(&mut byte_len),
            )
        };
        if rc_len != ERROR_SUCCESS
            || byte_len < 2
            || byte_len > 1024
            || (reg_type != REG_SZ && reg_type != REG_EXPAND_SZ)
        {
            let _ = unsafe { RegCloseKey(hkey) };
            return None;
        }

        let mut buf = vec![0u8; byte_len as usize];
        let rc_val = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        let _ = unsafe { RegCloseKey(hkey) };
        if rc_val != ERROR_SUCCESS {
            return None;
        }

        let u16s: Vec<u16> = buf[..byte_len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let trimmed = String::from_utf16_lossy(&u16s)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    fn clsid_exists(clsid: &str) -> bool {
        let key = format!("CLSID\\{clsid}");
        let wide_key = HSTRING::from(key);
        let mut hkey = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CLASSES_ROOT,
                PCWSTR(wide_key.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            )
        };
        if rc == ERROR_SUCCESS {
            let _ = unsafe { RegCloseKey(hkey) };
            true
        } else {
            false
        }
    }

    fn ms_office_rescue_clsid(ext: &str) -> Option<&'static str> {
        match ext {
            "doc" | "docx" | "docm" | "rtf" => Some(MS_WORD_HANDLER),
            "xls" | "xlsx" | "xlsm" | "xlsb" => Some(MS_EXCEL_HANDLER),
            "ppt" | "pptx" | "pptm" => Some(MS_PPT_HANDLER),
            _ => None,
        }
    }

    pub fn probe_windows(ext: &str) -> NativeProbeResult {
        let dot_ext = format!(".{ext}");
        let mut candidate: Option<String> = None;

        // 1. Direct extension shellex handler
        if let Some(clsid) =
            read_hkcr_default_string(&format!("{dot_ext}\\shellex\\{PREVIEW_HANDLER_IID}"))
            && clsid_exists(&clsid)
        {
            candidate = Some(clsid);
        }

        // 2. Associated ProgID shellex handler (handles MS Office & WPS builds with PreviewHandler)
        if candidate.is_none()
            && let Some(prog_id) = read_hkcr_default_string(&dot_ext)
            && let Some(clsid) =
                read_hkcr_default_string(&format!("{prog_id}\\shellex\\{PREVIEW_HANDLER_IID}"))
            && clsid_exists(&clsid)
        {
            candidate = Some(clsid);
        }

        // 3. SystemFileAssociations fallback
        if candidate.is_none()
            && let Some(clsid) = read_hkcr_default_string(&format!(
                "SystemFileAssociations\\{dot_ext}\\shellex\\{PREVIEW_HANDLER_IID}"
            ))
            && clsid_exists(&clsid)
        {
            candidate = Some(clsid);
        }

        // 4. Automatic MS Office rescue when WPS overrides ProgID without registering a handler
        if candidate.is_none()
            && let Some(rescue) = ms_office_rescue_clsid(ext)
            && clsid_exists(rescue)
        {
            candidate = Some(rescue.to_string());
        }

        let Some(clsid) = candidate else {
            return NativeProbeResult::unavailable();
        };

        let default_prefer_native = !matches!(ext, "xlsb" | "ods");
        NativeProbeResult {
            available: true,
            clsid: Some(clsid),
            provider_label: "Windows Office Preview",
            default_prefer_native,
        }
    }

    pub fn is_zone_blocked(path: &Path) -> bool {
        let ads_path = format!("{}:Zone.Identifier", path.to_string_lossy());
        let Ok(content) = std::fs::read_to_string(ads_path) else {
            return false;
        };
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed
                .strip_prefix("ZoneId=")
                .or_else(|| trimmed.strip_prefix("zoneid="))
                && let Ok(zone) = rest.trim().parse::<u32>()
                && zone >= 3
            {
                return true;
            }
        }
        false
    }

    pub fn unblock_zone_identifier(path: &Path) -> Result<(), String> {
        let ads_path = format!("{}:Zone.Identifier", path.to_string_lossy());
        let wide = HSTRING::from(ads_path);
        match unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) } {
            Ok(()) => Ok(()),
            Err(err) => {
                // If already removed, treat as success.
                if !is_zone_blocked(path) {
                    Ok(())
                } else {
                    Err(format!("failed to clear Zone.Identifier: {err}"))
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::NativeProbeResult;

    pub fn probe_macos(ext: &str) -> NativeProbeResult {
        // Apple's built-in QuickLook renders Word/Excel/PowerPoint/RTF/ODT out-of-the-box without
        // requiring Microsoft Office. Legacy/open binary spreadsheets & ODP stay pure-Rust by default.
        let supported = matches!(
            ext,
            "doc"
                | "docx"
                | "docm"
                | "rtf"
                | "xls"
                | "xlsx"
                | "xlsm"
                | "ppt"
                | "pptx"
                | "pptm"
                | "odt"
        );
        if !supported {
            return NativeProbeResult::unavailable();
        }
        NativeProbeResult {
            available: true,
            clsid: None,
            provider_label: "macOS Quick Look",
            default_prefer_native: true,
        }
    }
}
