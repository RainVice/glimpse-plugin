mod decoder;

use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HostBridge, PluginRequest, PluginResponse, export_native_plugin,
};

fn handle_request(req: PluginRequest, _host: &HostBridge<'_>) -> PluginResponse {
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
            if !probe.is_dir {
                return PluginResponse::Error {
                    message: format!("not a directory: {}", probe.file_name),
                };
            }
            match decoder::open_folder(
                &probe,
                &decoder::FolderSession::default(),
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
            let mut session: decoder::FolderSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "sort" => {
                    if let Some(raw_col) = payload.as_deref().and_then(|s| s.parse::<usize>().ok())
                    {
                        let col = if session.selected_file.is_some() && raw_col == 1 {
                            2
                        } else {
                            raw_col
                        };
                        if session.sort_col == col {
                            session.sort_asc = !session.sort_asc;
                        } else {
                            session.sort_col = col;
                            session.sort_asc = true;
                        }
                    }
                }
                "cycle_sort" => {
                    // Cycle cleanly: Name ↑ -> Name ↓ -> Size ↓ -> Size ↑ -> Name ↑
                    let (next_col, next_asc) = match (session.sort_col, session.sort_asc) {
                        (0, true) => (0, false),
                        (0, false) => (2, false),
                        (2, false) => (2, true),
                        _ => (0, true),
                    };
                    session.sort_col = next_col;
                    session.sort_asc = next_asc;
                }
                "toggle_dir" => {
                    if let Some(dir_path) = payload {
                        if let Some(pos) = session.expanded_dirs.iter().position(|d| d == &dir_path)
                        {
                            session.expanded_dirs.remove(pos);
                        } else {
                            session.expanded_dirs.push(dir_path);
                        }
                    }
                }
                "select_file" => {
                    session.selected_file = payload;
                }
                "close_preview" => {
                    session.selected_file = None;
                }
                "collapse_all" => {
                    session.expanded_dirs.clear();
                }
                "refresh" => {}
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown folder event `{other}`"),
                    };
                }
            }

            match decoder::open_folder(&probe, &session, locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.folder does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle_request);
