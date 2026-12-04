use glimpse_plugin_sdk::{
    Align, Direction, HostBridge, IconToken, InspectorField, InspectorSection, Justify,
    PluginRequest, PluginResponse, PluginView, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone,
    export_native_plugin,
};

fn handle(req: PluginRequest, _host: &HostBridge<'_>) -> PluginResponse {
    match req {
        PluginRequest::Open { path, .. } => {
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("example")
                .to_string();

            let body = UiNode::Stack {
                direction: Direction::Column,
                gap: 10.0,
                padding: 20.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: Some(520.0),
                children: vec![
                    UiNode::Text {
                        text: file_name.clone(),
                        size: TextSize::Lg,
                        weight: TextWeight::Semibold,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: true,
                        truncate: true,
                    },
                    UiNode::Text {
                        text: "Hello from a Glimpse v2 native C-ABI plugin!".into(),
                        size: TextSize::Sm,
                        weight: TextWeight::Normal,
                        tone: UiTone::Muted,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: false,
                    },
                ],
            };

            let mut view = PluginView::new("community.example-native", file_name, body);
            view.title_icon = Some(IconToken::File);
            view.subtitle = Some("Example Native Plugin".into());
            view.inspector_sections.push(InspectorSection {
                id: "example".into(),
                title: "Example".into(),
                priority: 20,
                fields: vec![InspectorField::kv("Path", path.display().to_string())],
            });

            PluginResponse::View {
                view: Box::new(view),
            }
        }
        _ => PluginResponse::Error {
            message: "unsupported request".into(),
        },
    }
}

export_native_plugin!(handle);
