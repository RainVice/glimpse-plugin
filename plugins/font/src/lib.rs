mod decoder;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.font",
    decoder::FontSession,
    decoder::open_font,
    decoder::dispatch_font
);
