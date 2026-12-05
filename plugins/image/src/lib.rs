mod decoder;
mod extras;

use anyhow::{Result, bail};
use glimpse_plugin_common::DispatchOutcome;
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, RenderContext};

fn dispatch_image(
    _probe: &FileProbe,
    session: &mut decoder::ImageSession,
    event_id: &str,
    _payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "rotate_cw" => session.quarters = (session.quarters + 1) % 4,
        "toggle_checkerboard" => session.checkerboard = !session.checkerboard,
        other => bail!("unknown image event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
}

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.image",
    decoder::ImageSession,
    decoder::open_image,
    dispatch_image
);
