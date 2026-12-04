mod decoder;

use decoder::{PdfSession, open_pdf};
use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HostBridge, PluginRequest, PluginResponse, export_native_plugin,
};

fn handle(req: PluginRequest, _host: &HostBridge<'_>) -> PluginResponse {
    let locale = req.locale();
    match req {
        PluginRequest::Open { path, .. } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            match open_pdf(&probe, &PdfSession::default(), locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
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
            ..
        } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            let mut session: PdfSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "nav_tab" => {
                    if let Some(tab) = payload {
                        session.nav_tab = tab;
                    }
                }
                "zoom_in" => {
                    session.zoom_pct = (session.zoom_pct + 20).min(240);
                }
                "zoom_out" => {
                    session.zoom_pct = session.zoom_pct.saturating_sub(20).max(50);
                }
                "zoom_reset" => {
                    session.zoom_pct = 100;
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown pdf event `{other}`"),
                    };
                }
            }

            match open_pdf(&probe, &session, locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.pdf does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
