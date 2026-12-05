mod decoder;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.table",
    decoder::TableSession,
    decoder::open_table,
    decoder::dispatch_table
);
