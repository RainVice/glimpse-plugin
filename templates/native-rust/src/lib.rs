use glimpse_plugin_sdk::{
    PluginRequest, PluginResponse, PreviewBody, PreviewDocument, PropertyItem,
    export_native_plugin,
};

fn handle(req: PluginRequest) -> PluginResponse {
    match req {
        PluginRequest::RenderFormat { path, .. } => {
            let file_name = std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&path)
                .to_string();

            PluginResponse::Document {
                document: Box::new(PreviewDocument {
                    title: file_name.clone(),
                    subtitle: Some("Example Native Plugin".into()),
                    decoder_id: "community.example-native".into(),
                    body: PreviewBody::PropertyCard {
                        heading: file_name,
                        summary: Some("Hello from a native Glimpse plugin!".into()),
                    },
                    properties: vec![PropertyItem::new("Path", path)],
                    actions: Vec::new(),
                }),
            }
        }
        _ => PluginResponse::Error {
            message: "unsupported request".into(),
        },
    }
}

export_native_plugin!(handle);
