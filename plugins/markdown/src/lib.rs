mod decoder;

use decoder::{MarkdownSession, open_markdown};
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
            match open_markdown(
                &probe,
                &MarkdownSession::default(),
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
            let mut session: MarkdownSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "mode" => {
                    if let Some(m) = payload {
                        session.mode = m;
                    }
                }
                "toggle_mermaid" => {
                    if let Some(idx) = payload.as_deref().and_then(|s| s.parse::<usize>().ok()) {
                        if let Some(pos) =
                            session.mermaid_source_blocks.iter().position(|&x| x == idx)
                        {
                            session.mermaid_source_blocks.remove(pos);
                        } else {
                            session.mermaid_source_blocks.push(idx);
                        }
                    }
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown markdown event `{other}`"),
                    };
                }
            }

            match open_markdown(&probe, &session, &context, host, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.markdown does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
