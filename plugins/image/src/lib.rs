mod decoder;

use decoder::{ImageSession, open_image};
use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HostBridge, PluginRequest, PluginResponse, export_native_plugin,
};

fn handle(req: PluginRequest, _host: &HostBridge<'_>) -> PluginResponse {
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
            match open_image(
                &probe,
                &ImageSession::default(),
                &context,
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
            context,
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
            let mut session: ImageSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "rotate_cw" => {
                    session.quarters = (session.quarters + 1) % 4;
                }
                "toggle_checkerboard" => {
                    session.checkerboard = !session.checkerboard;
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown image event `{other}`"),
                    };
                }
            }

            match open_image(&probe, &session, &context, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.image does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
