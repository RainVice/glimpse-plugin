mod decoder;
mod dom;
mod mhtml;
mod shortcuts;

use anyhow::{Result, bail};
use glimpse_plugin_common::DispatchOutcome;
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, RenderContext};

fn dispatch_html(
    _probe: &FileProbe,
    session: &mut decoder::HtmlSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    if event_id == "mode" {
        if let Some(m) = payload {
            let normalized = match m {
                "webview" => "webview",
                "source" => "source",
                _ => "fast",
            };
            session.mode = Some(normalized.to_string());
        }
        return Ok(DispatchOutcome::Render);
    }
    bail!("unknown html event `{event_id}`")
}

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.html",
    decoder::HtmlSession,
    decoder::open_html,
    dispatch_html
);
