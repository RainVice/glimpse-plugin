mod decoder;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.audio",
    decoder::AudioSession,
    decoder::open_audio,
    decoder::dispatch_audio
);
