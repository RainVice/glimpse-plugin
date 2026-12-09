//! Lightweight platform probe for native OS Office preview engines (<0.1 ms, zero COM spawn).
//!
//! - **Windows**: queries standard Shell `IPreviewHandler` registry associations (`.ext` ->
//!   `ProgID` -> `AssocQueryStringW` -> `SystemFileAssociations`), validates the CLSID in both the
//!   64-bit view and the 32-bit `WOW6432Node` `LocalServer32` view (supporting 32-bit WPS Office
//!   out-of-process previewers without mutating the registry), and rescues installed MS Office or
//!   WPS preview handlers when default associations are broken. Also provides NTFS
//!   `:Zone.Identifier` detection and explicit user-initiated unblocking.
//! - **macOS**: uses Apple's built-in `QLPreviewView` (no MS Office installation required) for
//!   Office/RTF/ODT formats natively rendered by Quartz QuickLook.

use std::path::Path;

/// Result of probing native OS high-fidelity Office preview capability for an extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeProbeResult {
    pub available: bool,
    pub clsid: Option<String>,
    pub activate_32bit: bool,
    pub provider_label: &'static str,
    pub default_prefer_native: bool,
}

impl NativeProbeResult {
    pub const fn unavailable() -> Self {
        Self {
            available: false,
            clsid: None,
            activate_32bit: false,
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

#[cfg(any(target_os = "windows", test))]
mod clsid_catalog {
    pub const MS_WORD_HANDLER: &str = "{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}";
    pub const MS_EXCEL_HANDLER: &str = "{00020827-0000-0000-C000-000000000046}";
    pub const MS_PPT_HANDLER: &str = "{65235197-874B-4A07-BDC5-E65EA825B718}";

    pub const WPS_WORD_HANDLER: &str = "{0C7FEF07-DCD9-4120-9647-D1CE32F289CD}";
    pub const WPS_EXCEL_HANDLER: &str = "{E260F96C-8EF4-4C24-A2B9-455F1D116531}";
    pub const WPS_PPT_HANDLER: &str = "{A1BBCFD9-B54C-443D-BC56-0BC3840120DB}";

    pub fn rescue_clsids(ext: &str) -> &'static [&'static str] {
        match ext {
            "doc" | "docx" | "docm" | "rtf" => &[MS_WORD_HANDLER, WPS_WORD_HANDLER],
            "xls" | "xlsx" | "xlsm" | "xlsb" => &[MS_EXCEL_HANDLER, WPS_EXCEL_HANDLER],
            "ppt" | "pptx" | "pptm" => &[MS_PPT_HANDLER, WPS_PPT_HANDLER],
            _ => &[],
        }
    }

    pub fn provider_label(clsid: &str) -> &'static str {
        if clsid.eq_ignore_ascii_case(WPS_WORD_HANDLER)
            || clsid.eq_ignore_ascii_case(WPS_EXCEL_HANDLER)
            || clsid.eq_ignore_ascii_case(WPS_PPT_HANDLER)
        {
            "WPS Office Preview"
        } else {
            "Windows Office Preview"
        }
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::path::Path;

    use windows::Win32::{
        Foundation::ERROR_SUCCESS,
        Storage::FileSystem::DeleteFileW,
        System::Registry::{
            HKEY, HKEY_CLASSES_ROOT, KEY_READ, KEY_WOW64_32KEY, REG_EXPAND_SZ, REG_SAM_FLAGS,
            REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
        },
        UI::Shell::{ASSOCF_NONE, ASSOCSTR_SHELLEXTENSION, AssocQueryStringW},
    };
    use windows_core::{HSTRING, PCWSTR, PWSTR};

    use super::{NativeProbeResult, clsid_catalog};

    const PREVIEW_HANDLER_IID: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ClsidActivation {
        Native64,
        LocalServer32Bit,
    }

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
            || !(2..=1024).contains(&byte_len)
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

    fn hkcr_subkey_exists(subkey: &str, sam: REG_SAM_FLAGS) -> bool {
        let wide_key = HSTRING::from(subkey);
        let mut hkey = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CLASSES_ROOT,
                PCWSTR(wide_key.as_ptr()),
                None,
                sam,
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

    fn probe_clsid_activation(clsid: &str) -> Option<ClsidActivation> {
        // 1. Native 64-bit COM registration (LocalServer32 / InprocServer32 / TreatAs)
        if hkcr_subkey_exists(&format!("CLSID\\{clsid}\\LocalServer32"), KEY_READ)
            || hkcr_subkey_exists(&format!("CLSID\\{clsid}\\InprocServer32"), KEY_READ)
            || hkcr_subkey_exists(&format!("CLSID\\{clsid}\\TreatAs"), KEY_READ)
        {
            return Some(ClsidActivation::Native64);
        }

        // 2. 32-bit WOW6432Node out-of-process COM registration (e.g. 32-bit WPS Office
        //    `LocalServer32`). Pure 32-bit `InprocServer32` DLLs cannot be hosted by a 64-bit
        //    process and are intentionally excluded.
        if hkcr_subkey_exists(
            &format!("CLSID\\{clsid}\\LocalServer32"),
            KEY_READ | KEY_WOW64_32KEY,
        ) {
            return Some(ClsidActivation::LocalServer32Bit);
        }

        None
    }

    fn assoc_preview_handler_clsid(dot_ext: &str) -> Option<String> {
        let ext_wide = HSTRING::from(dot_ext);
        let iid_wide = HSTRING::from(PREVIEW_HANDLER_IID);
        let mut buf = [0u16; 128];
        let mut len = buf.len() as u32;
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_SHELLEXTENSION,
                PCWSTR(ext_wide.as_ptr()),
                PCWSTR(iid_wide.as_ptr()),
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
            )
        };
        if hr.is_err() || len <= 1 || (len as usize) > buf.len() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..(len as usize - 1)])
            .trim()
            .to_string();
        (!s.is_empty()).then_some(s)
    }

    fn validate_candidate(clsid: Option<String>) -> Option<(String, ClsidActivation)> {
        let clsid = clsid?;
        let activation = probe_clsid_activation(&clsid)?;
        Some((clsid, activation))
    }

    pub fn probe_windows(ext: &str) -> NativeProbeResult {
        let dot_ext = format!(".{ext}");
        let resolved =
            // 1. Direct extension shellex handler
            validate_candidate(read_hkcr_default_string(&format!(
                "{dot_ext}\\shellex\\{PREVIEW_HANDLER_IID}"
            )))
            // 2. Associated ProgID shellex handler
            .or_else(|| {
                let prog_id = read_hkcr_default_string(&dot_ext)?;
                validate_candidate(read_hkcr_default_string(&format!(
                    "{prog_id}\\shellex\\{PREVIEW_HANDLER_IID}"
                )))
            })
            // 3. Windows Shell association lookup (covers Win10/11 UserChoice / UserChoiceLatest)
            .or_else(|| validate_candidate(assoc_preview_handler_clsid(&dot_ext)))
            // 4. SystemFileAssociations fallback
            .or_else(|| {
                validate_candidate(read_hkcr_default_string(&format!(
                    "SystemFileAssociations\\{dot_ext}\\shellex\\{PREVIEW_HANDLER_IID}"
                )))
            })
            // 5. Automatic rescue for installed MS Office / WPS handlers when associations are broken
            .or_else(|| {
                clsid_catalog::rescue_clsids(ext)
                    .iter()
                    .find_map(|&clsid| validate_candidate(Some(clsid.to_string())))
            });

        let Some((clsid, activation)) = resolved else {
            return NativeProbeResult::unavailable();
        };

        let provider_label = clsid_catalog::provider_label(&clsid);
        let default_prefer_native = !matches!(ext, "xlsb" | "ods");
        NativeProbeResult {
            available: true,
            clsid: Some(clsid),
            activate_32bit: activation == ClsidActivation::LocalServer32Bit,
            provider_label,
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
            activate_32bit: false,
            provider_label: "macOS Quick Look",
            default_prefer_native: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::clsid_catalog;

    #[test]
    fn rescue_clsids_include_ms_and_wps_for_office_formats() {
        assert_eq!(
            clsid_catalog::rescue_clsids("docx"),
            &[
                clsid_catalog::MS_WORD_HANDLER,
                clsid_catalog::WPS_WORD_HANDLER
            ]
        );
        assert_eq!(
            clsid_catalog::rescue_clsids("xlsx"),
            &[
                clsid_catalog::MS_EXCEL_HANDLER,
                clsid_catalog::WPS_EXCEL_HANDLER
            ]
        );
        assert_eq!(
            clsid_catalog::rescue_clsids("pptx"),
            &[
                clsid_catalog::MS_PPT_HANDLER,
                clsid_catalog::WPS_PPT_HANDLER
            ]
        );
        assert!(clsid_catalog::rescue_clsids("csv").is_empty());
    }

    #[test]
    fn provider_label_identifies_wps_case_insensitively() {
        assert_eq!(
            clsid_catalog::provider_label("{0c7fef07-dcd9-4120-9647-d1ce32f289cd}"),
            "WPS Office Preview"
        );
        assert_eq!(
            clsid_catalog::provider_label(clsid_catalog::WPS_EXCEL_HANDLER),
            "WPS Office Preview"
        );
        assert_eq!(
            clsid_catalog::provider_label(clsid_catalog::WPS_PPT_HANDLER),
            "WPS Office Preview"
        );
        assert_eq!(
            clsid_catalog::provider_label(clsid_catalog::MS_WORD_HANDLER),
            "Windows Office Preview"
        );
    }
}
