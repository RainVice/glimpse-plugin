mod decoder;

use glimpse_plugin_sdk::{
    CancelToken, FileProbe, HostBridge, PluginRequest, PluginResponse, export_native_plugin,
};

fn handle_request(req: PluginRequest, host: &HostBridge<'_>) -> PluginResponse {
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
            let decoder = decoder::TextDecoder::default();
            if !decoder.can_handle(&probe) {
                return PluginResponse::Error {
                    message: format!("not a text file: {}", probe.file_name),
                };
            }
            match decoder.open(&probe, &context, host, &CancelToken::new()) {
                Ok(view) => PluginResponse::View {
                    view: Box::new(view),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        _ => PluginResponse::Error {
            message: "dev.glimpse.text only handles Open requests".to_string(),
        },
    }
}

export_native_plugin!(handle_request);
