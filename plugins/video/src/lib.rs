use anyhow::{Result, bail};
use glimpse_plugin_common::{
    export_open_plugin, locale_of,
    media_meta::{format_duration, media_meta_to_inspector_section, probe_media_meta},
    tr,
    webview::{MediaPlayerKind, MediaPlayerMeta, build_media_player_html},
};
use glimpse_plugin_sdk::{
    CancelToken, EventTarget, FileProbe, HeaderItem, HostBridge, HostEffect, IconToken, PluginView,
    RenderContext, StatusItem, UiNode, WebFrameSource, format_bytes,
};

const FRAME_ID: &str = "video-player";

pub fn open_video(
    probe: &FileProbe,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("video plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("video open cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("video");
    let meta = probe_media_meta(&probe.path);

    let container = meta
        .as_ref()
        .map(|m| m.container.clone())
        .unwrap_or_else(|| ext.to_ascii_uppercase());

    let resolution = meta
        .as_ref()
        .and_then(|m| Some((m.width?, m.height?)))
        .map(|(w, h)| format!("{w} × {h}"));

    let codec_badge = meta.as_ref().and_then(|m| {
        let mut parts = Vec::new();
        if let Some(vc) = &m.video_codec {
            parts.push(vc.clone());
        } else {
            parts.push(m.container.clone());
        }
        if let Some((w, h)) = m.width.zip(m.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(fps) = m.fps {
            parts.push(format!("{fps:.2} fps"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    });

    let mut sub_parts = vec![container.clone()];
    if let Some(res) = &resolution {
        sub_parts.push(res.clone());
    }
    if let Some(dur) = meta.as_ref().and_then(|m| m.duration_secs) {
        sub_parts.push(format_duration(dur));
    }
    if let Some(br) = meta.as_ref().and_then(|m| m.bitrate_kbps) {
        sub_parts.push(format!("{br} kbps"));
    }
    sub_parts.push(format_bytes(probe.file_size));
    let subtitle = sub_parts.join(" · ");

    let player_meta = MediaPlayerMeta {
        title: probe.file_name.clone(),
        subtitle: subtitle.clone(),
        artist: None,
        album: None,
        codec_badge,
        duration_secs: meta.as_ref().and_then(|m| m.duration_secs),
    };

    let html = build_media_player_html(
        MediaPlayerKind::Video,
        ctx.dark_mode,
        locale,
        &player_meta,
        None,
    );

    let body = UiNode::WebFrame {
        id: FRAME_ID.to_string(),
        source: WebFrameSource::Html { html },
        checkerboard_bg: false,
        wait_ipc_ready: true,
    };

    let mut view = PluginView::new("dev.glimpse.video", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Eye);
    view.subtitle = Some(subtitle);

    let web_eval = |js: &str| {
        EventTarget::host(HostEffect::WebEval {
            frame_id: FRAME_ID.to_string(),
            script: js.to_string(),
        })
    };

    view.header_items.push(HeaderItem::Button {
        id: "vid-loop".to_string(),
        icon: Some(IconToken::Refresh),
        label: Some(tr(locale, "循环", "循環", "ループ", "Loop").to_string()),
        tooltip: Some(
            tr(
                locale,
                "切换循环播放 (L)",
                "切換循環播放 (L)",
                "ループ再生を切替 (L)",
                "Toggle loop playback (L)",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        action: web_eval("window.__glimpsePlayer && window.__glimpsePlayer.toggleLoop()"),
    });
    view.header_items.push(HeaderItem::Button {
        id: "vid-mute".to_string(),
        icon: Some(IconToken::Music),
        label: Some(tr(locale, "静音", "靜音", "ミュート", "Mute").to_string()),
        tooltip: Some(
            tr(
                locale,
                "切换静音 (M)",
                "切換靜音 (M)",
                "ミュート切替 (M)",
                "Toggle mute (M)",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        action: web_eval("window.__glimpsePlayer && window.__glimpsePlayer.toggleMute()"),
    });
    view.header_items.push(HeaderItem::Button {
        id: "vid-rate".to_string(),
        icon: Some(IconToken::Sparkles),
        label: Some(tr(locale, "倍速", "倍速", "速度", "Speed").to_string()),
        tooltip: Some(
            tr(
                locale,
                "循环切换播放倍速 (0.5x ~ 2.0x)",
                "循環切換播放倍速 (0.5x ~ 2.0x)",
                "再生速度を切替 (0.5x ~ 2.0x)",
                "Cycle playback speed (0.5x – 2.0x)",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        action: web_eval("window.__glimpsePlayer && window.__glimpsePlayer.cycleRate()"),
    });
    view.header_items.push(HeaderItem::Button {
        id: "vid-fit".to_string(),
        icon: Some(IconToken::Maximize),
        label: None,
        tooltip: Some(
            tr(
                locale,
                "切换适应窗口 / 裁切填满",
                "切換適應視窗 / 裁切填滿",
                "ウィンドウに合わせる / 画面いっぱいに表示",
                "Toggle contain / cover fit",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        action: web_eval("window.__glimpsePlayer && window.__glimpsePlayer.toggleFit()"),
    });

    let mut st_fmt = StatusItem::left("vid-fmt", container);
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if let Some(res) = resolution {
        let mut st_res = StatusItem::left("vid-res", res);
        st_res.priority = 20;
        view.status_items.push(st_res);
    }
    if let Some(dur) = meta.as_ref().and_then(|m| m.duration_secs) {
        let mut st_dur = StatusItem::left("vid-dur", format_duration(dur));
        st_dur.priority = 30;
        view.status_items.push(st_dur);
    }
    let mut st_sz = StatusItem::right("vid-size", format_bytes(probe.file_size));
    st_sz.priority = 40;
    view.status_items.push(st_sz);

    if let Some(m) = &meta {
        view.inspector_sections
            .push(media_meta_to_inspector_section(m, locale));
    }

    Ok(view)
}

export_open_plugin!("dev.glimpse.video", open_video);

#[cfg(test)]
mod tests {
    use super::*;

    fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn opens_synthetic_mp4_with_webframe_and_inspector_metadata() {
        let dir = std::env::temp_dir().join(format!("glimpse-video-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");

        // Build valid minimal MP4 ftyp + moov(mvhd + trak(tkhd))
        let ftyp = box_bytes(b"ftyp", b"isom\0\0\x02\0isommp41");
        let mut mvhd_payload = vec![0u8; 24];
        mvhd_payload[12..16].copy_from_slice(&1000u32.to_be_bytes()); // timescale = 1000
        mvhd_payload[16..20].copy_from_slice(&5000u32.to_be_bytes()); // duration = 5s
        let mvhd = box_bytes(b"mvhd", &mvhd_payload);

        let mut tkhd_payload = vec![0u8; 84];
        tkhd_payload[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd_payload[80..84].copy_from_slice(&(1080u32 << 16).to_be_bytes());
        let tkhd = box_bytes(b"tkhd", &tkhd_payload);
        let trak = box_bytes(b"trak", &tkhd);

        let mut moov_payload = Vec::new();
        moov_payload.extend_from_slice(&mvhd);
        moov_payload.extend_from_slice(&trak);
        let moov = box_bytes(b"moov", &moov_payload);

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&moov);
        std::fs::write(&path, mp4).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_video(
            &probe,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(view.body, UiNode::WebFrame { .. }));
        assert!(view.subtitle.as_deref().unwrap_or("").contains("1920"));
        assert!(view.subtitle.as_deref().unwrap_or("").contains("0:05"));
        assert!(!view.inspector_sections.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
