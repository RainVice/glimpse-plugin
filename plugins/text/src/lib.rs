mod decoder;

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, PluginView, RenderContext};

fn open(
    probe: &FileProbe,
    ctx: &RenderContext,
    host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let dec = decoder::TextDecoder::default();
    if !dec.can_handle(probe) {
        bail!("not a text file: {}", probe.file_name);
    }
    dec.open(probe, ctx, host, cancel)
}

glimpse_plugin_common::export_open_plugin!("dev.glimpse.text", open);
