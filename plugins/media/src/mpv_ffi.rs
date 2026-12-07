//! Zero-build-dependency dynamic `libmpv` C-ABI bindings (`libmpv-2.dll` / `libmpv.2.dylib`).
//!
//! Searches `<plugin_dir>` first (for CI-bundled relocatable `libmpv`), then standard system
//! paths, returning a clean error when absent so `GlimpseViewer` activates `WebFrame` fallback.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::{Path, PathBuf},
};

pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

#[cfg(target_os = "macos")]
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
#[cfg(target_os = "macos")]
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
#[cfg(target_os = "macos")]
pub const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
#[cfg(target_os = "macos")]
pub const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;

#[cfg(target_os = "macos")]
#[repr(C)]
pub struct MpvRenderParam {
    pub kind: c_int,
    pub data: *mut c_void,
}

#[cfg(target_os = "macos")]
#[repr(C)]
pub struct MpvOpenGlInitParams {
    pub get_proc_address:
        unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void,
    pub get_proc_address_ctx: *mut c_void,
}

#[cfg(target_os = "macos")]
#[repr(C)]
pub struct MpvOpenGlFbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

type FnMpvCreate = unsafe extern "C" fn() -> *mut c_void;
type FnMpvSetOptionString =
    unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char, data: *const c_char) -> c_int;
#[cfg(not(target_os = "macos"))]
type FnMpvSetOption = unsafe extern "C" fn(
    ctx: *mut c_void,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnMpvInitialize = unsafe extern "C" fn(ctx: *mut c_void) -> c_int;
type FnMpvCommand = unsafe extern "C" fn(ctx: *mut c_void, args: *const *const c_char) -> c_int;
type FnMpvCommandAsync = unsafe extern "C" fn(
    ctx: *mut c_void,
    reply_userdata: u64,
    args: *const *const c_char,
) -> c_int;
type FnMpvSetPropertyString =
    unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char, data: *const c_char) -> c_int;
type FnMpvSetProperty = unsafe extern "C" fn(
    ctx: *mut c_void,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnMpvGetProperty = unsafe extern "C" fn(
    ctx: *mut c_void,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnMpvGetPropertyString =
    unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_char;
type FnMpvFree = unsafe extern "C" fn(data: *mut c_void);
type FnMpvTerminateDestroy = unsafe extern "C" fn(ctx: *mut c_void);

#[cfg(target_os = "macos")]
type FnMpvRenderContextCreate = unsafe extern "C" fn(
    res: *mut *mut c_void,
    mpv: *mut c_void,
    params: *mut MpvRenderParam,
) -> c_int;
#[cfg(target_os = "macos")]
type FnMpvRenderContextSetUpdateCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    callback: Option<unsafe extern "C" fn(*mut c_void)>,
    callback_ctx: *mut c_void,
);
#[cfg(target_os = "macos")]
pub(crate) type FnMpvRenderContextRender =
    unsafe extern "C" fn(ctx: *mut c_void, params: *mut MpvRenderParam) -> c_int;
#[cfg(target_os = "macos")]
type FnMpvRenderContextFree = unsafe extern "C" fn(ctx: *mut c_void);

pub struct MpvLib {
    handle: *mut c_void,
    create: FnMpvCreate,
    set_option_string: FnMpvSetOptionString,
    #[cfg(not(target_os = "macos"))]
    set_option: FnMpvSetOption,
    initialize: FnMpvInitialize,
    command: FnMpvCommand,
    command_async: Option<FnMpvCommandAsync>,
    set_property_string: FnMpvSetPropertyString,
    set_property: FnMpvSetProperty,
    get_property: FnMpvGetProperty,
    get_property_string: FnMpvGetPropertyString,
    free: FnMpvFree,
    terminate_destroy: FnMpvTerminateDestroy,
    #[cfg(target_os = "macos")]
    render_create: Option<FnMpvRenderContextCreate>,
    #[cfg(target_os = "macos")]
    render_set_update_cb: Option<FnMpvRenderContextSetUpdateCallback>,
    #[cfg(target_os = "macos")]
    render_render: Option<FnMpvRenderContextRender>,
    #[cfg(target_os = "macos")]
    render_free: Option<FnMpvRenderContextFree>,
}

impl MpvLib {
    /// Searches `<plugin_dir>` and standard OS library paths for `libmpv`.
    pub fn load(plugin_dir: Option<&str>) -> Result<Self, String> {
        let candidates = build_library_candidates(plugin_dir);
        let mut errors = Vec::new();
        for cand in candidates {
            match Self::load_from_path(&cand) {
                Ok(lib) => return Ok(lib),
                Err(err) => errors.push(format!("{cand}: {err}")),
            }
        }
        Err(format!("libmpv not found ({})", errors.join("; ")))
    }

    fn load_from_path(path: &str) -> Result<Self, String> {
        let handle = os_dl::open(path)?;
        unsafe {
            let sym = |name: &str| -> Result<*mut c_void, String> {
                os_dl::symbol(handle, name)
                    .ok_or_else(|| format!("missing required libmpv symbol `{name}`"))
            };

            let resolve = || -> Result<Self, String> {
                Ok(Self {
                    handle,
                    create: std::mem::transmute::<*mut c_void, FnMpvCreate>(sym("mpv_create")?),
                    set_option_string: std::mem::transmute::<*mut c_void, FnMpvSetOptionString>(
                        sym("mpv_set_option_string")?,
                    ),
                    #[cfg(not(target_os = "macos"))]
                    set_option: std::mem::transmute::<*mut c_void, FnMpvSetOption>(sym(
                        "mpv_set_option",
                    )?),
                    initialize: std::mem::transmute::<*mut c_void, FnMpvInitialize>(sym(
                        "mpv_initialize",
                    )?),
                    command: std::mem::transmute::<*mut c_void, FnMpvCommand>(sym("mpv_command")?),
                    command_async: os_dl::symbol(handle, "mpv_command_async")
                        .map(|p| std::mem::transmute::<*mut c_void, FnMpvCommandAsync>(p)),
                    set_property_string: std::mem::transmute::<*mut c_void, FnMpvSetPropertyString>(
                        sym("mpv_set_property_string")?,
                    ),
                    set_property: std::mem::transmute::<*mut c_void, FnMpvSetProperty>(sym(
                        "mpv_set_property",
                    )?),
                    get_property: std::mem::transmute::<*mut c_void, FnMpvGetProperty>(sym(
                        "mpv_get_property",
                    )?),
                    get_property_string: std::mem::transmute::<*mut c_void, FnMpvGetPropertyString>(
                        sym("mpv_get_property_string")?,
                    ),
                    free: std::mem::transmute::<*mut c_void, FnMpvFree>(sym("mpv_free")?),
                    terminate_destroy: std::mem::transmute::<*mut c_void, FnMpvTerminateDestroy>(
                        sym("mpv_terminate_destroy")?,
                    ),
                    #[cfg(target_os = "macos")]
                    render_create: os_dl::symbol(handle, "mpv_render_context_create")
                        .map(|p| std::mem::transmute::<*mut c_void, FnMpvRenderContextCreate>(p)),
                    #[cfg(target_os = "macos")]
                    render_set_update_cb: os_dl::symbol(
                        handle,
                        "mpv_render_context_set_update_callback",
                    )
                    .map(|p| {
                        std::mem::transmute::<*mut c_void, FnMpvRenderContextSetUpdateCallback>(p)
                    }),
                    #[cfg(target_os = "macos")]
                    render_render: os_dl::symbol(handle, "mpv_render_context_render")
                        .map(|p| std::mem::transmute::<*mut c_void, FnMpvRenderContextRender>(p)),
                    #[cfg(target_os = "macos")]
                    render_free: os_dl::symbol(handle, "mpv_render_context_free")
                        .map(|p| std::mem::transmute::<*mut c_void, FnMpvRenderContextFree>(p)),
                })
            };

            match resolve() {
                Ok(lib) => Ok(lib),
                Err(err) => {
                    os_dl::close(handle);
                    Err(err)
                }
            }
        }
    }
}

impl Drop for MpvLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { os_dl::close(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

/// Safe RAII wrapper around a live `mpv_handle` and its owning `MpvLib`.
///
/// Field declaration order guarantees `mpv_terminate_destroy` runs BEFORE `MpvLib` is dropped!
pub struct MpvPlayer {
    handle: *mut c_void,
    lib: MpvLib,
}

// SAFETY: `mpv_handle` is thread-safe per libmpv's C API contract and uniquely owned by `MpvPlayer`.
unsafe impl Send for MpvPlayer {}

impl MpvPlayer {
    pub fn create(plugin_dir: Option<&str>) -> Result<Self, String> {
        let lib = MpvLib::load(plugin_dir)?;
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err("mpv_create() returned null".to_string());
        }
        Ok(Self { handle, lib })
    }

    pub fn set_option_string(&self, name: &str, value: &str) -> Result<(), String> {
        let cname = CString::new(name).map_err(|_| "NUL in option name")?;
        let cval = CString::new(value).map_err(|_| "NUL in option value")?;
        let rc =
            unsafe { (self.lib.set_option_string)(self.handle, cname.as_ptr(), cval.as_ptr()) };
        if rc < 0 {
            Err(format!(
                "mpv_set_option_string({name}={value}) failed ({rc})"
            ))
        } else {
            Ok(())
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set_option_i64(&self, name: &str, mut value: i64) -> Result<(), String> {
        let cname = CString::new(name).map_err(|_| "NUL in option name")?;
        let rc = unsafe {
            (self.lib.set_option)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut value as *mut i64).cast::<c_void>(),
            )
        };
        if rc < 0 {
            Err(format!("mpv_set_option({name}={value}) failed ({rc})"))
        } else {
            Ok(())
        }
    }

    pub fn initialize(&self) -> Result<(), String> {
        let rc = unsafe { (self.lib.initialize)(self.handle) };
        if rc < 0 {
            Err(format!("mpv_initialize() failed ({rc})"))
        } else {
            Ok(())
        }
    }

    pub fn command(&self, args: &[&str]) -> bool {
        let Ok(c_args) = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (self.lib.command)(self.handle, ptrs.as_ptr()) };
        rc >= 0
    }

    /// Dispatches a command asynchronously via `mpv_command_async` so seek/scrub calls never
    /// stall the viewer UI thread during decoding.
    pub fn command_async(&self, args: &[&str]) -> bool {
        let Some(async_fn) = self.lib.command_async else {
            return self.command(args);
        };
        let Ok(c_args) = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { async_fn(self.handle, 0, ptrs.as_ptr()) };
        rc >= 0
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> bool {
        let (Ok(cname), Ok(cval)) = (CString::new(name), CString::new(value)) else {
            return false;
        };
        unsafe { (self.lib.set_property_string)(self.handle, cname.as_ptr(), cval.as_ptr()) >= 0 }
    }

    pub fn set_property_flag(&self, name: &str, value: bool) -> bool {
        let Ok(cname) = CString::new(name) else {
            return false;
        };
        let mut raw: c_int = i32::from(value);
        unsafe {
            (self.lib.set_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut raw as *mut c_int).cast::<c_void>(),
            ) >= 0
        }
    }

    pub fn set_property_f64(&self, name: &str, mut value: f64) -> bool {
        let Ok(cname) = CString::new(name) else {
            return false;
        };
        unsafe {
            (self.lib.set_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut value as *mut f64).cast::<c_void>(),
            ) >= 0
        }
    }

    pub fn get_property_flag(&self, name: &str) -> Option<bool> {
        let cname = CString::new(name).ok()?;
        let mut raw: c_int = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut raw as *mut c_int).cast::<c_void>(),
            )
        };
        (rc >= 0).then_some(raw != 0)
    }

    pub fn get_property_i64(&self, name: &str) -> Option<i64> {
        let cname = CString::new(name).ok()?;
        let mut raw: i64 = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut raw as *mut i64).cast::<c_void>(),
            )
        };
        (rc >= 0).then_some(raw)
    }

    pub fn get_property_f64(&self, name: &str) -> Option<f64> {
        let cname = CString::new(name).ok()?;
        let mut raw: f64 = 0.0;
        let rc = unsafe {
            (self.lib.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut raw as *mut f64).cast::<c_void>(),
            )
        };
        (rc >= 0 && raw.is_finite()).then_some(raw)
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let cname = CString::new(name).ok()?;
        let ptr = unsafe { (self.lib.get_property_string)(self.handle, cname.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.lib.free)(ptr.cast::<c_void>()) };
        Some(s)
    }

    #[cfg(target_os = "macos")]
    pub unsafe fn create_opengl_render_context(
        &self,
        get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ) -> Result<*mut c_void, String> {
        let create_fn = self
            .lib
            .render_create
            .ok_or_else(|| "libmpv missing mpv_render_context_create".to_string())?;
        let api_type = c"opengl";
        let mut gl_init = MpvOpenGlInitParams {
            get_proc_address,
            get_proc_address_ctx: std::ptr::null_mut(),
        };
        let mut params = [
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr().cast_mut().cast::<c_void>(),
            },
            MpvRenderParam {
                kind: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut gl_init as *mut MpvOpenGlInitParams).cast::<c_void>(),
            },
            MpvRenderParam {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        let mut rc_ptr: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { create_fn(&mut rc_ptr, self.handle, params.as_mut_ptr()) };
        if rc < 0 || rc_ptr.is_null() {
            Err(format!("mpv_render_context_create failed ({rc})"))
        } else {
            Ok(rc_ptr)
        }
    }

    #[cfg(target_os = "macos")]
    pub unsafe fn set_render_update_callback(
        &self,
        render_ctx: *mut c_void,
        cb: Option<unsafe extern "C" fn(*mut c_void)>,
        ctx: *mut c_void,
    ) {
        if let Some(f) = self.lib.render_set_update_cb {
            unsafe { f(render_ctx, cb, ctx) };
        }
    }

    #[cfg(target_os = "macos")]
    pub fn render_fn(&self) -> Option<FnMpvRenderContextRender> {
        self.lib.render_render
    }

    #[cfg(target_os = "macos")]
    pub unsafe fn render_opengl(&self, render_ctx: *mut c_void, w: i32, h: i32) {
        if let Some(f) = self.lib.render_render {
            let mut fbo = MpvOpenGlFbo {
                fbo: 0,
                w: w.max(1),
                h: h.max(1),
                internal_format: 0,
            };
            let mut flip_y: c_int = 1;
            let mut params = [
                MpvRenderParam {
                    kind: MPV_RENDER_PARAM_OPENGL_FBO,
                    data: (&mut fbo as *mut MpvOpenGlFbo).cast::<c_void>(),
                },
                MpvRenderParam {
                    kind: MPV_RENDER_PARAM_FLIP_Y,
                    data: (&mut flip_y as *mut c_int).cast::<c_void>(),
                },
                MpvRenderParam {
                    kind: 0,
                    data: std::ptr::null_mut(),
                },
            ];
            let _ = unsafe { f(render_ctx, params.as_mut_ptr()) };
        }
    }

    #[cfg(target_os = "macos")]
    pub unsafe fn free_render_context(&self, render_ctx: *mut c_void) {
        if let Some(f) = self.lib.render_free {
            unsafe { f(render_ctx) };
        }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.lib.terminate_destroy)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

fn build_library_candidates(plugin_dir: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_path = |p: PathBuf| {
        if p.is_file() {
            out.push(p.to_string_lossy().into_owned());
        }
    };

    if let Some(dir) = plugin_dir.filter(|s| !s.trim().is_empty()) {
        let base = Path::new(dir);
        #[cfg(target_os = "windows")]
        {
            push_path(base.join("libmpv-2.dll"));
            push_path(base.join("mpv-2.dll"));
            push_path(base.join("lib").join("libmpv-2.dll"));
        }
        #[cfg(target_os = "macos")]
        {
            push_path(base.join("lib").join("libmpv.2.dylib"));
            push_path(base.join("lib").join("libmpv.dylib"));
            push_path(base.join("libmpv.2.dylib"));
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            push_path(base.join("lib").join("libmpv.so.2"));
            push_path(base.join("libmpv.so.2"));
        }
    }

    #[cfg(target_os = "windows")]
    {
        out.push("libmpv-2.dll".to_string());
        out.push("mpv-2.dll".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        out.push("/opt/homebrew/lib/libmpv.2.dylib".to_string());
        out.push("/usr/local/lib/libmpv.2.dylib".to_string());
        out.push("libmpv.2.dylib".to_string());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        out.push("libmpv.so.2".to_string());
        out.push("libmpv.so".to_string());
    }

    out
}

// ── Minimal OS Dynamic Loader (zero extra crates) ───────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod os_dl {
    use std::ffi::{CString, c_void};

    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    pub fn open(path: &str) -> Result<*mut c_void, String> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let has_sep = path.contains('\\') || path.contains('/');
        let handle = unsafe {
            if has_sep {
                LoadLibraryExW(
                    wide.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_WITH_ALTERED_SEARCH_PATH,
                )
            } else {
                LoadLibraryW(wide.as_ptr())
            }
        };
        if handle.is_null() {
            Err(format!("Win32 error {}", unsafe { GetLastError() }))
        } else {
            Ok(handle)
        }
    }

    pub unsafe fn symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
        let cname = CString::new(name).ok()?;
        let ptr = unsafe { GetProcAddress(handle, cname.as_ptr().cast::<u8>()) };
        (!ptr.is_null()).then_some(ptr)
    }

    pub unsafe fn close(handle: *mut c_void) {
        if !handle.is_null() {
            unsafe {
                let _ = FreeLibrary(handle);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod os_dl {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    const RTLD_NOW: c_int = 2;
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: c_int = 4;
    #[cfg(not(target_os = "macos"))]
    const RTLD_LOCAL: c_int = 0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub fn open(path: &str) -> Result<*mut c_void, String> {
        let cpath = CString::new(path).map_err(|_| "path contains NUL")?;
        let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if handle.is_null() {
            let err = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "dlopen returned null".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            Err(err)
        } else {
            Ok(handle)
        }
    }

    pub unsafe fn symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
        let cname = CString::new(name).ok()?;
        let ptr = unsafe { dlsym(handle, cname.as_ptr()) };
        (!ptr.is_null()).then_some(ptr)
    }

    pub unsafe fn close(handle: *mut c_void) {
        if !handle.is_null() {
            unsafe {
                let _ = dlclose(handle);
            }
        }
    }
}
