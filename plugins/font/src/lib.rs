mod decoder;

use decoder::{FontSession, open_font};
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
            match open_font(&probe, &FontSession::default(), locale, &CancelToken::new()) {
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
            let mut session: FontSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "sample" => {
                    session.sample_text = payload.unwrap_or_default();
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown font event `{other}`"),
                    };
                }
            }

            match open_font(&probe, &session, locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.font does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
