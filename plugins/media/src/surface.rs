//! Native `libmpv` playback surface implementing Glimpse's generic `glimpse_surface_v1` C-ABI.
//!
//! - **Windows x64**: embeds D3D11/OpenGL hardware video directly into the host's blank `WS_CHILD`
//!   HWND via `--wid` (`vo=gpu`, `hwdec=auto-safe`).
//! - **macOS arm64**: embeds 60fps VideoToolbox hardware video via `vo=libmpv` + `NSOpenGLView`
//!   attached to the host's blank child `NSView` with main-queue GCD render callbacks.
//! - **Audio (all platforms)**: headless `vid=no` playback with `parent_handle = 0`.
//! - **Automatic Fallback**: if `libmpv` cannot be loaded or initialized, `create()` returns `Err`
//!   and `GlimpseViewer` seamlessly falls back to the `WebFrame` HTML5 player subtree.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use glimpse_plugin_common::{media_meta::format_duration, tr};
use glimpse_plugin_sdk::{Locale, NativeSurfaceInstance, SelectOption, SurfaceStateSnapshot};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mpv_ffi::MpvPlayer;

#[derive(Debug, Deserialize)]
pub struct SurfaceConfig {
    pub path: String,
    #[serde(default)]
    pub plugin_dir: Option<String>,
    #[serde(default)]
    pub is_video: bool,
    #[serde(default)]
    pub locale: Option<String>,
}

pub struct MediaSurface {
    /// Declared BEFORE `mpv` so the OpenGL render context is freed BEFORE `mpv_terminate_destroy`.
    #[cfg(target_os = "macos")]
    mac_video: Option<mac_gl::MacVideoRenderer>,
    mpv: MpvPlayer,
    locale: Locale,
    last_track_count: i64,
    cached_audio_tracks: Vec<SelectOption>,
    cached_sub_tracks: Vec<SelectOption>,
    /// Playback state remembered at `scrub_start` so dragging pauses audio silently and restores on release.
    scrub_was_playing: Option<bool>,
    /// Live target position displayed during an active scrub drag.
    scrub_preview_pos: Option<f64>,
    /// Short-lived target position lock after `scrub_end` so async seek never snaps back a frame.
    pending_seek_pos: Option<(f64, Instant)>,
}

impl MediaSurface {
    fn refresh_tracks(&mut self) {
        let count = self.mpv.get_property_i64("track-list/count").unwrap_or(0);
        if count == self.last_track_count && !self.cached_audio_tracks.is_empty() {
            return;
        }
        self.last_track_count = count;

        let off_label = tr(self.locale, "关闭", "關閉", "オフ", "Off").to_string();
        let mut audio = vec![SelectOption {
            value: "no".to_string(),
            label: off_label.clone(),
            icon: None,
        }];
        let mut subs = vec![SelectOption {
            value: "no".to_string(),
            label: off_label,
            icon: None,
        }];

        for i in 0..count.clamp(0, 64) {
            let Some(kind) = self
                .mpv
                .get_property_string(&format!("track-list/{i}/type"))
            else {
                continue;
            };
            let Some(id) = self.mpv.get_property_i64(&format!("track-list/{i}/id")) else {
                continue;
            };
            let lang = self
                .mpv
                .get_property_string(&format!("track-list/{i}/lang"))
                .filter(|s| !s.trim().is_empty());
            let title = self
                .mpv
                .get_property_string(&format!("track-list/{i}/title"))
                .filter(|s| !s.trim().is_empty());
            let codec = self
                .mpv
                .get_property_string(&format!("track-list/{i}/codec"))
                .filter(|s| !s.trim().is_empty())
                .map(|c| c.to_ascii_uppercase());

            let mut parts = vec![format!("#{id}")];
            if let Some(l) = lang {
                parts.push(l.to_ascii_uppercase());
            }
            if let Some(t) = title {
                parts.push(t);
            } else if let Some(c) = codec {
                parts.push(c);
            }
            let opt = SelectOption {
                value: id.to_string(),
                label: parts.join(" · "),
                icon: None,
            };

            if kind == "audio" {
                audio.push(opt);
            } else if kind == "sub" {
                subs.push(opt);
            }
        }

        self.cached_audio_tracks = audio;
        self.cached_sub_tracks = subs;
    }

    pub fn create(
        parent_handle: isize,
        width: u32,
        height: u32,
        scale_x100: u32,
        config_json: &str,
    ) -> Result<Self, String> {
        let cfg: SurfaceConfig = serde_json::from_str(config_json)
            .map_err(|e| format!("invalid surface config: {e}"))?;
        if cfg.path.trim().is_empty() {
            return Err("media path is empty".to_string());
        }
        let locale = cfg
            .locale
            .as_deref()
            .and_then(Locale::from_tag)
            .unwrap_or(Locale::En);

        let mpv = MpvPlayer::create(cfg.plugin_dir.as_deref())?;
        mpv.set_option_string("terminal", "no")?;
        mpv.set_option_string("osc", "no")?;
        mpv.set_option_string("osd-level", "0")?;
        mpv.set_option_string("input-default-bindings", "no")?;
        mpv.set_option_string("input-vo-keyboard", "no")?;
        mpv.set_option_string("ytdl", "no")?;
        mpv.set_option_string("keep-open", "yes")?;
        mpv.set_option_string("pause", "yes")?;
        mpv.set_option_string("sub-auto", "fuzzy")?;
        mpv.set_option_string("volume", "100")?;

        #[cfg(target_os = "windows")]
        {
            if cfg.is_video && parent_handle != 0 {
                mpv.set_option_i64("wid", parent_handle as i64)?;
                mpv.set_option_string("vo", "gpu")?;
                mpv.set_option_string("hwdec", "auto-safe")?;
            } else {
                mpv.set_option_string("vid", "no")?;
            }
            let _ = (width, height, scale_x100);
            mpv.initialize()?;
        }

        #[cfg(target_os = "macos")]
        let mac_video = {
            if cfg.is_video && parent_handle != 0 {
                mpv.set_option_string("vo", "libmpv")?;
                mpv.set_option_string("hwdec", "videotoolbox")?;
                mpv.initialize()?;
                Some(mac_gl::MacVideoRenderer::attach(
                    &mpv,
                    parent_handle,
                    width,
                    height,
                    scale_x100,
                )?)
            } else {
                mpv.set_option_string("vid", "no")?;
                mpv.initialize()?;
                None
            }
        };

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if cfg.is_video && parent_handle != 0 {
                mpv.set_option_i64("wid", parent_handle as i64)?;
                mpv.set_option_string("vo", "gpu")?;
            } else {
                mpv.set_option_string("vid", "no")?;
            }
            let _ = (width, height, scale_x100);
            mpv.initialize()?;
        }

        if !mpv.command(&["loadfile", &cfg.path]) {
            return Err("mpv loadfile failed".to_string());
        }

        Ok(Self {
            #[cfg(target_os = "macos")]
            mac_video,
            mpv,
            locale,
            last_track_count: -1,
            cached_audio_tracks: Vec::new(),
            cached_sub_tracks: Vec::new(),
            scrub_was_playing: None,
            scrub_preview_pos: None,
            pending_seek_pos: None,
        })
    }
}

impl NativeSurfaceInstance for MediaSurface {
    fn resize(&mut self, width: u32, height: u32, scale_x100: u32) {
        #[cfg(target_os = "macos")]
        if let Some(renderer) = &mut self.mac_video {
            renderer.resize(&self.mpv, width, height, scale_x100);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (width, height, scale_x100);
    }

    fn command(&mut self, cmd: &str, payload: Option<&str>) -> Result<(), String> {
        let parse_sec = |raw: Option<&str>| -> Result<f64, String> {
            let Some(sec) = raw.and_then(|s| s.parse::<f64>().ok()) else {
                return Err("invalid seek seconds".to_string());
            };
            if !sec.is_finite() {
                return Err("non-finite seek target".to_string());
            }
            Ok(sec.max(0.0))
        };

        let ok = match cmd {
            "toggle_pause" => {
                self.scrub_was_playing = None;
                self.scrub_preview_pos = None;
                self.pending_seek_pos = None;
                let paused = self.mpv.get_property_flag("pause").unwrap_or(true);
                if paused && self.mpv.get_property_flag("eof-reached").unwrap_or(false) {
                    let _ = self.mpv.command_async(&["seek", "0", "absolute+exact"]);
                }
                self.mpv.set_property_flag("pause", !paused)
            }
            "scrub_start" => {
                if self.scrub_was_playing.is_none() {
                    let was_playing = !self.mpv.get_property_flag("pause").unwrap_or(true);
                    self.scrub_was_playing = Some(was_playing);
                    if was_playing {
                        self.mpv.set_property_flag("pause", true)
                    } else {
                        true
                    }
                } else {
                    true
                }
            }
            "scrub" => {
                let sec = parse_sec(payload)?;
                self.scrub_preview_pos = Some(sec);
                let formatted = format!("{sec:.3}");
                self.mpv
                    .command_async(&["seek", &formatted, "absolute+keyframes"])
            }
            "scrub_end" => {
                let sec = parse_sec(payload)?;
                self.scrub_preview_pos = None;
                self.pending_seek_pos = Some((sec, Instant::now()));
                let formatted = format!("{sec:.3}");
                let seek_ok = self
                    .mpv
                    .command_async(&["seek", &formatted, "absolute+exact"]);
                if self.scrub_was_playing.take() == Some(true) {
                    let _ = self.mpv.set_property_flag("pause", false);
                }
                seek_ok
            }
            "seek" => {
                let sec = parse_sec(payload)?;
                self.pending_seek_pos = Some((sec, Instant::now()));
                let formatted = format!("{sec:.3}");
                self.mpv
                    .command_async(&["seek", &formatted, "absolute+exact"])
            }
            "set_volume" => {
                let Some(vol) = payload.and_then(|s| s.parse::<f64>().ok()) else {
                    return Err("invalid volume value".to_string());
                };
                let clamped = vol.clamp(0.0, 100.0);
                if clamped > 0.5 && self.mpv.get_property_flag("mute").unwrap_or(false) {
                    let _ = self.mpv.set_property_flag("mute", false);
                }
                self.mpv.set_property_f64("volume", clamped)
            }
            "toggle_mute" => {
                let muted = self.mpv.get_property_flag("mute").unwrap_or(false);
                self.mpv.set_property_flag("mute", !muted)
            }
            "set_speed" => {
                let Some(speed) = payload.and_then(|s| s.parse::<f64>().ok()) else {
                    return Err("invalid speed value".to_string());
                };
                self.mpv.set_property_f64("speed", speed.clamp(0.25, 4.0))
            }
            "toggle_loop" => {
                let is_loop = self
                    .mpv
                    .get_property_string("loop-file")
                    .is_some_and(|v| v == "inf" || v == "yes");
                self.mpv
                    .set_property_string("loop-file", if is_loop { "no" } else { "inf" })
            }
            "toggle_keepaspect" => {
                let keep = self.mpv.get_property_flag("keepaspect").unwrap_or(true);
                self.mpv.set_property_flag("keepaspect", !keep)
            }
            "set_aid" => {
                let val = payload.unwrap_or("no");
                self.mpv.set_property_string("aid", val)
            }
            "set_sid" => {
                let val = payload.unwrap_or("no");
                self.mpv.set_property_string("sid", val)
            }
            other => return Err(format!("unknown media command `{other}`")),
        };
        if ok {
            Ok(())
        } else {
            Err(format!("mpv command `{cmd}` failed"))
        }
    }

    fn poll(&mut self) -> Result<SurfaceStateSnapshot, String> {
        self.refresh_tracks();

        let raw_pos = self
            .mpv
            .get_property_f64("time-pos")
            .unwrap_or(0.0)
            .max(0.0);
        let pos = if let Some(scrub_pos) = self.scrub_preview_pos {
            scrub_pos
        } else if let Some((target, started_at)) = self.pending_seek_pos {
            if (raw_pos - target).abs() < 0.35 || started_at.elapsed() > Duration::from_millis(300)
            {
                self.pending_seek_pos = None;
                raw_pos
            } else {
                target
            }
        } else {
            raw_pos
        };
        let dur = self
            .mpv
            .get_property_f64("duration")
            .unwrap_or(0.0)
            .max(0.0);
        let raw_paused = self.mpv.get_property_flag("pause").unwrap_or(true);
        let displayed_paused = match self.scrub_was_playing {
            Some(was_playing) => !was_playing,
            None => raw_paused,
        };
        let muted = self.mpv.get_property_flag("mute").unwrap_or(false);
        let vol = self
            .mpv
            .get_property_f64("volume")
            .unwrap_or(100.0)
            .clamp(0.0, 100.0);
        let speed = self.mpv.get_property_f64("speed").unwrap_or(1.0);
        let loop_on = self
            .mpv
            .get_property_string("loop-file")
            .is_some_and(|v| v == "inf" || v == "yes");
        let keepaspect = self.mpv.get_property_flag("keepaspect").unwrap_or(true);
        let aid = self
            .mpv
            .get_property_string("aid")
            .unwrap_or_else(|| "no".to_string());
        let sid = self
            .mpv
            .get_property_string("sid")
            .unwrap_or_else(|| "no".to_string());

        let time_label = format!("{} / {}", format_duration(pos), format_duration(dur));

        let mut values: HashMap<String, Value> = HashMap::new();
        values.insert("position".to_string(), json!(pos));
        values.insert("duration".to_string(), json!(dur.max(1.0)));
        values.insert("time_label".to_string(), json!(time_label));
        values.insert("paused".to_string(), json!(displayed_paused));
        values.insert(
            "play_icon".to_string(),
            json!(if displayed_paused { "play" } else { "pause" }),
        );
        values.insert("muted".to_string(), json!(muted));
        values.insert(
            "mute_icon".to_string(),
            json!(if muted || vol <= 0.5 {
                "volume_muted"
            } else {
                "volume"
            }),
        );
        values.insert("volume".to_string(), json!(vol));
        values.insert("speed".to_string(), json!(snap_speed_value(speed)));
        values.insert("loop_on".to_string(), json!(loop_on));
        values.insert("keepaspect".to_string(), json!(!keepaspect));
        values.insert("aid".to_string(), json!(aid));
        values.insert("sid".to_string(), json!(sid));

        let mut options = HashMap::new();
        if !self.cached_audio_tracks.is_empty() {
            options.insert("audio_tracks".to_string(), self.cached_audio_tracks.clone());
        }
        if !self.cached_sub_tracks.is_empty() {
            options.insert("sub_tracks".to_string(), self.cached_sub_tracks.clone());
        }

        Ok(SurfaceStateSnapshot { values, options })
    }
}

fn snap_speed_value(speed: f64) -> &'static str {
    const SPEEDS: &[(f64, &str)] = &[
        (0.5, "0.5"),
        (0.75, "0.75"),
        (1.0, "1"),
        (1.25, "1.25"),
        (1.5, "1.5"),
        (2.0, "2"),
    ];
    SPEEDS
        .iter()
        .min_by(|a, b| (a.0 - speed).abs().total_cmp(&(b.0 - speed).abs()))
        .map(|s| s.1)
        .unwrap_or("1")
}

#[cfg(target_os = "macos")]
impl Drop for MediaSurface {
    fn drop(&mut self) {
        if let Some(renderer) = self.mac_video.take() {
            renderer.teardown(&self.mpv);
        }
    }
}

// ── macOS OpenGL (`NSOpenGLView` + `mpv_render_context` + GCD Main Queue) ───────────────────────

#[cfg(target_os = "macos")]
mod mac_gl {
    use std::{
        ffi::{c_char, c_int, c_void},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use crate::mpv_ffi::MpvPlayer;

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

    #[link(name = "OpenGL", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    unsafe extern "C" {
        static _dispatch_main_q: u8;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void),
        );
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    // RTLD_DEFAULT on macOS is `(void *)-2`.
    const RTLD_DEFAULT: *mut c_void = (-2isize) as *mut c_void;

    unsafe extern "C" fn gl_get_proc_address(
        _ctx: *mut c_void,
        name: *const c_char,
    ) -> *mut c_void {
        unsafe { dlsym(RTLD_DEFAULT, name) }
    }

    unsafe fn msg_ptr(obj: *mut c_void, sel: *const c_char) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel)) }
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

    unsafe fn msg_init_pf(obj: *mut c_void, attrs: *const u32) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *const u32) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe {
            f(
                obj,
                sel_registerName(c"initWithAttributes:".as_ptr()),
                attrs,
            )
        }
    }

    unsafe fn msg_init_gl_view(obj: *mut c_void, frame: CGRect, pf: *mut c_void) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, CGRect, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe {
            f(
                obj,
                sel_registerName(c"initWithFrame:pixelFormat:".as_ptr()),
                frame,
                pf,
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

    struct RenderShared {
        alive: AtomicBool,
        scheduled: AtomicBool,
        inner: Mutex<RenderInner>,
    }

    struct RenderInner {
        gl_view: *mut c_void,
        gl_ctx: *mut c_void,
        render_ctx: *mut c_void,
        render_fn: unsafe extern "C" fn(*mut c_void, *mut crate::mpv_ffi::MpvRenderParam) -> c_int,
        backing_w: i32,
        backing_h: i32,
    }

    // SAFETY: GL calls and NSOpenGLView mutations are strictly confined to the macOS main queue
    // via `dispatch_async_f(&_dispatch_main_q, ...)` or direct main-thread `resize`/`teardown`.
    unsafe impl Send for RenderInner {}

    unsafe extern "C" fn on_mpv_update(ctx: *mut c_void) {
        if ctx.is_null() {
            return;
        }
        let shared = unsafe { &*(ctx.cast::<RenderShared>()) };
        if !shared.alive.load(Ordering::Acquire) {
            return;
        }
        if shared.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        // Increment Arc refcount for the queued main-thread draw task.
        unsafe { Arc::increment_strong_count(ctx.cast::<RenderShared>()) };
        unsafe {
            dispatch_async_f(
                std::ptr::addr_of!(_dispatch_main_q).cast::<c_void>(),
                ctx,
                draw_frame_on_main,
            );
        }
    }

    unsafe extern "C" fn draw_frame_on_main(ctx: *mut c_void) {
        let shared = unsafe { Arc::from_raw(ctx.cast::<RenderShared>()) };
        shared.scheduled.store(false, Ordering::Release);
        if !shared.alive.load(Ordering::Acquire) {
            return;
        }
        if let Ok(inner) = shared.inner.lock() {
            if inner.render_ctx.is_null() || inner.gl_ctx.is_null() {
                return;
            }
            unsafe {
                msg_void(inner.gl_ctx, c"makeCurrentContext".as_ptr());
                let mut fbo = crate::mpv_ffi::MpvOpenGlFbo {
                    fbo: 0,
                    w: inner.backing_w.max(1),
                    h: inner.backing_h.max(1),
                    internal_format: 0,
                };
                let mut flip_y: c_int = 1;
                let mut params = [
                    crate::mpv_ffi::MpvRenderParam {
                        kind: crate::mpv_ffi::MPV_RENDER_PARAM_OPENGL_FBO,
                        data: (&mut fbo as *mut crate::mpv_ffi::MpvOpenGlFbo).cast::<c_void>(),
                    },
                    crate::mpv_ffi::MpvRenderParam {
                        kind: crate::mpv_ffi::MPV_RENDER_PARAM_FLIP_Y,
                        data: (&mut flip_y as *mut c_int).cast::<c_void>(),
                    },
                    crate::mpv_ffi::MpvRenderParam {
                        kind: 0,
                        data: std::ptr::null_mut(),
                    },
                ];
                let _ = (inner.render_fn)(inner.render_ctx, params.as_mut_ptr());
                msg_void(inner.gl_ctx, c"flushBuffer".as_ptr());
            }
        }
    }

    pub struct MacVideoRenderer {
        shared: Arc<RenderShared>,
    }

    impl MacVideoRenderer {
        pub fn attach(
            mpv: &MpvPlayer,
            parent_handle: isize,
            width: u32,
            height: u32,
            scale_x100: u32,
        ) -> Result<Self, String> {
            let parent_view = parent_handle as *mut c_void;
            if parent_view.is_null() {
                return Err("macOS parent NSView is null".to_string());
            }

            let pf_cls = unsafe { objc_getClass(c"NSOpenGLPixelFormat".as_ptr()) };
            let view_cls = unsafe { objc_getClass(c"NSOpenGLView".as_ptr()) };
            if pf_cls.is_null() || view_cls.is_null() {
                return Err("AppKit NSOpenGLView unavailable".to_string());
            }

            // NSOpenGLPFAOpenGLProfile(99) = 3.2 Core(0x3200), DoubleBuffer(5), Accelerated(73)
            let attrs: [u32; 5] = [99, 0x3200, 5, 73, 0];
            let pf_alloc = unsafe { msg_ptr(pf_cls, c"alloc".as_ptr()) };
            let pf = unsafe { msg_init_pf(pf_alloc, attrs.as_ptr()) };
            if pf.is_null() {
                return Err("NSOpenGLPixelFormat init failed".to_string());
            }

            let frame = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: f64::from(width.max(1)),
                    height: f64::from(height.max(1)),
                },
            };
            let v_alloc = unsafe { msg_ptr(view_cls, c"alloc".as_ptr()) };
            let gl_view = unsafe { msg_init_gl_view(v_alloc, frame, pf) };
            unsafe { msg_void(pf, c"release".as_ptr()) };
            if gl_view.is_null() {
                return Err("NSOpenGLView init failed".to_string());
            }

            unsafe {
                // NSViewWidthSizable (2) | NSViewHeightSizable (16) = 18
                msg_void_usize(gl_view, c"setAutoresizingMask:".as_ptr(), 18);
                msg_void_bool(
                    gl_view,
                    c"setWantsBestResolutionOpenGLSurface:".as_ptr(),
                    true,
                );
                msg_void_ptr(parent_view, c"addSubview:".as_ptr(), gl_view);
            }

            let gl_ctx = unsafe { msg_ptr(gl_view, c"openGLContext".as_ptr()) };
            if gl_ctx.is_null() {
                unsafe {
                    msg_void(gl_view, c"removeFromSuperview".as_ptr());
                    msg_void(gl_view, c"release".as_ptr());
                }
                return Err("NSOpenGLView openGLContext returned nil".to_string());
            }

            unsafe { msg_void(gl_ctx, c"makeCurrentContext".as_ptr()) };
            let render_ctx = match unsafe { mpv.create_opengl_render_context(gl_get_proc_address) }
            {
                Ok(rc) => rc,
                Err(err) => {
                    unsafe {
                        msg_void(gl_view, c"removeFromSuperview".as_ptr());
                        msg_void(gl_view, c"release".as_ptr());
                    }
                    return Err(err);
                }
            };

            let Some(render_fn) = mpv.render_fn() else {
                unsafe {
                    mpv.free_render_context(render_ctx);
                    msg_void(gl_view, c"removeFromSuperview".as_ptr());
                    msg_void(gl_view, c"release".as_ptr());
                }
                return Err("libmpv missing mpv_render_context_render".to_string());
            };

            let scale = f64::from(scale_x100.max(100)) / 100.0;
            let backing_w = (f64::from(width.max(1)) * scale).round() as i32;
            let backing_h = (f64::from(height.max(1)) * scale).round() as i32;

            let shared = Arc::new(RenderShared {
                alive: AtomicBool::new(true),
                scheduled: AtomicBool::new(false),
                inner: Mutex::new(RenderInner {
                    gl_view,
                    gl_ctx,
                    render_ctx,
                    render_fn,
                    backing_w,
                    backing_h,
                }),
            });

            let raw_ctx = Arc::as_ptr(&shared).cast_mut().cast::<c_void>();
            unsafe {
                mpv.set_render_update_callback(render_ctx, Some(on_mpv_update), raw_ctx);
            }

            Ok(Self { shared })
        }

        pub fn resize(&mut self, mpv: &MpvPlayer, width: u32, height: u32, scale_x100: u32) {
            let scale = f64::from(scale_x100.max(100)) / 100.0;
            let backing_w = (f64::from(width.max(1)) * scale).round() as i32;
            let backing_h = (f64::from(height.max(1)) * scale).round() as i32;
            if let Ok(mut inner) = self.shared.inner.lock() {
                inner.backing_w = backing_w;
                inner.backing_h = backing_h;
                if !inner.gl_view.is_null() {
                    let frame = CGRect {
                        origin: CGPoint { x: 0.0, y: 0.0 },
                        size: CGSize {
                            width: f64::from(width.max(1)),
                            height: f64::from(height.max(1)),
                        },
                    };
                    unsafe {
                        msg_set_frame(inner.gl_view, frame);
                        if !inner.gl_ctx.is_null() && !inner.render_ctx.is_null() {
                            msg_void(inner.gl_ctx, c"update".as_ptr());
                            msg_void(inner.gl_ctx, c"makeCurrentContext".as_ptr());
                            mpv.render_opengl(inner.render_ctx, backing_w, backing_h);
                            msg_void(inner.gl_ctx, c"flushBuffer".as_ptr());
                        }
                    }
                }
            }
        }

        pub fn teardown(self, mpv: &MpvPlayer) {
            self.shared.alive.store(false, Ordering::Release);
            if let Ok(mut inner) = self.shared.inner.lock() {
                if !inner.render_ctx.is_null() {
                    unsafe {
                        mpv.set_render_update_callback(
                            inner.render_ctx,
                            None,
                            std::ptr::null_mut(),
                        );
                        if !inner.gl_ctx.is_null() {
                            msg_void(inner.gl_ctx, c"makeCurrentContext".as_ptr());
                        }
                        mpv.free_render_context(inner.render_ctx);
                    }
                    inner.render_ctx = std::ptr::null_mut();
                }
                if !inner.gl_view.is_null() {
                    unsafe {
                        msg_void(inner.gl_view, c"removeFromSuperview".as_ptr());
                        msg_void(inner.gl_view, c"release".as_ptr());
                    }
                    inner.gl_view = std::ptr::null_mut();
                }
                inner.gl_ctx = std::ptr::null_mut();
            }
        }
    }
}
