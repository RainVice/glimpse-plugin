mod decoder;

use decoder::{HtmlSession, open_html};
use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HostBridge, PluginRequest, PluginResponse, export_native_plugin,
};

fn handle(req: PluginRequest, host: &HostBridge<'_>) -> PluginResponse {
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
            match open_html(
                &probe,
                &HtmlSession::default(),
                &context,
                host,
                &CancelToken::new(),
            ) {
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
            let mut session: HtmlSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "mode" => {
                    if let Some(m) = payload {
                        session.mode = m;
                    }
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown html event `{other}`"),
                    };
                }
            }

            match open_html(&probe, &session, &context, host, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.html does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
