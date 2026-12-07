//! Shared anti-redundancy foundation for all Glimpse official native plugins.
//!
//! Centralizes FFI request dispatching macros, 4-locale UI strings, bounded I/O,
//! automatic text decoding, Zip-Bomb-safe ZIP reading, common GPUI widgets,
//! unified WebView HTML/MediaPlayer shells, and pure-Rust media container probing.

pub mod html_util;
pub mod i18n;
pub mod io;
#[cfg(feature = "media-meta")]
pub mod media_meta;
pub mod richtext;
pub mod tree;
pub mod ui;
pub mod webview;
#[cfg(feature = "zip")]
pub mod zip_util;

pub use glimpse_plugin_sdk as sdk;
pub use i18n::{CommonKey, common_str, locale_of, tr};

use std::path::Path;

use anyhow::Result;
use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HighlightRequest, HighlightResponse, HostBridge, HostEffect,
    InspectorExtractRequest, InspectorExtractResponse, InspectorSection, PluginRequest,
    PluginResponse, PluginView, RenderContext, cap,
};
use serde::{Serialize, de::DeserializeOwned};

/// Maximum number of leading lines eagerly syntax-highlighted on initial view open.
/// Deeper lines are highlighted lazily per visible viewport slice by the host viewer.
pub const INITIAL_HIGHLIGHT_LINES: usize = 150;

/// Returns a zero-copy prefix slice covering at most `max_lines` lines of `content`.
/// Slicing before constructing [`HighlightRequest`] keeps IPC JSON payloads tiny (< 15 KB)
/// even for multi-megabyte HTML, JSON, or log files.
pub fn slice_first_lines(content: &str, max_lines: usize) -> &str {
    if max_lines == 0 || content.is_empty() {
        return "";
    }
    let bytes = content.as_bytes();
    let mut lines = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines += 1;
            if lines >= max_lines {
                return &content[..=idx];
            }
        }
    }
    content
}

/// Requests initial syntax highlighting for at most [`INITIAL_HIGHLIGHT_LINES`] lines
/// via `cap::TEXT_HIGHLIGHT`, pre-slicing the text before serialization so switching to
/// Source view or opening large files never stalls.
pub fn highlight_initial_lines(
    host: &HostBridge<'_>,
    content: &str,
    language_hint: Option<&str>,
    file_name: &str,
    dark_mode: bool,
) -> Option<HighlightResponse> {
    if content.is_empty() {
        return None;
    }
    let head = slice_first_lines(content, INITIAL_HIGHLIGHT_LINES);
    host.call_capability::<HighlightRequest, HighlightResponse>(
        cap::TEXT_HIGHLIGHT,
        &HighlightRequest {
            content: head.to_string(),
            language_hint: language_hint.map(ToString::to_string),
            file_name: file_name.to_string(),
            left_context: None,
            max_lines: Some(INITIAL_HIGHLIGHT_LINES),
            dark_mode,
        },
    )
    .ok()
    .flatten()
}

/// Return value from a stateful plugin's `Dispatch` handler.
pub enum DispatchOutcome {
    /// Re-render the view using the mutated session state and persist `session_state`.
    Render,
    /// Emit host effects directly without rebuilding the entire UI tree.
    Effects(Vec<HostEffect>),
    /// Return a custom pre-built view directly (session state is still persisted if unset).
    View(Box<PluginView>),
}

/// Standardized driver for stateless `preview.open` plugins.
pub fn handle_open_request<F>(
    plugin_id: &str,
    req: PluginRequest,
    host: &HostBridge<'_>,
    open_fn: F,
) -> PluginResponse
where
    F: FnOnce(&FileProbe, &RenderContext, &HostBridge<'_>, &CancelToken) -> Result<PluginView>,
{
    match req {
        PluginRequest::Open { path, context, .. } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            match open_fn(&probe, &context, host, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        _ => PluginResponse::Error {
            message: format!("{plugin_id} only handles Open requests"),
        },
    }
}

/// Standardized driver for stateful `preview.open` + `Dispatch` plugins.
///
/// Automatically deserializes `session_state` JSON into `S` (falling back to `S::default()`),
/// invokes `dispatch_fn` on `Dispatch`, and persists updated `session_state` back onto the
/// returned [`PluginView`] or [`PluginResponse::Effects`].
pub fn handle_stateful_request<S, FO, FD>(
    plugin_id: &str,
    req: PluginRequest,
    host: &HostBridge<'_>,
    render_fn: FO,
    dispatch_fn: FD,
) -> PluginResponse
where
    S: Default + Serialize + DeserializeOwned,
    FO: FnOnce(&FileProbe, &S, &RenderContext, &HostBridge<'_>, &CancelToken) -> Result<PluginView>,
    FD: FnOnce(
        &FileProbe,
        &mut S,
        &str,
        Option<&str>,
        &RenderContext,
        &HostBridge<'_>,
        &CancelToken,
    ) -> Result<DispatchOutcome>,
{
    match req {
        PluginRequest::Open { path, context, .. } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            let session = S::default();
            match render_fn(&probe, &session, &context, host, &CancelToken::new()) {
                Ok(mut view) => {
                    if view.session_state.is_none() {
                        view.session_state = serde_json::to_string(&session).ok();
                    }
                    PluginResponse::View {
                        view: Box::new(view),
                    }
                }
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::Dispatch {
            path,
            session_state,
            event_id,
            payload,
            context,
        } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            let mut session: S = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            let cancel = CancelToken::new();
            match dispatch_fn(
                &probe,
                &mut session,
                event_id.as_str(),
                payload.as_deref(),
                &context,
                host,
                &cancel,
            ) {
                Ok(DispatchOutcome::Render) => {
                    match render_fn(&probe, &session, &context, host, &cancel) {
                        Ok(mut view) => {
                            if view.session_state.is_none() {
                                view.session_state = serde_json::to_string(&session).ok();
                            }
                            PluginResponse::View {
                                view: Box::new(view),
                            }
                        }
                        Err(err) => PluginResponse::Error {
                            message: err.to_string(),
                        },
                    }
                }
                Ok(DispatchOutcome::Effects(effects)) => PluginResponse::Effects {
                    effects,
                    session_state: serde_json::to_string(&session).ok(),
                },
                Ok(DispatchOutcome::View(mut view)) => {
                    if view.session_state.is_none() {
                        view.session_state = serde_json::to_string(&session).ok();
                    }
                    PluginResponse::View { view }
                }
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("{plugin_id} does not provide capability `{capability}`"),
        },
    }
}

/// Standardized driver for pure `inspector.extract` capability plugins.
pub fn handle_inspector_request<F>(
    plugin_id: &str,
    req: PluginRequest,
    extract_fn: F,
) -> PluginResponse
where
    F: FnOnce(&Path, &RenderContext, &CancelToken) -> Result<Vec<InspectorSection>>,
{
    match req {
        PluginRequest::InvokeCapability {
            capability,
            payload,
            context,
        } if capability == cap::INSPECTOR_EXTRACT => {
            let parsed: InspectorExtractRequest = match serde_json::from_value(payload) {
                Ok(v) => v,
                Err(err) => {
                    return PluginResponse::Error {
                        message: format!("invalid inspector.extract payload: {err}"),
                    };
                }
            };
            match extract_fn(&parsed.path, &context, &CancelToken::new()) {
                Ok(sections) => match serde_json::to_value(InspectorExtractResponse { sections }) {
                    Ok(payload) => PluginResponse::Capability { payload },
                    Err(err) => PluginResponse::Error {
                        message: err.to_string(),
                    },
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("{plugin_id} does not provide capability `{capability}`"),
        },
        _ => PluginResponse::Error {
            message: format!("{plugin_id} only handles inspector.extract capability requests"),
        },
    }
}

/// Exports a stateless native `preview.open` plugin in 1 line.
#[macro_export]
macro_rules! export_open_plugin {
    ($plugin_id:expr, $open_fn:path) => {
        fn __glimpse_entry(
            req: $crate::sdk::PluginRequest,
            host: &$crate::sdk::HostBridge<'_>,
        ) -> $crate::sdk::PluginResponse {
            $crate::handle_open_request($plugin_id, req, host, $open_fn)
        }
        $crate::sdk::export_native_plugin!(__glimpse_entry);
    };
}

/// Exports a stateful native `preview.open` + `Dispatch` plugin in 1 line.
#[macro_export]
macro_rules! export_stateful_plugin {
    ($plugin_id:expr, $session_ty:ty, $render_fn:path, $dispatch_fn:path) => {
        fn __glimpse_entry(
            req: $crate::sdk::PluginRequest,
            host: &$crate::sdk::HostBridge<'_>,
        ) -> $crate::sdk::PluginResponse {
            $crate::handle_stateful_request::<$session_ty, _, _>(
                $plugin_id,
                req,
                host,
                $render_fn,
                $dispatch_fn,
            )
        }
        $crate::sdk::export_native_plugin!(__glimpse_entry);
    };
}

/// Exports a pure `inspector.extract` capability plugin in 1 line.
#[macro_export]
macro_rules! export_inspector_plugin {
    ($plugin_id:expr, $extract_fn:path) => {
        fn __glimpse_entry(
            req: $crate::sdk::PluginRequest,
            _host: &$crate::sdk::HostBridge<'_>,
        ) -> $crate::sdk::PluginResponse {
            $crate::handle_inspector_request($plugin_id, req, $extract_fn)
        }
        $crate::sdk::export_native_plugin!(__glimpse_entry);
    };
}

#[cfg(test)]
mod tests {
    use std::fs;

    use glimpse_plugin_sdk::{Locale, UiNode};

    use super::*;

    #[test]
    fn io_bounded_read_utf8_trim_and_natural_cmp() {
        let dir = std::env::temp_dir().join(format!("glimpse-common-io-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.txt");
        fs::write(&file, "你好世界abc").unwrap();

        let (bytes, trunc) = io::read_bounded(&file, 7, &CancelToken::new()).unwrap();
        assert!(trunc);
        assert_eq!(bytes.len(), 7);
        // "你好" is 6 bytes, 7th byte is the leading byte of '世' — must trim cleanly!
        let trimmed = io::trim_incomplete_utf8_tail(&bytes);
        assert_eq!(std::str::from_utf8(trimmed).unwrap(), "你好");

        assert_eq!(
            io::natural_cmp("page2.png", "page10.png"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            io::natural_cmp("ch01.jpg", "ch2.jpg"),
            std::cmp::Ordering::Less
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn webview_shell_and_media_player_include_ready_handshake_and_target_bridge() {
        let meta = webview::MediaPlayerMeta {
            title: "track.flac".into(),
            subtitle: "FLAC · 48.0 kHz".into(),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            codec_badge: Some("FLAC 24-bit".into()),
            duration_secs: Some(123.0),
        };
        let audio_html = webview::build_media_player_html(
            webview::MediaPlayerKind::Audio,
            true,
            Locale::ZhCn,
            &meta,
            None,
        );
        assert!(audio_html.contains("glimpse:ready"));
        assert!(audio_html.contains("__GLIMPSE_TARGET_URL__"));
        assert!(audio_html.contains("createAnalyser"));

        let video_html = webview::build_media_player_html(
            webview::MediaPlayerKind::Video,
            false,
            Locale::En,
            &meta,
            None,
        );
        assert!(video_html.contains("<video"));
        assert!(video_html.contains("__glimpsePlayer"));
    }

    #[test]
    fn base64_and_html_escape_work_accurately() {
        assert_eq!(ui::base64_encode(b"Glimpse"), "R2xpbXBzZQ==");
        assert_eq!(
            ui::html_escape("<a & \"b\">"),
            "&lt;a &amp; &quot;b&quot;&gt;"
        );
        assert_eq!(tr(Locale::ZhCn, "甲", "乙", "丙", "D"), "甲");
        assert_eq!(common_str(Locale::En, CommonKey::FileSize), "File Size");
    }

    #[test]
    fn stateful_driver_round_trips_session_state() {
        #[derive(Default, serde::Serialize, serde::Deserialize)]
        struct DemoSession {
            page: usize,
        }
        let dir = std::env::temp_dir().join(format!("glimpse-common-st-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("demo.txt");
        fs::write(&file, b"hello").unwrap();

        let render = |probe: &FileProbe,
                      s: &DemoSession,
                      _ctx: &RenderContext,
                      _host: &HostBridge<'_>,
                      _cancel: &CancelToken| {
            Ok(PluginView::new(
                "dev.test",
                format!("{}:{}", probe.file_name, s.page),
                UiNode::text("ok"),
            ))
        };
        let dispatch = |_probe: &FileProbe,
                        s: &mut DemoSession,
                        ev: &str,
                        payload: Option<&str>,
                        _ctx: &RenderContext,
                        _host: &HostBridge<'_>,
                        _cancel: &CancelToken| {
            if ev == "page" {
                s.page = payload.unwrap_or("0").parse().unwrap_or(0);
            }
            Ok(DispatchOutcome::Render)
        };

        let open_resp = handle_stateful_request::<DemoSession, _, _>(
            "dev.test",
            PluginRequest::Open {
                path: file.clone(),
                extension: Some("txt".into()),
                mime: None,
                is_dir: false,
                context: RenderContext::default(),
            },
            &HostBridge::noop(),
            render,
            dispatch,
        );
        let state = match open_resp {
            PluginResponse::View { view } => {
                assert_eq!(view.title, "demo.txt:0");
                view.session_state.unwrap()
            }
            other => panic!("expected View, got {other:?}"),
        };

        let disp_resp = handle_stateful_request::<DemoSession, _, _>(
            "dev.test",
            PluginRequest::Dispatch {
                path: file,
                session_state: Some(state),
                event_id: "page".into(),
                payload: Some("3".into()),
                context: RenderContext::default(),
            },
            &HostBridge::noop(),
            render,
            dispatch,
        );
        match disp_resp {
            PluginResponse::View { view } => assert_eq!(view.title, "demo.txt:3"),
            other => panic!("expected View, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slice_first_lines_caps_payload_without_breaking_utf8() {
        assert_eq!(slice_first_lines("", 150), "");
        assert_eq!(slice_first_lines("a\nb\nc", 0), "");
        assert_eq!(
            slice_first_lines("你好\n世界\n第三行\n第四行", 2),
            "你好\n世界\n"
        );
        assert_eq!(slice_first_lines("one\ntwo", 10), "one\ntwo");
        assert_eq!(slice_first_lines("r1\r\nr2\r\nr3", 2), "r1\r\nr2\r\n");
    }
}
