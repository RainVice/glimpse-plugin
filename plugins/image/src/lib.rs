mod decoder;

use decoder::{ImageDecoder, decode_rotated_image};
use glimpse_core::{CancelToken, FileProbe};
use glimpse_plugin_sdk::{
    PluginRequest, PluginResponse, dispatch_decoder_request, export_native_plugin,
};

fn handle(req: PluginRequest) -> PluginResponse {
    match req {
        PluginRequest::RunAction { action_id, path } => {
            let quarters = match action_id.as_str() {
                "rotate_90" => 1,
                "rotate_180" => 2,
                "rotate_270" => 3,
                "rotate_0" => 0,
                _ => {
                    return PluginResponse::Error {
                        message: format!("unknown image action: {action_id}"),
                    };
                }
            };
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            match decode_rotated_image(&probe, quarters, &CancelToken::new()) {
                Ok(doc) => PluginResponse::Document {
                    document: Box::new(doc),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        other => dispatch_decoder_request(&ImageDecoder, other),
    }
}

export_native_plugin!(handle);
