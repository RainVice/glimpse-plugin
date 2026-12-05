mod decoder;
mod iso_asar;

use anyhow::{Result, bail};
use glimpse_plugin_common::DispatchOutcome;
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, RenderContext};

fn dispatch_archive(
    probe: &FileProbe,
    session: &mut decoder::ArchiveSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "toggle_dir" => {
            if let Some(dir_key) = payload {
                session.expand_all = false;
                if let Some(pos) = session.expanded_dirs.iter().position(|d| d == dir_key) {
                    session.expanded_dirs.remove(pos);
                } else {
                    session.expanded_dirs.push(dir_key.to_string());
                }
            }
        }
        "expand_all" => {
            session.expand_all = true;
            session.expanded_dirs.clear();
        }
        "collapse_all" => {
            session.expand_all = false;
            session.expanded_dirs.clear();
        }
        "filter" => {
            session.filter = payload.unwrap_or_default().to_string();
        }
        "preview_entry" => {
            if let Some(entry_path) = payload {
                let temp_path = decoder::extract_archive_entry_to_temp(&probe.path, entry_path)?;
                session.selected_entry = Some(entry_path.to_string());
                session.extracted_temp = Some(temp_path.to_string_lossy().into_owned());
            }
        }
        "close_preview" => {
            session.selected_entry = None;
            session.extracted_temp = None;
        }
        other => bail!("unknown archive event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
}

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.archive",
    decoder::ArchiveSession,
    decoder::open_archive,
    dispatch_archive
);
