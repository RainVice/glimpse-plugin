mod decoder;

use decoder::{TableSession, open_table};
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
            match open_table(
                &probe,
                &TableSession::default(),
                locale,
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
            let mut session: TableSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "sheet" => {
                    if let Some(idx) = payload.as_deref().and_then(|s| s.parse::<usize>().ok()) {
                        session.active_sheet = idx;
                        session.sort_col = None;
                        session.sort_asc = true;
                    }
                }
                "sort" => {
                    if let Some(col) = payload.as_deref().and_then(|s| s.parse::<usize>().ok()) {
                        if session.sort_col == Some(col) {
                            session.sort_asc = !session.sort_asc;
                        } else {
                            session.sort_col = Some(col);
                            session.sort_asc = true;
                        }
                    }
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown table event `{other}`"),
                    };
                }
            }

            match open_table(&probe, &session, locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.table does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
