//! Native high-fidelity OS Office preview surface (`glimpse_surface_v1`).
//!
//! - **Windows**: hosts the registered Shell `IPreviewHandler` COM object (Microsoft Office /
//!   compatible WPS / LibreOffice handler) inside the host's blank `WS_CHILD` HWND. Runs in
//!   `prevhost.exe` out-of-process isolation and strictly calls `Unload()` on drop.
//! - **macOS**: embeds Apple's `QLPreviewView` (`Quartz.framework`) inside the host's blank
//!   child `NSView` and strictly calls `[pv close]` before release.
//! - **Fallback**: any creation error triggers `UiNode::NativeSurface::on_fail`, seamlessly
//!   rebuilding the full interactive pure-Rust document or spreadsheet view.

use glimpse_plugin_sdk::{NativeSurfaceInstance, SurfaceStateSnapshot};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct OfficeSurfaceConfig {
    pub path: String,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub clsid: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub activate_32bit: bool,
}

pub struct OfficeSurface {
    #[cfg(target_os = "windows")]
    inner: win_surface::WinPreviewSurface,
    #[cfg(target_os = "macos")]
    inner: mac_surface::MacQuickLookSurface,
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    _unsupported: (),
}

// SAFETY: `glimpse_surface_v1` requires `NativeSurfaceInstance: Send + 'static`, while
// `NativeSurfaceHost` strictly creates, resizes, polls, and drops every instance on the single
// viewer UI / STA thread that owns the parent HWND / NSView.
unsafe impl Send for OfficeSurface {}

impl OfficeSurface {
    pub fn create(
        parent_handle: isize,
        width: u32,
        height: u32,
        scale_x100: u32,
        config_json: &str,
    ) -> Result<Self, String> {
        let cfg: OfficeSurfaceConfig = serde_json::from_str(config_json)
            .map_err(|e| format!("invalid office surface config: {e}"))?;
        if cfg.path.trim().is_empty() {
            return Err("office preview path is empty".to_string());
        }

        #[cfg(target_os = "windows")]
        {
            let _ = (width, height, scale_x100);
            let inner = win_surface::WinPreviewSurface::create(
                parent_handle,
                &cfg.path,
                cfg.clsid.as_deref(),
                cfg.activate_32bit,
            )?;
            Ok(Self { inner })
        }

        #[cfg(target_os = "macos")]
        {
            let _ = (width, height, scale_x100, cfg.clsid);
            let inner = mac_surface::MacQuickLookSurface::create(parent_handle, &cfg.path)?;
            Ok(Self { inner })
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (parent_handle, width, height, scale_x100, cfg);
            Err("native Office preview is only available on Windows and macOS".to_string())
        }
    }
}

impl NativeSurfaceInstance for OfficeSurface {
    fn resize(&mut self, width: u32, height: u32, scale_x100: u32) {
        #[cfg(target_os = "windows")]
        {
            let _ = (width, height, scale_x100);
            self.inner.resize();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = (width, height, scale_x100);
            self.inner.resize();
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (width, height, scale_x100);
        }
    }

    fn command(&mut self, cmd: &str, _payload: Option<&str>) -> Result<(), String> {
        Err(format!("office native surface has no command `{cmd}`"))
    }

    fn poll(&mut self) -> Result<SurfaceStateSnapshot, String> {
        Ok(SurfaceStateSnapshot::default())
    }
}

// ── Windows COM IPreviewHandler Host ─────────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod win_surface {
    use std::ffi::c_void;

    use windows::Win32::{
        Foundation::{COLORREF, HWND, RECT},
        Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow},
        Storage::FileSystem::GetFullPathNameW,
        System::Com::{
            CLSCTX_ACTIVATE_32_BIT_SERVER, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER,
            CLSIDFromString, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IStream, STGM_READ, STGM_SHARE_DENY_NONE,
        },
        UI::{
            Shell::{
                IInitializeWithItem, IPreviewHandler, IShellItem,
                PropertiesSystem::{IInitializeWithFile, IInitializeWithStream},
                SHCreateItemFromParsingName, SHCreateStreamOnFileEx,
            },
            WindowsAndMessaging::{
                GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, HWND_TOP, LWA_ALPHA,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
                SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, WS_EX_LAYERED,
            },
        },
    };
    use windows_core::{GUID, HSTRING, Interface, PCWSTR};

    struct ComGuard(bool);

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub struct WinPreviewSurface {
        /// Declared BEFORE `_stream` and `_com` so `Unload()` + COM Release run before `CoUninitialize`.
        handler: IPreviewHandler,
        hwnd: HWND,
        _stream: Option<IStream>,
        _com: ComGuard,
    }

    fn canonical_win32_path(raw: &str) -> String {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let wide = HSTRING::from(stripped);
        let mut buf = vec![0u16; 1024];
        let len = unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf), None) } as usize;
        if len > 0 && len < buf.len() {
            let full = String::from_utf16_lossy(&buf[..len]);
            full.strip_prefix(r"\\?\").unwrap_or(&full).to_string()
        } else {
            stripped.to_string()
        }
    }

    fn create_preview_handler(
        clsid: &GUID,
        clsid_str: &str,
        activate_32bit: bool,
    ) -> Result<IPreviewHandler, String> {
        // Prefer out-of-process COM activation (prevhost.exe / standalone LocalServer32).
        // For 32-bit-only LocalServer32 handlers (e.g. 32-bit WPS Office under WOW6432Node),
        // explicitly request cross-bitness 32-bit local server activation without mutating the registry.
        let attempts = if activate_32bit {
            [
                CLSCTX_LOCAL_SERVER | CLSCTX_ACTIVATE_32_BIT_SERVER,
                CLSCTX_LOCAL_SERVER,
            ]
        } else {
            [CLSCTX_LOCAL_SERVER, CLSCTX_INPROC_SERVER]
        };

        let mut last_err = None;
        for ctx in attempts {
            match unsafe { CoCreateInstance::<_, IPreviewHandler>(clsid, None, ctx) } {
                Ok(handler) => return Ok(handler),
                Err(err) => last_err = Some(err),
            }
        }
        Err(format!(
            "CoCreateInstance({clsid_str}) failed: {}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".to_string())
        ))
    }

    /// Upgrades the host's exclusive `WS_CHILD` container to `WS_EX_LAYERED` (opaque, alpha=255).
    ///
    /// Glimpse's GPUI top-level HWND uses `WS_EX_NOREDIRECTIONBITMAP` + DirectComposition
    /// (`CreateTargetForHwnd(..., topmost = false)`), so non-layered child windows have no GDI
    /// redirection surface and GDI-based `IPreviewHandler`s (MS Office / WPS) paint invisibly.
    /// Making the child container layered allocates an independent DWM redirection bitmap (matching
    /// Microsoft PowerToys Peek's `ShellPreviewHandlerControl`), while leaving `libmpv` DXGI
    /// surfaces in other plugins untouched.
    fn enable_layered_child_surface(hwnd: HWND) {
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let layered = WS_EX_LAYERED.0 as isize;
            if (ex & layered) == 0 {
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | layered);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), u8::MAX, LWA_ALPHA);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
    }

    fn schedule_child_redraw(hwnd: HWND, erase: bool) {
        let flags = if erase {
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN
        } else {
            RDW_INVALIDATE | RDW_ALLCHILDREN
        };
        let _ = unsafe { RedrawWindow(Some(hwnd), None, None, flags) };
    }

    impl WinPreviewSurface {
        pub fn create(
            parent_handle: isize,
            raw_path: &str,
            clsid_str: Option<&str>,
            activate_32bit: bool,
        ) -> Result<Self, String> {
            if parent_handle == 0 {
                return Err("parent HWND is null".to_string());
            }
            let clsid_str = clsid_str.ok_or_else(|| "missing PreviewHandler CLSID".to_string())?;
            let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let com = ComGuard(com_hr.is_ok());

            let clsid_wide = HSTRING::from(clsid_str);
            let clsid = unsafe { CLSIDFromString(PCWSTR(clsid_wide.as_ptr())) }
                .map_err(|e| format!("invalid preview CLSID `{clsid_str}`: {e}"))?;

            let handler = create_preview_handler(&clsid, clsid_str, activate_32bit)?;

            let norm_path = canonical_win32_path(raw_path);
            let wide_path = HSTRING::from(&norm_path);

            let mut kept_stream: Option<IStream> = None;
            let mut initialized = false;
            let mut last_err = String::new();

            // Follow Windows Explorer / PowerToys Peek / QuickLook priority:
            // Stream (shared non-locking read) -> Item -> File.
            if let Ok(stream_init) = handler.cast::<IInitializeWithStream>() {
                match unsafe {
                    SHCreateStreamOnFileEx(
                        PCWSTR(wide_path.as_ptr()),
                        (STGM_READ | STGM_SHARE_DENY_NONE).0,
                        0,
                        false,
                        None,
                    )
                } {
                    Ok(stream) => match unsafe { stream_init.Initialize(&stream, STGM_READ.0) } {
                        Ok(()) => {
                            kept_stream = Some(stream);
                            initialized = true;
                        }
                        Err(e) => last_err = format!("IInitializeWithStream failed: {e}"),
                    },
                    Err(e) => last_err = format!("SHCreateStreamOnFileEx failed: {e}"),
                }
            }

            if !initialized && let Ok(item_init) = handler.cast::<IInitializeWithItem>() {
                match unsafe {
                    SHCreateItemFromParsingName::<_, _, IShellItem>(
                        PCWSTR(wide_path.as_ptr()),
                        None,
                    )
                } {
                    Ok(item) => match unsafe { item_init.Initialize(&item, STGM_READ.0) } {
                        Ok(()) => initialized = true,
                        Err(e) => last_err = format!("IInitializeWithItem failed: {e}"),
                    },
                    Err(e) => last_err = format!("SHCreateItemFromParsingName failed: {e}"),
                }
            }

            if !initialized && let Ok(file_init) = handler.cast::<IInitializeWithFile>() {
                match unsafe { file_init.Initialize(PCWSTR(wide_path.as_ptr()), STGM_READ.0) } {
                    Ok(()) => initialized = true,
                    Err(e) => last_err = format!("IInitializeWithFile failed: {e}"),
                }
            }

            if !initialized {
                let _ = unsafe { handler.Unload() };
                return Err(if last_err.is_empty() {
                    "PreviewHandler supports none of Stream/Item/File initialization".to_string()
                } else {
                    last_err
                });
            }

            let hwnd = HWND(parent_handle as *mut c_void);
            enable_layered_child_surface(hwnd);

            let mut rect = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };

            if let Err(e) = unsafe { handler.SetWindow(hwnd, &rect) } {
                let _ = unsafe { handler.Unload() };
                return Err(format!("IPreviewHandler::SetWindow failed: {e}"));
            }
            if let Err(e) = unsafe { handler.DoPreview() } {
                let _ = unsafe { handler.Unload() };
                return Err(format!("IPreviewHandler::DoPreview failed: {e}"));
            }
            // Re-apply client rect after DoPreview to avoid initial offset bugs in some Office
            // builds, then schedule an async redraw across child HWNDs to commit the layered surface.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            let _ = unsafe { handler.SetRect(&rect) };
            schedule_child_redraw(hwnd, true);

            Ok(Self {
                handler,
                hwnd,
                _stream: kept_stream,
                _com: com,
            })
        }

        pub fn resize(&self) {
            let mut rect = RECT::default();
            if unsafe { GetClientRect(self.hwnd, &mut rect) }.is_ok() {
                let _ = unsafe { self.handler.SetRect(&rect) };
                schedule_child_redraw(self.hwnd, false);
            }
        }
    }

    impl Drop for WinPreviewSurface {
        fn drop(&mut self) {
            let _ = unsafe { self.handler.Unload() };
        }
    }
}

// ── macOS Quartz QLPreviewView Host ──────────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
mod mac_surface {
    use std::ffi::{CString, c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "Quartz", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    const NS_VIEW_WIDTH_SIZABLE: usize = 2;
    const NS_VIEW_HEIGHT_SIZABLE: usize = 16;
    const QL_PREVIEW_VIEW_STYLE_NORMAL: usize = 0;

    unsafe fn msg_ptr(obj: *mut c_void, sel: *const c_char) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel)) }
    }

    unsafe fn msg_ptr_cstr(
        obj: *mut c_void,
        sel: *const c_char,
        arg: *const c_char,
    ) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel), arg) }
    }

    unsafe fn msg_ptr_ptr(obj: *mut c_void, sel: *const c_char, arg: *mut c_void) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel), arg) }
    }

    unsafe fn msg_void(obj: *mut c_void, sel: *const c_char) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel)) };
    }

    unsafe fn msg_void_ptr(obj: *mut c_void, sel: *const c_char, arg: *mut c_void) {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel), arg) };
    }

    unsafe fn msg_void_bool(obj: *mut c_void, sel: *const c_char, arg: bool) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, bool)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel), arg) };
    }

    unsafe fn msg_void_usize(obj: *mut c_void, sel: *const c_char, arg: usize) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, usize)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel), arg) };
    }

    unsafe fn msg_rect(obj: *mut c_void, sel: *const c_char) -> CGRect {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> CGRect>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel)) }
    }

    unsafe fn msg_init_with_frame_style(
        obj: *mut c_void,
        frame: CGRect,
        style: usize,
    ) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, CGRect, usize) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe {
            f(
                obj,
                sel_registerName(c"initWithFrame:style:".as_ptr()),
                frame,
                style,
            )
        }
    }

    unsafe fn msg_set_frame(obj: *mut c_void, frame: CGRect) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, CGRect)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(c"setFrame:".as_ptr()), frame) };
    }

    pub struct MacQuickLookSurface {
        parent_view: *mut c_void,
        ql_view: *mut c_void,
    }

    impl MacQuickLookSurface {
        pub fn create(parent_handle: isize, path: &str) -> Result<Self, String> {
            if parent_handle == 0 {
                return Err("parent NSView handle is null".to_string());
            }
            let cpath = CString::new(path).map_err(|_| "path contains NUL".to_string())?;
            let parent_view = parent_handle as *mut c_void;

            unsafe {
                let ns_string_cls = objc_getClass(c"NSString".as_ptr());
                let ns_url_cls = objc_getClass(c"NSURL".as_ptr());
                let ql_cls = objc_getClass(c"QLPreviewView".as_ptr());
                if ns_string_cls.is_null() || ns_url_cls.is_null() || ql_cls.is_null() {
                    return Err("Quartz QLPreviewView class unavailable".to_string());
                }

                let ns_path = msg_ptr_cstr(
                    ns_string_cls,
                    c"stringWithUTF8String:".as_ptr(),
                    cpath.as_ptr(),
                );
                if ns_path.is_null() {
                    return Err("NSString stringWithUTF8String returned nil".to_string());
                }
                let url = msg_ptr_ptr(ns_url_cls, c"fileURLWithPath:".as_ptr(), ns_path);
                if url.is_null() {
                    return Err("NSURL fileURLWithPath returned nil".to_string());
                }

                let bounds = msg_rect(parent_view, c"bounds".as_ptr());
                let alloc = msg_ptr(ql_cls, c"alloc".as_ptr());
                let ql_view =
                    msg_init_with_frame_style(alloc, bounds, QL_PREVIEW_VIEW_STYLE_NORMAL);
                if ql_view.is_null() {
                    return Err("QLPreviewView initWithFrame:style: returned nil".to_string());
                }

                msg_void_bool(ql_view, c"setAutostarts:".as_ptr(), true);
                msg_void_usize(
                    ql_view,
                    c"setAutoresizingMask:".as_ptr(),
                    NS_VIEW_WIDTH_SIZABLE | NS_VIEW_HEIGHT_SIZABLE,
                );
                msg_void_ptr(ql_view, c"setPreviewItem:".as_ptr(), url);
                msg_void_ptr(parent_view, c"addSubview:".as_ptr(), ql_view);

                Ok(Self {
                    parent_view,
                    ql_view,
                })
            }
        }

        pub fn resize(&self) {
            if !self.parent_view.is_null() && !self.ql_view.is_null() {
                unsafe {
                    let bounds = msg_rect(self.parent_view, c"bounds".as_ptr());
                    msg_set_frame(self.ql_view, bounds);
                }
            }
        }
    }

    impl Drop for MacQuickLookSurface {
        fn drop(&mut self) {
            if !self.ql_view.is_null() {
                unsafe {
                    msg_void(self.ql_view, c"close".as_ptr());
                    msg_void(self.ql_view, c"removeFromSuperview".as_ptr());
                    msg_void(self.ql_view, c"release".as_ptr());
                }
                self.ql_view = std::ptr::null_mut();
            }
        }
    }
}
