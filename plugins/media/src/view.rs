//! 100% plugin-assembled GPUI view builder for unified video & audio playback.
//!
//! Uses only Glimpse's format-blind generic building blocks (`UiNode::NativeSurface`, `Slider`,
//! `Select`, `Button`, `DynamicText`, `MediaStage`, `VectorCanvas`, `HostEffect::SaveFile`, and
//! `WebFrame` automatic fallback) — zero video/audio UI code lives in the host binary.

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, locale_of,
    media_meta::{format_duration, media_meta_to_inspector_section, probe_media_meta},
    tr,
    ui::{data_uri, kv_section},
    webview::{MediaPlayerKind, MediaPlayerMeta, build_media_player_html},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, HeaderItem, HostBridge, HostEffect,
    IconToken, ImageFormatKind, Justify, Locale, MediaSource, PluginView, RenderContext,
    SaveSource, SegmentOption, SelectOption, StatusItem, SurfaceBinding, SurfaceStyle, TextSize,
    TextWeight, UiNode, UiTone, VectorShape, WebFrameSource, format_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::tags::{AudioTags, extract_audio_tags};

pub const SURFACE_ID: &str = "media";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSession {
    /// For audio files: `"player"` (libmpv + GPUI card/controls) or `"card"` (static info card).
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "player".to_string()
}

impl Default for MediaSession {
    fn default() -> Self {
        Self {
            mode: default_mode(),
        }
    }
}

pub fn is_audio_file(probe: &FileProbe) -> bool {
    if let Some(mime) = probe.mime.as_deref() {
        if mime.starts_with("audio/") {
            return true;
        }
        if mime.starts_with("video/") {
            return false;
        }
    }
    matches!(
        probe.extension.as_deref(),
        Some(
            "mp3"
                | "flac"
                | "wav"
                | "ogg"
                | "opus"
                | "aac"
                | "m4a"
                | "alac"
                | "wma"
                | "ape"
                | "aiff"
                | "aif"
                | "dsf"
                | "dff"
                | "mka"
                | "wv"
        )
    )
}

pub fn dispatch_media(
    _probe: &FileProbe,
    session: &mut MediaSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    if event_id == "mode"
        && let Some(m) = payload
    {
        session.mode = if m == "card" {
            "card".to_string()
        } else {
            "player".to_string()
        };
        return Ok(DispatchOutcome::Render);
    }
    bail!("unknown media event `{event_id}`")
}

pub fn open_media(
    probe: &FileProbe,
    session: &MediaSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("media plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("media open cancelled");
    }

    if is_audio_file(probe) {
        open_audio_view(probe, session, ctx)
    } else {
        open_video_view(probe, ctx)
    }
}

fn surface_cmd(command: &str, payload: Option<&str>) -> EventTarget {
    EventTarget::host(HostEffect::SurfaceCommand {
        surface_id: SURFACE_ID.to_string(),
        command: command.to_string(),
        payload: payload.map(str::to_string),
    })
}

fn bind_key(value_key: &str) -> SurfaceBinding {
    SurfaceBinding {
        surface_id: SURFACE_ID.to_string(),
        value_key: value_key.to_string(),
        max_key: None,
        options_key: None,
        icon_key: None,
    }
}

fn speed_options() -> Vec<SelectOption> {
    [
        ("0.5", "0.5x"),
        ("0.75", "0.75x"),
        ("1", "1.0x"),
        ("1.25", "1.25x"),
        ("1.5", "1.5x"),
        ("2", "2.0x"),
    ]
    .into_iter()
    .map(|(value, label)| SelectOption::new(value, label))
    .collect()
}

fn build_playback_control_bar(duration_hint: f64, locale: Locale) -> UiNode {
    let play_tip = tr(
        locale,
        "播放 / 暂停",
        "播放 / 暫停",
        "再生 / 一時停止",
        "Play / Pause",
    );
    let back_tip = tr(locale, "后退 10 秒", "後退 10 秒", "10秒戻る", "Back 10s");
    let fwd_tip = tr(
        locale,
        "快进 10 秒",
        "快轉 10 秒",
        "10秒進む",
        "Forward 10s",
    );
    let mute_tip = tr(locale, "静音", "靜音", "ミュート", "Mute");
    let loop_tip = tr(locale, "单曲循环", "單曲循環", "ループ再生", "Loop");

    let dur_max = duration_hint.max(1.0);
    let initial_time = if duration_hint > 0.0 {
        format!("00:00 / {}", format_duration(duration_hint))
    } else {
        "00:00 / 00:00".to_string()
    };

    let mut play_bind = bind_key("paused");
    play_bind.icon_key = Some("play_icon".to_string());

    let mut seek_bind = bind_key("position");
    seek_bind.max_key = Some("duration".to_string());

    let mut mute_bind = bind_key("muted");
    mute_bind.icon_key = Some("mute_icon".to_string());

    UiNode::Stack {
        direction: Direction::Row,
        gap: 8.0,
        padding: 10.0,
        align: Align::Center,
        justify: Justify::Between,
        surface: SurfaceStyle::PanelHeader,
        border: true,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            UiNode::Button {
                id: "media-play".to_string(),
                label: None,
                icon: Some(IconToken::Pause),
                custom_svg: None,
                tooltip: Some(play_tip.to_string()),
                primary: true,
                active: false,
                ghost: false,
                disabled: false,
                binding: Some(play_bind),
                action: surface_cmd("toggle_pause", None),
            },
            UiNode::Button {
                id: "media-back".to_string(),
                label: None,
                icon: Some(IconToken::SkipBack),
                custom_svg: None,
                tooltip: Some(back_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: None,
                action: surface_cmd("seek_rel", Some("-10")),
            },
            UiNode::Button {
                id: "media-fwd".to_string(),
                label: None,
                icon: Some(IconToken::SkipForward),
                custom_svg: None,
                tooltip: Some(fwd_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: None,
                action: surface_cmd("seek_rel", Some("10")),
            },
            UiNode::DynamicText {
                fallback: initial_time,
                binding: bind_key("time_label"),
                size: TextSize::Xs,
                weight: TextWeight::Medium,
                tone: UiTone::Muted,
                monospace: true,
                truncate: false,
            },
            UiNode::Slider {
                id: "media-seek".to_string(),
                value: 0.0,
                min: 0.0,
                max: dur_max,
                step: Some(0.5),
                width: None,
                disabled: false,
                binding: Some(seek_bind),
                on_change: surface_cmd("seek", None),
            },
            UiNode::Button {
                id: "media-mute".to_string(),
                label: None,
                icon: Some(IconToken::Volume),
                custom_svg: None,
                tooltip: Some(mute_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: Some(mute_bind),
                action: surface_cmd("toggle_mute", None),
            },
            UiNode::Slider {
                id: "media-vol".to_string(),
                value: 100.0,
                min: 0.0,
                max: 100.0,
                step: Some(1.0),
                width: Some(74.0),
                disabled: false,
                binding: Some(bind_key("volume")),
                on_change: surface_cmd("set_volume", None),
            },
            UiNode::Select {
                id: "media-speed".to_string(),
                icon: Some(IconToken::Sliders),
                selected: "1".to_string(),
                options: speed_options(),
                placeholder: None,
                width: Some(76.0),
                disabled: false,
                binding: Some(bind_key("speed")),
                on_change: surface_cmd("set_speed", None),
            },
            UiNode::Button {
                id: "media-loop".to_string(),
                label: None,
                icon: Some(IconToken::Repeat),
                custom_svg: None,
                tooltip: Some(loop_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: Some(bind_key("loop_on")),
                action: surface_cmd("toggle_loop", None),
            },
        ],
    }
}

fn open_video_view(probe: &FileProbe, ctx: &RenderContext) -> Result<PluginView> {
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
    let duration_secs = meta.as_ref().and_then(|m| m.duration_secs);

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
    if let Some(dur) = duration_secs {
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
        duration_secs,
    };
    let fallback_html = build_media_player_html(
        MediaPlayerKind::Video,
        ctx.dark_mode,
        locale,
        &player_meta,
        None,
    );
    let fallback_node = UiNode::WebFrame {
        id: "video-fallback".to_string(),
        source: WebFrameSource::Html {
            html: fallback_html,
        },
        checkerboard_bg: false,
        wait_ipc_ready: true,
    };

    let config_json = json!({
        "path": probe.path.to_string_lossy(),
        "plugin_dir": ctx.plugin_dir,
        "is_video": true,
        "locale": ctx.locale,
    })
    .to_string();

    let body = UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 0.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![
            UiNode::NativeSurface {
                id: SURFACE_ID.to_string(),
                plugin_path: None,
                config_json,
                visible: true,
                poll_ms: 100,
                fallback: Some(Box::new(fallback_node)),
            },
            build_playback_control_bar(duration_secs.unwrap_or(0.0), locale),
        ],
    };

    let mut view = PluginView::new("dev.glimpse.media", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Film);
    view.subtitle = Some(subtitle);

    let off_opt = vec![SelectOption::new(
        "no",
        tr(locale, "关闭", "關閉", "オフ", "Off"),
    )];
    let mut aid_bind = bind_key("aid");
    aid_bind.options_key = Some("audio_tracks".to_string());
    let mut sid_bind = bind_key("sid");
    sid_bind.options_key = Some("sub_tracks".to_string());

    view.header_items.push(HeaderItem::Select {
        id: "media-aid".to_string(),
        selected: "1".to_string(),
        options: off_opt.clone(),
        icon: Some(IconToken::Languages),
        placeholder: Some(tr(locale, "音轨", "音軌", "音声", "Audio").to_string()),
        tooltip: Some(
            tr(
                locale,
                "切换音轨",
                "切換音軌",
                "音声トラック",
                "Audio Track",
            )
            .to_string(),
        ),
        binding: Some(aid_bind),
        on_change: surface_cmd("set_aid", None),
    });
    view.header_items.push(HeaderItem::Select {
        id: "media-sid".to_string(),
        selected: "no".to_string(),
        options: off_opt,
        icon: Some(IconToken::Subtitles),
        placeholder: Some(tr(locale, "字幕", "字幕", "字幕", "Subs").to_string()),
        tooltip: Some(tr(locale, "切换字幕", "切換字幕", "字幕トラック", "Subtitles").to_string()),
        binding: Some(sid_bind),
        on_change: surface_cmd("set_sid", None),
    });
    view.header_items.push(HeaderItem::Button {
        id: "media-aspect".to_string(),
        icon: Some(IconToken::Maximize),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "切换等比适应 / 铺满画面",
                "切換等比適應 / 鋪滿畫面",
                "アスペクト比維持 / 画面に合わせる",
                "Toggle Keep Aspect / Fill",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        binding: Some(bind_key("keepaspect")),
        action: surface_cmd("toggle_keepaspect", None),
    });

    let mut st_fmt = StatusItem::left("media-fmt", container);
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if let Some(res) = resolution {
        let mut st_res = StatusItem::left("media-res", res);
        st_res.priority = 20;
        view.status_items.push(st_res);
    }
    if let Some(dur) = duration_secs {
        let mut st_dur = StatusItem::left("media-dur", format_duration(dur));
        st_dur.priority = 30;
        view.status_items.push(st_dur);
    }
    let mut st_sz = StatusItem::right("media-size", format_bytes(probe.file_size));
    st_sz.priority = 40;
    view.status_items.push(st_sz);

    if let Some(m) = &meta {
        view.inspector_sections
            .push(media_meta_to_inspector_section(m, locale));
    }

    Ok(view)
}

fn open_audio_view(
    probe: &FileProbe,
    session: &MediaSession,
    ctx: &RenderContext,
) -> Result<PluginView> {
    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("audio");
    let meta = probe_media_meta(&probe.path);
    let tags = extract_audio_tags(&probe.path, ext);

    let format_label = meta
        .as_ref()
        .map(|m| {
            m.audio_codec
                .as_deref()
                .map(|c| format!("{} ({c})", m.container))
                .unwrap_or_else(|| m.container.clone())
        })
        .unwrap_or_else(|| ext.to_ascii_uppercase());

    let display_title = tags
        .title
        .clone()
        .unwrap_or_else(|| probe.file_name.clone());

    let duration_secs = meta.as_ref().and_then(|m| m.duration_secs);
    let sample_rate = meta.as_ref().and_then(|m| m.sample_rate_hz);
    let channels = meta.as_ref().and_then(|m| m.channels);
    let bitrate_kbps = meta.as_ref().and_then(|m| m.bitrate_kbps);
    let bits_per_sample = meta.as_ref().and_then(|m| m.bits_per_sample);

    let mut parts = vec![format_label.clone()];
    if let Some(dur) = duration_secs {
        parts.push(format_duration(dur));
    }
    if let Some(sr) = sample_rate {
        parts.push(format!("{:.1} kHz", f64::from(sr) / 1000.0));
    }
    if let Some(br) = bitrate_kbps {
        parts.push(format!("{br} kbps"));
    }
    parts.push(format_bytes(probe.file_size));
    let subtitle_str = parts.join(" · ");

    let mut cover_blob: Option<(ImageFormatKind, Vec<u8>)> = None;
    let album_card = build_audio_card(
        &display_title,
        &format_label,
        duration_secs,
        sample_rate,
        channels,
        bitrate_kbps,
        &tags,
        locale,
        &mut cover_blob,
    );

    let body = if session.mode == "card" {
        album_card
    } else {
        let cover_uri = tags.cover_art.as_ref().map(|(fmt, bytes)| {
            let mime = match fmt {
                ImageFormatKind::Png => "image/png",
                ImageFormatKind::Webp => "image/webp",
                _ => "image/jpeg",
            };
            data_uri(mime, bytes)
        });
        let codec_badge = Some(match (sample_rate, bits_per_sample, bitrate_kbps) {
            (Some(sr), Some(bps), _) => {
                format!("{format_label} · {:.1} kHz · {bps}-bit", sr as f64 / 1000.0)
            }
            (Some(sr), None, Some(br)) => {
                format!("{format_label} · {:.1} kHz · {br} kbps", sr as f64 / 1000.0)
            }
            _ => format_label.clone(),
        });
        let player_meta = MediaPlayerMeta {
            title: display_title.clone(),
            subtitle: subtitle_str.clone(),
            artist: tags.artist.clone(),
            album: tags.album.clone(),
            codec_badge,
            duration_secs,
        };
        let fallback_html = build_media_player_html(
            MediaPlayerKind::Audio,
            ctx.dark_mode,
            locale,
            &player_meta,
            cover_uri.as_deref(),
        );
        let fallback_node = UiNode::WebFrame {
            id: "audio-fallback".to_string(),
            source: WebFrameSource::Html {
                html: fallback_html,
            },
            checkerboard_bg: false,
            wait_ipc_ready: true,
        };
        let config_json = json!({
            "path": probe.path.to_string_lossy(),
            "plugin_dir": ctx.plugin_dir,
            "is_video": false,
            "locale": ctx.locale,
        })
        .to_string();

        UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![
                UiNode::NativeSurface {
                    id: SURFACE_ID.to_string(),
                    plugin_path: None,
                    config_json,
                    visible: false,
                    poll_ms: 100,
                    fallback: Some(Box::new(fallback_node)),
                },
                album_card,
                build_playback_control_bar(duration_secs.unwrap_or(0.0), locale),
            ],
        }
    };

    let mut view = PluginView::new("dev.glimpse.media", display_title, body);
    view.title_icon = Some(IconToken::Music);
    view.subtitle = Some(subtitle_str);
    if let Some((fmt, bytes)) = cover_blob {
        view.blobs.insert("cover".to_string(), bytes);
        let cover_ext = match fmt {
            ImageFormatKind::Png => "png",
            ImageFormatKind::Webp => "webp",
            _ => "jpg",
        };
        let stem = probe
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("cover");
        view.header_items.push(HeaderItem::Button {
            id: "audio-save-cover".to_string(),
            icon: Some(IconToken::Download),
            custom_svg: None,
            label: Some(
                tr(locale, "保存封面", "儲存封面", "カバーを保存", "Save Cover").to_string(),
            ),
            tooltip: None,
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::SaveFile {
                suggested_name: format!("{stem}-cover.{cover_ext}"),
                source: SaveSource::Blob {
                    blob_id: "cover".to_string(),
                },
            }),
        });
    }

    view.header_items.push(HeaderItem::Segmented {
        id: "audio-mode".to_string(),
        selected: session.mode.clone(),
        options: vec![
            SegmentOption {
                value: "player".to_string(),
                icon: Some(IconToken::Music),
                label: tr(locale, "播放器", "播放器", "プレーヤー", "Player").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("mode", "player"),
            },
            SegmentOption {
                value: "card".to_string(),
                icon: Some(IconToken::Info),
                label: tr(locale, "信息卡", "資訊卡", "情報カード", "Card").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("mode", "card"),
            },
        ],
    });

    let mut fmt_st = StatusItem::left("media-fmt", format_label.clone());
    fmt_st.priority = 10;
    view.status_items.push(fmt_st);
    if let Some(dur) = duration_secs {
        let mut dur_st = StatusItem::left("media-dur", format_duration(dur));
        dur_st.priority = 20;
        view.status_items.push(dur_st);
    }

    let mut fields = vec![
        (common_str(locale, CommonKey::Format), format_label),
        (
            common_str(locale, CommonKey::FileSize),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(t) = tags.title {
        fields.push((tr(locale, "标题", "標題", "タイトル", "Title"), t));
    }
    if let Some(a) = tags.artist {
        fields.push((tr(locale, "艺术家", "演出者", "アーティスト", "Artist"), a));
    }
    if let Some(alb) = tags.album {
        fields.push((tr(locale, "专辑", "專輯", "アルバム", "Album"), alb));
    }
    if let Some(dur) = duration_secs {
        fields.push((
            common_str(locale, CommonKey::Duration),
            format_duration(dur),
        ));
    }
    if let Some(sr) = sample_rate {
        fields.push((
            common_str(locale, CommonKey::SampleRate),
            format!("{sr} Hz"),
        ));
    }
    if let Some(ch) = channels {
        let ch_label = match ch {
            1 => tr(
                locale,
                "单声道 (1ch)",
                "單聲道 (1ch)",
                "モノラル (1ch)",
                "Mono (1ch)",
            )
            .to_string(),
            2 => tr(
                locale,
                "立体声 (2ch)",
                "立體聲 (2ch)",
                "ステレオ (2ch)",
                "Stereo (2ch)",
            )
            .to_string(),
            n => format!("{n} ch"),
        };
        fields.push((common_str(locale, CommonKey::Channels), ch_label));
    }
    if let Some(br) = bitrate_kbps {
        fields.push((common_str(locale, CommonKey::Bitrate), format!("{br} kbps")));
    }
    view.inspector_sections.push(kv_section(
        "media-audio-details",
        tr(locale, "音频", "音訊", "オーディオ", "Audio"),
        20,
        fields,
    ));

    Ok(view)
}

#[allow(clippy::too_many_arguments)]
fn build_audio_card(
    display_title: &str,
    format_label: &str,
    duration_secs: Option<f64>,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    bitrate_kbps: Option<u32>,
    tags: &AudioTags,
    locale: Locale,
    cover_blob: &mut Option<(ImageFormatKind, Vec<u8>)>,
) -> UiNode {
    let mut meta_badges = vec![UiNode::Badge {
        text: format_label.to_string(),
        tone: UiTone::Accent,
    }];
    if let Some(dur) = duration_secs {
        meta_badges.push(UiNode::Badge {
            text: format_duration(dur),
            tone: UiTone::Default,
        });
    }
    if let Some(sr) = sample_rate {
        meta_badges.push(UiNode::Badge {
            text: format!("{:.1} kHz", f64::from(sr) / 1000.0),
            tone: UiTone::Muted,
        });
    }
    if let Some(ch) = channels {
        meta_badges.push(UiNode::Badge {
            text: match ch {
                1 => tr(locale, "单声道", "單聲道", "モノラル", "Mono").to_string(),
                2 => tr(locale, "立体声", "立體聲", "ステレオ", "Stereo").to_string(),
                n => format!("{n} ch"),
            },
            tone: UiTone::Muted,
        });
    }
    if let Some(br) = bitrate_kbps {
        meta_badges.push(UiNode::Badge {
            text: format!("{br} kbps"),
            tone: UiTone::Muted,
        });
    }

    let mut text_col = vec![UiNode::Text {
        text: display_title.to_string(),
        size: TextSize::Xl,
        weight: TextWeight::Semibold,
        tone: UiTone::Default,
        monospace: false,
        font_family: None,
        selectable: true,
        truncate: false,
    }];
    if let Some(artist) = &tags.artist {
        let line = match &tags.album {
            Some(album) => format!("{artist} — {album}"),
            None => artist.clone(),
        };
        text_col.push(UiNode::Text {
            text: line,
            size: TextSize::Sm,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        });
    }
    text_col.push(UiNode::Stack {
        direction: Direction::Row,
        gap: 6.0,
        padding: 0.0,
        align: Align::Center,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: meta_badges,
    });

    let artwork_node = if let Some((fmt, bytes)) = &tags.cover_art {
        *cover_blob = Some((*fmt, bytes.clone()));
        UiNode::MediaStage {
            id: "audio-cover".to_string(),
            source: MediaSource::Blob {
                blob_id: "cover".to_string(),
                format: *fmt,
            },
            width: Some(128),
            height: Some(128),
            interactive: false,
            max_height: Some(128.0),
            caption: None,
            on_click: None,
        }
    } else {
        UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 28.0,
            align: Align::Center,
            justify: Justify::Center,
            surface: SurfaceStyle::AccentSoft,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(120.0),
            children: vec![UiNode::Icon {
                icon: IconToken::Music,
                size: 40.0,
                tone: UiTone::Accent,
            }],
        }
    };

    let mut card_children = vec![UiNode::Stack {
        direction: Direction::Row,
        gap: 18.0,
        padding: 0.0,
        align: Align::Center,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            artwork_node,
            UiNode::Stack {
                direction: Direction::Column,
                gap: 8.0,
                padding: 0.0,
                align: Align::Stretch,
                justify: Justify::Center,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: text_col,
            },
        ],
    }];

    if !tags.waveform.is_empty() {
        let count = tags.waveform.len() as f32;
        let slot_w = 1.0 / count;
        let bar_w = slot_w * 0.62;
        let shapes: Vec<VectorShape> = tags
            .waveform
            .iter()
            .enumerate()
            .map(|(idx, &peak)| {
                let h = (f32::from(peak) / 100.0).clamp(0.08, 0.94);
                let y = (1.0 - h) * 0.5;
                let x = idx as f32 * slot_w + (slot_w - bar_w) * 0.5;
                VectorShape::Rect {
                    x,
                    y,
                    w: bar_w,
                    h,
                    radius: 2.0,
                    tone: UiTone::Accent,
                    opacity: 0.88,
                    normalized: true,
                }
            })
            .collect();
        card_children.push(UiNode::Divider);
        card_children.push(UiNode::VectorCanvas {
            width: None,
            height: 88.0,
            shapes,
        });
    }

    UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 24.0,
        align: Align::Center,
        justify: Justify::Center,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![UiNode::Stack {
            direction: Direction::Column,
            gap: 16.0,
            padding: 24.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(620.0),
            children: card_children,
        }],
    }
}
