mod mpv_ffi;
mod surface;
mod tags;
mod view;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.media",
    view::MediaSession,
    view::open_media,
    view::dispatch_media
);

glimpse_plugin_sdk::export_native_surface!(surface::MediaSurface, surface::MediaSurface::create);

#[cfg(test)]
mod tests {
    use std::{fs::File, io::Write};

    use glimpse_plugin_sdk::{
        CancelToken, FileProbe, GLIMPSE_SURFACE_ABI_VERSION, HeaderItem, HostBridge, RenderContext,
        UiNode, WebFrameSource,
    };

    use crate::{
        surface::MediaSurface,
        tags::WAVEFORM_BARS,
        view::{MediaSession, open_media},
    };

    fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn opens_synthetic_mp4_with_native_surface_controls_and_webframe_fallback() {
        let dir = std::env::temp_dir().join(format!("glimpse-media-vid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");

        let ftyp = mp4_box(b"ftyp", b"isom\0\0\x02\0isommp41");
        let mut mvhd_payload = vec![0u8; 24];
        mvhd_payload[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd_payload[16..20].copy_from_slice(&5000u32.to_be_bytes());
        let mvhd = mp4_box(b"mvhd", &mvhd_payload);

        let mut tkhd_payload = vec![0u8; 84];
        tkhd_payload[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd_payload[80..84].copy_from_slice(&(1080u32 << 16).to_be_bytes());
        let tkhd = mp4_box(b"tkhd", &tkhd_payload);
        let trak = mp4_box(b"trak", &tkhd);

        let mut moov_payload = Vec::new();
        moov_payload.extend_from_slice(&mvhd);
        moov_payload.extend_from_slice(&trak);
        let moov = mp4_box(b"moov", &moov_payload);

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&moov);
        std::fs::write(&path, mp4).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let ctx = RenderContext::default().with_plugin_dir("/tmp/mock-plugin");
        let view = open_media(
            &probe,
            &MediaSession::default(),
            &ctx,
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();

        assert_eq!(view.plugin_id, "dev.glimpse.media");
        assert!(
            view.subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1920 × 1080")
        );
        assert!(
            view.header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Select { id, .. } if id == "media-aid"))
        );
        assert!(
            view.header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Select { id, .. } if id == "media-sid"))
        );

        let has_surface_with_fallback = view.body.find_map(&mut |n| match n {
            UiNode::NativeSurface {
                id,
                visible: true,
                dark_backdrop: true,
                fallback: Some(fb),
                config_json,
                ..
            } if id == "media"
                && config_json.contains("/tmp/mock-plugin")
                && matches!(
                    fb.as_ref(),
                    UiNode::WebFrame {
                        source: WebFrameSource::Html { .. },
                        ..
                    }
                ) =>
            {
                Some(true)
            }
            _ => None,
        });
        assert_eq!(has_surface_with_fallback, Some(true));

        let has_seek_slider = view.body.find_map(&mut |n| match n {
            UiNode::Slider {
                id,
                step: None,
                binding: Some(b),
                on_drag_start: Some(_),
                on_commit: Some(_),
                ..
            } if id == "media-seek" && b.value_key == "position" => Some(true),
            _ => None,
        });
        assert_eq!(has_seek_slider, Some(true));

        // Default paused on preview -> initial button icon must be Play; skip buttons removed.
        let play_starts_paused = view.body.find_map(&mut |n| match n {
            UiNode::Button {
                id,
                icon: Some(glimpse_plugin_sdk::IconToken::Play),
                ..
            } if id == "media-play" => Some(true),
            _ => None,
        });
        assert_eq!(play_starts_paused, Some(true));
        let has_skip_btns = view.body.find_map(&mut |n| match n {
            UiNode::Button { id, .. } if id == "media-back" || id == "media-fwd" => Some(true),
            _ => None,
        });
        assert_eq!(has_skip_btns, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opens_synthetic_wav_with_headless_surface_album_card_and_waveform() {
        let path =
            std::env::temp_dir().join(format!("glimpse-media-aud-{}.wav", std::process::id()));
        let sample_rate: u32 = 8000;
        let samples = 4000usize;
        let data_bytes = (samples * 2) as u32;

        let mut f = File::create(&path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&sample_rate.to_le_bytes()).unwrap();
        f.write_all(&(sample_rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_bytes.to_le_bytes()).unwrap();
        for i in 0..samples {
            let v: i16 = if (i / 100) % 2 == 0 { 16000 } else { -16000 };
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        drop(f);

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_media(
            &probe,
            &MediaSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();

        assert!(view.subtitle.as_deref().unwrap_or("").contains("8.0 kHz"));
        let has_headless_surface = view.body.find_map(&mut |n| match n {
            UiNode::NativeSurface {
                id, visible: false, ..
            } if id == "media" => Some(true),
            _ => None,
        });
        assert_eq!(has_headless_surface, Some(true));

        let has_waveform = view.body.find_map(&mut |n| match n {
            UiNode::VectorCanvas { shapes, .. } if shapes.len() == WAVEFORM_BARS => Some(true),
            _ => None,
        });
        assert_eq!(has_waveform, Some(true));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn exports_surface_abi_v1_and_handles_invalid_config_safely() {
        assert_eq!(
            crate::glimpse_surface_abi_version(),
            GLIMPSE_SURFACE_ABI_VERSION
        );
        let err = MediaSurface::create(0, 640, 360, 100, "not-json");
        assert!(err.is_err());
        let empty = MediaSurface::create(0, 640, 360, 100, r#"{"path":"","is_video":false}"#);
        assert!(empty.is_err());
    }
}
