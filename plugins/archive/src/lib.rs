mod decoder;

use decoder::{ArchiveDecoder, extract_archive_entry_to_temp};
use glimpse_plugin_sdk::{
    PluginRequest, PluginResponse, dispatch_decoder_request, export_native_plugin,
};

fn handle(req: PluginRequest) -> PluginResponse {
    match req {
        PluginRequest::ExtractEntry {
            archive_path,
            entry_path,
        } => match extract_archive_entry_to_temp(&archive_path, &entry_path) {
            Ok(temp_path) => PluginResponse::ExtractedFile { temp_path },
            Err(err) => PluginResponse::Error {
                message: err.to_string(),
            },
        },
        other => dispatch_decoder_request(&ArchiveDecoder, other),
    }
}

export_native_plugin!(handle);
