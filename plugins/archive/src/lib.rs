mod decoder;

use decoder::{ArchiveSession, extract_archive_entry_to_temp, open_archive};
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
            match open_archive(
                &probe,
                &ArchiveSession::default(),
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
            let mut session: ArchiveSession = session_state
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            match event_id.as_str() {
                "toggle_dir" => {
                    if let Some(dir_key) = payload {
                        session.expand_all = false;
                        if let Some(pos) = session.expanded_dirs.iter().position(|d| d == &dir_key)
                        {
                            session.expanded_dirs.remove(pos);
                        } else {
                            session.expanded_dirs.push(dir_key);
                        }
                    }
                }
                "expand_all" => {
                    session.expand_all = true;
                    session.expanded_dirs.clear();
                }
                "collapse_all" => {
                    session.expand_all = false;
                    session.expanded_dirs.clear();
                }
                "preview_entry" => {
                    if let Some(entry_path) = payload {
                        match extract_archive_entry_to_temp(&path, &entry_path) {
                            Ok(temp_path) => {
                                session.selected_entry = Some(entry_path);
                                session.extracted_temp =
                                    Some(temp_path.to_string_lossy().into_owned());
                            }
                            Err(err) => {
                                return PluginResponse::Error {
                                    message: err.to_string(),
                                };
                            }
                        }
                    }
                }
                "close_preview" => {
                    session.selected_entry = None;
                    session.extracted_temp = None;
                }
                other => {
                    return PluginResponse::Error {
                        message: format!("unknown archive event `{other}`"),
                    };
                }
            }

            match open_archive(&probe, &session, locale, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        PluginRequest::InvokeCapability { capability, .. } => PluginResponse::Error {
            message: format!("dev.glimpse.archive does not provide capability `{capability}`"),
        },
    }
}

export_native_plugin!(handle);
