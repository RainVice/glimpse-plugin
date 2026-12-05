use std::path::Path;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    export_inspector_plugin, locale_of,
    media_meta::{media_meta_to_inspector_section, probe_media_meta},
};
use glimpse_plugin_sdk::{CancelToken, InspectorSection, RenderContext};

pub fn extract_mediainfo(
    path: &Path,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<Vec<InspectorSection>> {
    if cancel.is_cancelled() {
        bail!("mediainfo extract cancelled");
    }
    let Some(meta) = probe_media_meta(path) else {
        return Ok(Vec::new());
    };
    let locale = locale_of(ctx);
    let mut section = media_meta_to_inspector_section(&meta, locale);
    section.id = "mediainfo-stream".to_string();
    section.priority = 35;
    Ok(vec![section])
}

export_inspector_plugin!("dev.glimpse.mediainfo", extract_mediainfo);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_png_and_handles_corrupt_files_without_panicking() {
        let dir = std::env::temp_dir().join(format!("glimpse-mi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Minimal valid PNG header with 320x240 RGBA
        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&320u32.to_be_bytes());
        png.extend_from_slice(&240u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        png.extend_from_slice(&[0u8; 4]);
        let png_path = dir.join("sample.png");
        std::fs::write(&png_path, png).unwrap();

        let sections =
            extract_mediainfo(&png_path, &RenderContext::default(), &CancelToken::new()).unwrap();
        assert_eq!(sections.len(), 1);
        assert!(sections[0].fields.iter().any(|f| matches!(
            f,
            glimpse_plugin_sdk::InspectorField::KeyValue { value, .. } if value.contains("320")
        )));

        // Corrupt file should gracefully yield empty vec
        let bad_path = dir.join("bad.mp4");
        std::fs::write(&bad_path, b"not a real video").unwrap();
        let empty =
            extract_mediainfo(&bad_path, &RenderContext::default(), &CancelToken::new()).unwrap();
        assert!(empty.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
