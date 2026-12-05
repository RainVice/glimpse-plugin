mod decoder;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.folder",
    decoder::FolderSession,
    decoder::open_folder,
    decoder::dispatch_folder
);
