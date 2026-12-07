mod converters;
mod decoder;
mod parser;

use anyhow::{Result, bail};
use decoder::{MarkdownSession, open_markdown};
use glimpse_plugin_common::{DispatchOutcome, export_stateful_plugin};
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, RenderContext};

fn dispatch(
    _probe: &FileProbe,
    session: &mut MarkdownSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "mode" => {
            if let Some(m) = payload {
                session.mode = m.to_string();
            }
            Ok(DispatchOutcome::Render)
        }
        "toggle_mermaid" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                if let Some(pos) = session.mermaid_source_blocks.iter().position(|&x| x == idx) {
                    session.mermaid_source_blocks.remove(pos);
                } else {
                    session.mermaid_source_blocks.push(idx);
                }
            }
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown markdown event `{other}`"),
    }
}

export_stateful_plugin!(
    "dev.glimpse.markdown",
    MarkdownSession,
    open_markdown,
    dispatch
);
