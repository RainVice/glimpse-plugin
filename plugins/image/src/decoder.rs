use std::{fs, io::Cursor};

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, common_str, locale_of,
    media_meta::{is_apng_animated, is_gif_animated, is_webp_animated, probe_media_meta},
    tr,
    ui::{kv_section, notice_card},
    webview::build_web_image_html,
};
use glimpse_plugin_sdk::{
    CancelToken, ContextMenuItem, DefaultCopy, EventTarget, FileProbe, HeaderItem, HostBridge,
    HostEffect, IconToken, ImageFormatKind, MediaSource, PluginView, RenderContext, StatusItem,
    UiNode, UiTone, WebFrameSource, format_bytes, parse_svg_dimensions, parse_svg_viewbox,
};
use serde::{Deserialize, Serialize};

use crate::extras::{
    decode_aseprite_first_frame, extract_ai_prompt_section, extract_camera_raw_jpeg,
    extract_exif_section, render_excalidraw_to_svg,
};

/// Upper bound for loading an image payload into memory for preview (64 MiB).
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImageSession {
    #[serde(default)]
    pub quarters: u8,
    #[serde(default)]
    pub checkerboard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawImageInput {
    Native(ImageFormatKind),
    Psd,
    Transcode(image::ImageFormat, &'static str),
    CameraRaw(&'static str),
    Aseprite,
    Excalidraw,
    WebHardware(&'static str),
}

fn detect_input(probe: &FileProbe) -> Option<RawImageInput> {
    if let Some(ext) = probe.extension.as_deref() {
        match ext {
            "excalidraw" => return Some(RawImageInput::Excalidraw),
            "ase" | "aseprite" => return Some(RawImageInput::Aseprite),
            "exr" => {
                return Some(RawImageInput::Transcode(
                    image::ImageFormat::OpenExr,
                    "OpenEXR",
                ));
            }
            "avif" => return Some(RawImageInput::WebHardware("AVIF")),
            "heic" | "heif" => return Some(RawImageInput::WebHardware("HEIC / HEIF")),
            "cr2" => return Some(RawImageInput::CameraRaw("Canon RAW (CR2)")),
            "cr3" => return Some(RawImageInput::CameraRaw("Canon RAW (CR3)")),
            "nef" => return Some(RawImageInput::CameraRaw("Nikon RAW (NEF)")),
            "arw" => return Some(RawImageInput::CameraRaw("Sony RAW (ARW)")),
            "dng" => return Some(RawImageInput::CameraRaw("Adobe DNG")),
            "orf" => return Some(RawImageInput::CameraRaw("Olympus RAW (ORF)")),
            "rw2" => return Some(RawImageInput::CameraRaw("Panasonic RAW (RW2)")),
            "raf" => return Some(RawImageInput::CameraRaw("Fujifilm RAW (RAF)")),
            "pef" => return Some(RawImageInput::CameraRaw("Pentax RAW (PEF)")),
            "apng" => return Some(RawImageInput::Native(ImageFormatKind::Png)),
            _ => {}
        }
    }

    if let Some(mime) = probe.mime.as_deref() {
        match mime {
            "image/png" => return Some(RawImageInput::Native(ImageFormatKind::Png)),
            "image/jpeg" => return Some(RawImageInput::Native(ImageFormatKind::Jpeg)),
            "image/webp" => return Some(RawImageInput::Native(ImageFormatKind::Webp)),
            "image/gif" => return Some(RawImageInput::Native(ImageFormatKind::Gif)),
            "image/bmp" => return Some(RawImageInput::Native(ImageFormatKind::Bmp)),
            "image/tiff" => return Some(RawImageInput::Native(ImageFormatKind::Tiff)),
            "image/x-icon" | "image/vnd.microsoft.icon" => {
                return Some(RawImageInput::Native(ImageFormatKind::Ico));
            }
            "image/svg+xml" => return Some(RawImageInput::Native(ImageFormatKind::Svg)),
            "image/vnd.adobe.photoshop" => return Some(RawImageInput::Psd),
            "image/avif" => return Some(RawImageInput::WebHardware("AVIF")),
            "image/heic" | "image/heif" => return Some(RawImageInput::WebHardware("HEIC / HEIF")),
            _ => {}
        }
    }

    match probe.extension.as_deref()? {
        "png" => Some(RawImageInput::Native(ImageFormatKind::Png)),
        "jpg" | "jpeg" | "jpe" => Some(RawImageInput::Native(ImageFormatKind::Jpeg)),
        "webp" => Some(RawImageInput::Native(ImageFormatKind::Webp)),
        "gif" => Some(RawImageInput::Native(ImageFormatKind::Gif)),
        "svg" => Some(RawImageInput::Native(ImageFormatKind::Svg)),
        "bmp" => Some(RawImageInput::Native(ImageFormatKind::Bmp)),
        "tif" | "tiff" => Some(RawImageInput::Native(ImageFormatKind::Tiff)),
        "ico" => Some(RawImageInput::Native(ImageFormatKind::Ico)),
        "pbm" | "pgm" | "ppm" | "pnm" => Some(RawImageInput::Native(ImageFormatKind::Pnm)),
        "psd" => Some(RawImageInput::Psd),
        "qoi" => Some(RawImageInput::Transcode(image::ImageFormat::Qoi, "QOI")),
        "tga" => Some(RawImageInput::Transcode(image::ImageFormat::Tga, "TGA")),
        "hdr" => Some(RawImageInput::Transcode(image::ImageFormat::Hdr, "HDR")),
        "dds" => Some(RawImageInput::Transcode(image::ImageFormat::Dds, "DDS")),
        "ff" => Some(RawImageInput::Transcode(
            image::ImageFormat::Farbfeld,
            "Farbfeld",
        )),
        _ => None,
    }
}

fn read_dimensions(format: ImageFormatKind, bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if format == ImageFormatKind::Svg {
        return parse_svg_dimensions(bytes);
    }
    let img_fmt = match format {
        ImageFormatKind::Png => image::ImageFormat::Png,
        ImageFormatKind::Jpeg => image::ImageFormat::Jpeg,
        ImageFormatKind::Webp => image::ImageFormat::WebP,
        ImageFormatKind::Gif => image::ImageFormat::Gif,
        ImageFormatKind::Bmp => image::ImageFormat::Bmp,
        ImageFormatKind::Tiff => image::ImageFormat::Tiff,
        ImageFormatKind::Ico => image::ImageFormat::Ico,
        ImageFormatKind::Pnm => image::ImageFormat::Pnm,
        ImageFormatKind::Svg => return (None, None),
    };
    match image::ImageReader::with_format(Cursor::new(bytes), img_fmt).into_dimensions() {
        Ok((w, h)) => (Some(w), Some(h)),
        Err(_) => (None, None),
    }
}

pub fn open_image(
    probe: &FileProbe,
    session: &ImageSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("image plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("image decode cancelled");
    }
    let input = detect_input(probe).ok_or_else(|| anyhow::anyhow!("unsupported image format"))?;
    let locale = locale_of(ctx);

    let display_format_label = match input {
        RawImageInput::Native(f) => f.label(),
        RawImageInput::Psd => "PSD",
        RawImageInput::Transcode(_, label) => label,
        RawImageInput::CameraRaw(label) => label,
        RawImageInput::Aseprite => "Aseprite",
        RawImageInput::Excalidraw => "Excalidraw",
        RawImageInput::WebHardware(label) => label,
    };

    // Hardware-decoded web images (AVIF / HEIC / HEIF): stream directly via glimpse-local://
    if let RawImageInput::WebHardware(label) = input {
        let meta = probe_media_meta(&probe.path);
        let dim_label = match meta.as_ref().and_then(|m| m.width.zip(m.height)) {
            Some((w, h)) => format!("{w} × {h}"),
            None => label.to_string(),
        };
        let html = build_web_image_html(
            ctx.dark_mode,
            session.checkerboard,
            &probe.file_name,
            Some(label),
        );
        let body = UiNode::WebFrame {
            id: "web-img".to_string(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: session.checkerboard,
            wait_ipc_ready: true,
        };
        let mut view = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        add_web_image_header(&mut view, "web-img", session.checkerboard, locale);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!(
            "{label} · {dim_label} · {}",
            format_bytes(probe.file_size)
        ));
        if let Ok(raw) = fs::read(&probe.path)
            && let Some(exif_sec) = extract_exif_section(&raw, locale)
        {
            view.inspector_sections.push(exif_sec);
        }
        view.inspector_sections.push(kv_section(
            "image-details",
            tr(locale, "图片", "圖片", "画像", "Image"),
            20,
            vec![
                (common_str(locale, CommonKey::Format), label.to_string()),
                (common_str(locale, CommonKey::Dimensions), dim_label),
                (
                    common_str(locale, CommonKey::FileSize),
                    format_bytes(probe.file_size),
                ),
            ],
        ));
        return Ok(view);
    }

    if probe.file_size > MAX_IMAGE_BYTES {
        let lim = format_bytes(MAX_IMAGE_BYTES);
        let cur = format_bytes(probe.file_size);
        let notice = match locale {
            glimpse_plugin_sdk::Locale::ZhCn => {
                format!("图片超出 {lim} 即时预览上限（当前 {cur}）。按 Enter 使用默认应用打开。")
            }
            glimpse_plugin_sdk::Locale::ZhTw => {
                format!(
                    "圖片超出 {lim} 即時預覽上限（目前 {cur}）。按 Enter 使用預設應用程式開啟。"
                )
            }
            glimpse_plugin_sdk::Locale::Ja => format!(
                "画像が即時プレビューの上限 {lim} を超えています（{cur}）。Enter で既定のアプリで開きます。"
            ),
            glimpse_plugin_sdk::Locale::En => format!(
                "Image exceeds {lim} instant-preview limit ({cur}). Press Enter to open externally."
            ),
        };
        let body = notice_card(IconToken::Image, &probe.file_name, notice, UiTone::Warning);
        let mut view = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!("{display_format_label} · {cur}"));
        return Ok(view);
    }

    let raw_bytes = fs::read(&probe.path)?;
    if cancel.is_cancelled() {
        bail!("image decode cancelled");
    }

    let exif_section = extract_exif_section(&raw_bytes, locale);
    let ai_section = extract_ai_prompt_section(&raw_bytes, locale);

    // Multi-frame animated GIF / APNG / WebP -> stream natively via WebFrame (single-frame stays 0-WebView!)
    let is_animated = match input {
        RawImageInput::Native(ImageFormatKind::Gif) => is_gif_animated(&raw_bytes),
        RawImageInput::Native(ImageFormatKind::Png) => is_apng_animated(&raw_bytes),
        RawImageInput::Native(ImageFormatKind::Webp) => is_webp_animated(&raw_bytes),
        _ => false,
    };
    if is_animated {
        let (w, h) = match input {
            RawImageInput::Native(fmt) => read_dimensions(fmt, &raw_bytes),
            _ => (None, None),
        };
        let dim_label = match (w, h) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => tr(locale, "动图", "動圖", "アニメーション", "Animated").to_string(),
        };
        let anim_badge = format!(
            "{display_format_label} · {}",
            tr(locale, "动图播放", "動圖播放", "アニメーション", "Animated")
        );
        let html = build_web_image_html(
            ctx.dark_mode,
            session.checkerboard,
            &probe.file_name,
            Some(&anim_badge),
        );
        let body = UiNode::WebFrame {
            id: "anim-img".to_string(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: session.checkerboard,
            wait_ipc_ready: true,
        };
        let mut view = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        add_web_image_header(&mut view, "anim-img", session.checkerboard, locale);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!(
            "{anim_badge} · {dim_label} · {}",
            format_bytes(probe.file_size)
        ));
        let mut st_fmt = StatusItem::left("img-fmt", anim_badge);
        st_fmt.priority = 10;
        let mut st_dim = StatusItem::left("img-dim", dim_label.clone());
        st_dim.priority = 20;
        view.status_items.push(st_fmt);
        view.status_items.push(st_dim);
        view.inspector_sections.push(kv_section(
            "image-details",
            tr(locale, "图片", "圖片", "画像", "Image"),
            20,
            vec![
                (
                    common_str(locale, CommonKey::Format),
                    format!("{display_format_label} (Animated)"),
                ),
                (common_str(locale, CommonKey::Dimensions), dim_label),
                (
                    common_str(locale, CommonKey::FileSize),
                    format_bytes(probe.file_size),
                ),
            ],
        ));
        if let Some(sec) = exif_section {
            view.inspector_sections.push(sec);
        }
        if let Some(sec) = ai_section {
            view.inspector_sections.push(sec);
        }
        return Ok(view);
    }

    let (format, mut encoded_bytes, mut width, mut height, source_note, exif_note) = match input {
        RawImageInput::Native(ImageFormatKind::Jpeg) => {
            let orientation = parse_jpeg_exif_orientation(&raw_bytes);
            if matches!(orientation, Some(2..=8)) {
                if let Ok(decoded) =
                    image::load_from_memory_with_format(&raw_bytes, image::ImageFormat::Jpeg)
                {
                    let oriented = apply_exif_orientation(decoded, orientation.unwrap_or(1));
                    let (w, h) = (oriented.width(), oriented.height());
                    let mut out = Cursor::new(Vec::new());
                    if oriented.write_to(&mut out, image::ImageFormat::Png).is_ok() {
                        (
                            ImageFormatKind::Png,
                            out.into_inner(),
                            Some(w),
                            Some(h),
                            None,
                            Some(format!("EXIF #{}", orientation.unwrap_or(1))),
                        )
                    } else {
                        let (w, h) = read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                        (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
                    }
                } else {
                    let (w, h) = read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                    (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
                }
            } else {
                let (w, h) = read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
            }
        }
        RawImageInput::Native(fmt) => {
            let (w, h) = read_dimensions(fmt, &raw_bytes);
            (fmt, raw_bytes, w, h, None, None)
        }
        RawImageInput::Psd => {
            let psd_doc = psd::Psd::from_bytes(&raw_bytes)
                .map_err(|err| anyhow::anyhow!("failed to parse PSD: {err}"))?;
            let (w, h) = (psd_doc.width(), psd_doc.height());
            let rgba = psd_doc.rgba();
            let img_buf = image::RgbaImage::from_raw(w, h, rgba)
                .ok_or_else(|| anyhow::anyhow!("PSD pixel buffer size mismatch"))?;
            let dyn_img = image::DynamicImage::ImageRgba8(img_buf);
            let mut out = Cursor::new(Vec::new());
            dyn_img.write_to(&mut out, image::ImageFormat::Png)?;
            (
                ImageFormatKind::Png,
                out.into_inner(),
                Some(w),
                Some(h),
                Some(
                    tr(
                        locale,
                        "Adobe Photoshop 文档（合成预览）",
                        "Adobe Photoshop 文件（平面化預覽）",
                        "Adobe Photoshop ドキュメント（統合プレビュー）",
                        "Adobe Photoshop Document (flattened preview)",
                    )
                    .to_string(),
                ),
                None,
            )
        }
        RawImageInput::Transcode(img_fmt, label) => {
            let decoded = image::load_from_memory_with_format(&raw_bytes, img_fmt)?;
            let (w, h) = (decoded.width(), decoded.height());
            let mut out = Cursor::new(Vec::new());
            decoded.write_to(&mut out, image::ImageFormat::Png)?;
            (
                ImageFormatKind::Png,
                out.into_inner(),
                Some(w),
                Some(h),
                Some(format!("{label} preview")),
                None,
            )
        }
        RawImageInput::CameraRaw(label) => {
            let jpeg = extract_camera_raw_jpeg(&raw_bytes)
                .ok_or_else(|| anyhow::anyhow!("no embedded JPEG preview found in {label}"))?;
            let (w, h) = read_dimensions(ImageFormatKind::Jpeg, &jpeg);
            (
                ImageFormatKind::Jpeg,
                jpeg,
                w,
                h,
                Some(format!(
                    "{label} · {}",
                    tr(
                        locale,
                        "内嵌全尺寸预览图",
                        "內嵌全尺寸預覽圖",
                        "埋め込みプレビュー",
                        "Embedded preview",
                    )
                )),
                None,
            )
        }
        RawImageInput::Aseprite => {
            let (png, w, h, frames) = decode_aseprite_first_frame(&raw_bytes)?;
            let note = if frames > 1 {
                format!("Aseprite · Frame 1 / {frames}")
            } else {
                "Aseprite Sprite".to_string()
            };
            (
                ImageFormatKind::Png,
                png,
                Some(w),
                Some(h),
                Some(note),
                None,
            )
        }
        RawImageInput::Excalidraw => {
            let (svg, w, h) = render_excalidraw_to_svg(&raw_bytes)?;
            (
                ImageFormatKind::Svg,
                svg,
                Some(w),
                Some(h),
                Some("Excalidraw Vector Diagram".to_string()),
                None,
            )
        }
        RawImageInput::WebHardware(_) => unreachable!(),
    };

    // Apply 90°/180°/270° SVG rotation for browser-rendered WebFrame SVGs (native MediaStage uses
    // instant in-memory GPU D4 transforms via HostEffect::{MediaRotateCw, MediaFlipH, MediaFlipV}).
    let q = session.quarters % 4;
    if q != 0
        && format == ImageFormatKind::Svg
        && let Some((rotated, rw, rh)) = rotate_svg_bytes(&encoded_bytes, q)
    {
        encoded_bytes = rotated;
        width = Some(rw);
        height = Some(rh);
    }

    let dim_label = match (width, height) {
        (Some(w), Some(h)) => format!("{w} × {h}"),
        _ => tr(
            locale,
            "矢量 / 未知",
            "向量 / 未知",
            "ベクター / 不明",
            "Vector / Unknown",
        )
        .to_string(),
    };

    let use_browser_svg =
        format == ImageFormatKind::Svg && svg_requires_browser_renderer(&encoded_bytes);

    let fit_lbl = tr(locale, "适应", "符合", "全体表示", "Fit");
    let rotate_tip = tr(
        locale,
        "顺时针旋转 90°",
        "順時針旋轉 90°",
        "右に 90° 回転",
        "Rotate 90° clockwise",
    );
    let checker_tip = tr(
        locale,
        "切换透明网格背景",
        "切換透明棋盤格背景",
        "透過チェッカーボードを切替",
        "Toggle transparency checkerboard",
    );

    let mut view = if use_browser_svg {
        let html = build_interactive_svg_html(
            &encoded_bytes,
            width,
            height,
            session.checkerboard,
            ctx.dark_mode,
        );
        let body = UiNode::WebFrame {
            id: "svg-stage".to_string(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: session.checkerboard,
            wait_ipc_ready: true,
        };
        let mut v = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        v.header_items.push(HeaderItem::Stepper {
            id: "svg-zoom".to_string(),
            label: fit_lbl.to_string(),
            tooltip: Some(
                tr(
                    locale,
                    "重置 SVG 缩放 (0)",
                    "重設 SVG 縮放 (0)",
                    "SVG ズームをリセット (0)",
                    "Reset SVG zoom (0)",
                )
                .to_string(),
            ),
            dec_icon: IconToken::ZoomOut,
            inc_icon: IconToken::ZoomIn,
            on_dec: EventTarget::host(HostEffect::WebEval {
                frame_id: "svg-stage".to_string(),
                script: "window.__glimpseZoom && window.__glimpseZoom(-1);".to_string(),
            }),
            on_reset: Some(EventTarget::host(HostEffect::WebEval {
                frame_id: "svg-stage".to_string(),
                script: "window.__glimpseReset && window.__glimpseReset();".to_string(),
            })),
            on_inc: EventTarget::host(HostEffect::WebEval {
                frame_id: "svg-stage".to_string(),
                script: "window.__glimpseZoom && window.__glimpseZoom(1);".to_string(),
            }),
        });
        v.header_items.push(HeaderItem::Button {
            id: "rotate".to_string(),
            icon: Some(IconToken::RotateCw),
            custom_svg: None,
            label: None,
            tooltip: Some(rotate_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::plugin("rotate_cw"),
        });
        v.header_items.push(HeaderItem::Button {
            id: "checkerboard".to_string(),
            icon: Some(IconToken::Grid2x2),
            custom_svg: None,
            label: None,
            tooltip: Some(checker_tip.to_string()),
            active: session.checkerboard,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::plugin("toggle_checkerboard"),
        });
        v
    } else {
        let body = UiNode::MediaStage {
            id: "img-main".to_string(),
            source: MediaSource::Blob {
                blob_id: "image".to_string(),
                format,
            },
            width,
            height,
            interactive: true,
            max_height: None,
            caption: source_note,
            on_click: None,
        };
        let mut v = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        v.blobs.insert("image".to_string(), encoded_bytes);
        v.default_copy = Some(DefaultCopy::BlobImage {
            blob_id: "image".to_string(),
            format,
        });

        let rotate_action = EventTarget::host(HostEffect::MediaRotateCw {
            media_id: "img-main".to_string(),
        });
        let flip_h_action = EventTarget::host(HostEffect::MediaFlipH {
            media_id: "img-main".to_string(),
        });
        let flip_v_action = EventTarget::host(HostEffect::MediaFlipV {
            media_id: "img-main".to_string(),
        });
        let one_to_one_action = EventTarget::host(HostEffect::MediaZoomOneToOne {
            media_id: "img-main".to_string(),
        });

        let flip_h_tip = tr(
            locale,
            "水平翻转",
            "水平翻轉",
            "左右反転",
            "Flip Horizontal",
        );
        let flip_v_tip = tr(locale, "垂直翻转", "垂直翻轉", "上下反転", "Flip Vertical");
        let one_to_one_tip = tr(
            locale,
            "切换 1:1 原始像素 / 适应窗口",
            "切換 1:1 原始像素 / 符合視窗",
            "1:1 等倍表示 / ウィンドウに合わせる",
            "Toggle 1:1 Actual Size / Fit",
        );

        v.header_items.push(HeaderItem::Stepper {
            id: "img-zoom".to_string(),
            label: fit_lbl.to_string(),
            tooltip: Some(
                tr(
                    locale,
                    "重置缩放以适应窗口 (0)",
                    "重設縮放以符合視窗 (0)",
                    "ウィンドウに合わせてリセット (0)",
                    "Reset zoom to fit (0)",
                )
                .to_string(),
            ),
            dec_icon: IconToken::ZoomOut,
            inc_icon: IconToken::ZoomIn,
            on_dec: EventTarget::host(HostEffect::MediaZoom {
                media_id: "img-main".to_string(),
                delta: -1,
            }),
            on_reset: Some(EventTarget::host(HostEffect::MediaReset {
                media_id: "img-main".to_string(),
            })),
            on_inc: EventTarget::host(HostEffect::MediaZoom {
                media_id: "img-main".to_string(),
                delta: 1,
            }),
        });
        v.header_items.push(HeaderItem::Button {
            id: "img-1to1".to_string(),
            icon: None,
            custom_svg: None,
            label: Some("1:1".to_string()),
            tooltip: Some(one_to_one_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: one_to_one_action.clone(),
        });
        v.header_items.push(HeaderItem::Button {
            id: "rotate".to_string(),
            icon: Some(IconToken::RotateCw),
            custom_svg: None,
            label: None,
            tooltip: Some(rotate_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: rotate_action.clone(),
        });
        v.header_items.push(HeaderItem::Button {
            id: "flip-h".to_string(),
            icon: Some(IconToken::FlipHorizontal),
            custom_svg: None,
            label: None,
            tooltip: Some(flip_h_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: flip_h_action.clone(),
        });
        v.header_items.push(HeaderItem::Button {
            id: "flip-v".to_string(),
            icon: Some(IconToken::FlipVertical),
            custom_svg: None,
            label: None,
            tooltip: Some(flip_v_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: flip_v_action.clone(),
        });
        v.header_items.push(HeaderItem::Button {
            id: "checkerboard".to_string(),
            icon: Some(IconToken::Grid2x2),
            custom_svg: None,
            label: None,
            tooltip: Some(checker_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::MediaToggleCheckerboard {
                media_id: "img-main".to_string(),
            }),
        });

        v.context_menu.push(ContextMenuItem::Action {
            label: tr(locale, "复制图片", "複製圖片", "画像をコピー", "Copy Image").to_string(),
            icon: Some(IconToken::Copy),
            action: EventTarget::host(HostEffect::CopyBlobImage {
                blob_id: "image".to_string(),
                format,
            }),
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: one_to_one_tip.to_string(),
            icon: Some(IconToken::Maximize),
            action: one_to_one_action,
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: tr(
                locale,
                "重置缩放",
                "重設縮放",
                "ズームをリセット",
                "Reset Zoom",
            )
            .to_string(),
            icon: Some(IconToken::Eye),
            action: EventTarget::host(HostEffect::MediaReset {
                media_id: "img-main".to_string(),
            }),
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: rotate_tip.to_string(),
            icon: Some(IconToken::RotateCw),
            action: rotate_action,
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: flip_h_tip.to_string(),
            icon: Some(IconToken::FlipHorizontal),
            action: flip_h_action,
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: flip_v_tip.to_string(),
            icon: Some(IconToken::FlipVertical),
            action: flip_v_action,
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: checker_tip.to_string(),
            icon: Some(IconToken::Grid2x2),
            action: EventTarget::host(HostEffect::MediaToggleCheckerboard {
                media_id: "img-main".to_string(),
            }),
        });
        v
    };

    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{display_format_label} · {dim_label} · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    let mut fmt_status = StatusItem::left("img-fmt", display_format_label);
    fmt_status.priority = 10;
    let mut dim_status = StatusItem::left("img-dim", dim_label.clone());
    dim_status.priority = 20;
    view.status_items.push(fmt_status);
    view.status_items.push(dim_status);
    if use_browser_svg {
        let mut engine_status = StatusItem::right("img-engine", "WebFrame SVG");
        engine_status.priority = 15;
        view.status_items.push(engine_status);
    }

    let mut fields = vec![
        (
            common_str(locale, CommonKey::Format),
            display_format_label.to_string(),
        ),
        (common_str(locale, CommonKey::Dimensions), dim_label),
        (
            common_str(locale, CommonKey::FileSize),
            format_bytes(probe.file_size),
        ),
        (
            "MIME",
            probe
                .mime
                .clone()
                .unwrap_or_else(|| format!("image/{}", display_format_label.to_ascii_lowercase())),
        ),
    ];
    if let Some(exif) = exif_note {
        fields.push((tr(locale, "方向", "方向", "向き", "Orientation"), exif));
    }
    view.inspector_sections.push(kv_section(
        "image-details",
        tr(locale, "图片", "圖片", "画像", "Image"),
        20,
        fields,
    ));
    if let Some(sec) = exif_section {
        view.inspector_sections.push(sec);
    }
    if let Some(sec) = ai_section {
        view.inspector_sections.push(sec);
    }

    Ok(view)
}

fn add_web_image_header(
    view: &mut PluginView,
    frame_id: &str,
    checkerboard: bool,
    locale: glimpse_plugin_sdk::Locale,
) {
    view.header_items.push(HeaderItem::Stepper {
        id: "web-img-zoom".to_string(),
        label: tr(locale, "适应", "符合", "全体表示", "Fit").to_string(),
        tooltip: None,
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: EventTarget::host(HostEffect::WebEval {
            frame_id: frame_id.to_string(),
            script: "window.__glimpseImage && window.__glimpseImage.zoom(-1);".to_string(),
        }),
        on_reset: Some(EventTarget::host(HostEffect::WebEval {
            frame_id: frame_id.to_string(),
            script: "window.__glimpseImage && window.__glimpseImage.zoom(0);".to_string(),
        })),
        on_inc: EventTarget::host(HostEffect::WebEval {
            frame_id: frame_id.to_string(),
            script: "window.__glimpseImage && window.__glimpseImage.zoom(1);".to_string(),
        }),
    });
    view.header_items.push(HeaderItem::Button {
        id: "rotate".to_string(),
        icon: Some(IconToken::RotateCw),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "顺时针旋转 90°",
                "順時針旋轉 90°",
                "右に 90° 回転",
                "Rotate 90° clockwise",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::WebEval {
            frame_id: frame_id.to_string(),
            script: "window.__glimpseImage && window.__glimpseImage.rotateCw();".to_string(),
        }),
    });
    view.header_items.push(HeaderItem::Button {
        id: "checkerboard".to_string(),
        icon: Some(IconToken::Grid2x2),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "切换透明网格背景",
                "切換透明棋盤格背景",
                "透過チェッカーボードを切替",
                "Toggle transparency checkerboard",
            )
            .to_string(),
        ),
        active: checkerboard,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::plugin("toggle_checkerboard"),
    });
}

fn build_interactive_svg_html(
    svg_bytes: &[u8],
    width: Option<u32>,
    height: Option<u32>,
    checkerboard: bool,
    dark_mode: bool,
) -> String {
    let raw_svg = String::from_utf8_lossy(svg_bytes);
    let safe_svg = raw_svg.replace("</script", "<\\/script");
    let nat_w = width.unwrap_or(800).max(1);
    let nat_h = height.unwrap_or(600).max(1);
    let bg_css = match (checkerboard, dark_mode) {
        (true, true) => {
            "background-color:#1e2025;background-image:linear-gradient(45deg,#282b32 25%,transparent 25%),linear-gradient(-45deg,#282b32 25%,transparent 25%),linear-gradient(45deg,transparent 75%,#282b32 75%),linear-gradient(-45deg,transparent 75%,#282b32 75%);background-size:16px 16px;background-position:0 0,0 8px,8px -8px,-8px 0;"
        }
        (true, false) => {
            "background-color:#f5f6f8;background-image:linear-gradient(45deg,#dfe3e8 25%,transparent 25%),linear-gradient(-45deg,#dfe3e8 25%,transparent 25%),linear-gradient(45deg,transparent 75%,#dfe3e8 75%),linear-gradient(-45deg,transparent 75%,#dfe3e8 75%);background-size:16px 16px;background-position:0 0,0 8px,8px -8px,-8px 0;"
        }
        (false, true) => "background:#14161a;",
        (false, false) => "background:#f8f9fb;",
    };
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8"/>
<style>
  html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;{bg_css}user-select:none;}}
  #stage{{width:100%;height:100%;display:flex;align-items:center;justify-content:center;cursor:grab;overflow:hidden;}}
  #stage.dragging{{cursor:grabbing;}}
  #wrap{{transform-origin:center center;will-change:transform;display:inline-flex;align-items:center;justify-content:center;}}
  #wrap > svg{{display:block;max-width:none;max-height:none;}}
</style>
</head>
<body>
<div id="stage"><div id="wrap">{safe_svg}</div></div>
<script>
(function(){{
  const stage = document.getElementById('stage');
  const wrap = document.getElementById('wrap');
  const natW = {nat_w}, natH = {nat_h};
  let scale = null, tx = 0, ty = 0, dragging = false, sx = 0, sy = 0, ox = 0, oy = 0;

  function fitScale() {{
    const sw = Math.max(stage.clientWidth - 24, 64);
    const sh = Math.max(stage.clientHeight - 24, 64);
    return Math.max(0.05, Math.min(1.0, Math.min(sw / natW, sh / natH)));
  }}
  function apply() {{
    const s = scale === null ? fitScale() : scale;
    wrap.style.transform = `translate(${{tx}}px, ${{ty}}px) scale(${{s}})`;
  }}
  window.__glimpseZoom = function(dir) {{
    const cur = scale === null ? fitScale() : scale;
    const factor = dir > 0 ? 1.25 : 1 / 1.25;
    scale = Math.max(0.15, Math.min(16, cur * factor));
    apply();
  }};
  window.__glimpseReset = function() {{ scale = null; tx = 0; ty = 0; apply(); }};

  stage.addEventListener('wheel', function(e) {{
    e.preventDefault();
    const dir = e.deltaY < 0 ? 1 : -1;
    const cur = scale === null ? fitScale() : scale;
    scale = Math.max(0.15, Math.min(16, cur * (dir > 0 ? 1.18 : 1 / 1.18)));
    apply();
  }}, {{ passive: false }});
  stage.addEventListener('dblclick', function() {{ window.__glimpseReset(); }});
  stage.addEventListener('mousedown', function(e) {{
    if (e.button !== 0) return;
    dragging = true; sx = e.clientX; sy = e.clientY; ox = tx; oy = ty;
    stage.classList.add('dragging');
  }});
  window.addEventListener('mousemove', function(e) {{
    if (!dragging) return;
    tx = ox + (e.clientX - sx); ty = oy + (e.clientY - sy);
    apply();
  }});
  window.addEventListener('mouseup', function() {{
    dragging = false; stage.classList.remove('dragging');
  }});
  window.addEventListener('resize', apply);
  apply();
  requestAnimationFrame(function() {{
    requestAnimationFrame(function() {{
      if (window.ipc && window.ipc.postMessage) {{
        window.ipc.postMessage('glimpse:ready');
      }}
    }});
  }});
}})();
</script>
</body>
</html>"#
    )
}

fn rotate_svg_bytes(bytes: &[u8], quarters: u8) -> Option<(Vec<u8>, u32, u32)> {
    let q = quarters % 4;
    if q == 0 {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let (open_start, open_end) = find_root_svg_open_span(&text)?;
    let close_start = rfind_svg_close_tag(&text)?;
    if close_start <= open_end {
        return None;
    }

    let (vx, vy, vw, vh) = parse_svg_viewbox(bytes).unwrap_or_else(|| {
        let (w, h) = parse_svg_dimensions(bytes);
        (0.0, 0.0, w.unwrap_or(800) as f32, h.unwrap_or(600) as f32)
    });

    let (nw, nh, transform) = match q {
        1 => (
            vh,
            vw,
            format!(
                "translate({vh:.3}, 0) rotate(90) translate({:.3}, {:.3})",
                -vx, -vy
            ),
        ),
        2 => (
            vw,
            vh,
            format!(
                "translate({vw:.3}, {vh:.3}) rotate(180) translate({:.3}, {:.3})",
                -vx, -vy
            ),
        ),
        3 => (
            vh,
            vw,
            format!(
                "translate(0, {vw:.3}) rotate(270) translate({:.3}, {:.3})",
                -vx, -vy
            ),
        ),
        _ => return None,
    };

    let rw = nw.round().max(1.0) as u32;
    let rh = nh.round().max(1.0) as u32;

    let open_tag = &text[open_start..=open_end];
    let attrs_raw = open_tag
        .get(4..open_tag.len().saturating_sub(1))
        .unwrap_or("");
    let cleaned_attrs = strip_svg_dim_attrs(attrs_raw);
    let inner = &text[open_end + 1..close_start];

    let mut out = String::with_capacity(text.len() + 128);
    out.push_str(&text[..open_start]);
    out.push_str("<svg");
    if !cleaned_attrs.is_empty() {
        out.push(' ');
        out.push_str(&cleaned_attrs);
    }
    out.push_str(&format!(
        r#" viewBox="0 0 {nw:.3} {nh:.3}" width="{rw}" height="{rh}"><g transform="{transform}">"#
    ));
    out.push_str(inner);
    out.push_str("</g>");
    out.push_str(&text[close_start..]);

    Some((out.into_bytes(), rw, rh))
}

fn find_root_svg_open_span(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1].eq_ignore_ascii_case(&b's')
            && bytes[i + 2].eq_ignore_ascii_case(&b'v')
            && bytes[i + 3].eq_ignore_ascii_case(&b'g')
            && matches!(
                bytes.get(i + 4).copied(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>')
            )
        {
            let mut quote: Option<u8> = None;
            let mut j = i + 4;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    if j > i + 4 && bytes[j - 1] == b'/' {
                        return None;
                    }
                    return Some((i, j));
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn rfind_svg_close_tag(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.len() < 6 {
        return None;
    }
    for i in (0..=bytes.len() - 6).rev() {
        if bytes[i..i + 6].eq_ignore_ascii_case(b"</svg>") {
            return Some(i);
        }
    }
    None
}

fn strip_svg_dim_attrs(attrs: &str) -> String {
    let bytes = attrs.as_bytes();
    let mut out = String::with_capacity(attrs.len());
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut attr_end = i;
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                attr_end = i;
            } else {
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                attr_end = i;
            }
        }
        let drop_attr = name.eq_ignore_ascii_case("viewbox")
            || name.eq_ignore_ascii_case("width")
            || name.eq_ignore_ascii_case("height");
        if !drop_attr {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(attrs[name_start..attr_end].trim());
        }
    }
    out
}

fn svg_requires_browser_renderer(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    [
        "<foreignobject",
        "var(--",
        "color-mix(",
        "<animate",
        "<set ",
        "<set>",
        "<script",
        "@import",
        "@keyframes",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn parse_jpeg_exif_orientation(bytes: &[u8]) -> Option<u16> {
    let mut cursor = Cursor::new(bytes);
    let exif = exif::Reader::new().read_from_container(&mut cursor).ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    field.value.get_uint(0).map(|v| v as u16)
}

fn apply_exif_orientation(img: image::DynamicImage, orientation: u16) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn decodes_static_png_animated_gif_and_excalidraw() {
        let dir = std::env::temp_dir().join(format!("glimpse-img-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ctx = RenderContext::default();
        let host = HostBridge::noop();

        let png_path = dir.join("tiny.png");
        ImageBuffer::from_pixel(12, 8, Rgba([255u8, 0, 128, 255]))
            .save(&png_path)
            .unwrap();
        let png_view = open_image(
            &FileProbe::from_path(&png_path).unwrap(),
            &ImageSession::default(),
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(
            png_view.body,
            UiNode::MediaStage {
                width: Some(12),
                height: Some(8),
                ..
            }
        ));
        assert!(png_view.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button {
                id,
                action: EventTarget::Host { effect: HostEffect::MediaFlipH { .. } },
                ..
            } if id == "flip-h"
        )));
        assert!(png_view.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button {
                id,
                action: EventTarget::Host { effect: HostEffect::MediaFlipV { .. } },
                ..
            } if id == "flip-v"
        )));
        assert!(png_view.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button {
                id,
                action: EventTarget::Host { effect: HostEffect::MediaZoomOneToOne { .. } },
                ..
            } if id == "img-1to1"
        )));
        assert!(png_view.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button {
                id,
                action: EventTarget::Host { effect: HostEffect::MediaRotateCw { .. } },
                ..
            } if id == "rotate"
        )));

        // Multi-frame GIF routes to WebFrame
        let gif_path = dir.join("anim.gif");
        let mut gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        // Frame 1 descriptor + empty LZW
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 0]);
        // Frame 2 descriptor + empty LZW + trailer
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 0, 0x3B]);
        fs::write(&gif_path, gif).unwrap();
        let gif_view = open_image(
            &FileProbe::from_path(&gif_path).unwrap(),
            &ImageSession::default(),
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(gif_view.body, UiNode::WebFrame { .. }));

        // Excalidraw renders to SVG MediaStage
        let exc_path = dir.join("arch.excalidraw");
        fs::write(
            &exc_path,
            r#"{"type":"excalidraw","elements":[{"type":"rectangle","x":0,"y":0,"width":100,"height":50}]}"#,
        )
        .unwrap();
        let exc_view = open_image(
            &FileProbe::from_path(&exc_path).unwrap(),
            &ImageSession::default(),
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(
            exc_view.body,
            UiNode::MediaStage {
                source: MediaSource::Blob {
                    format: ImageFormatKind::Svg,
                    ..
                },
                ..
            }
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_svg_losslessly_and_swaps_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" viewBox="-4 -6 240 120"><rect width="200" height="80"/></svg>"#;
        let (r90, w90, h90) = rotate_svg_bytes(svg, 1).expect("90-deg SVG rotation");
        assert_eq!((w90, h90), (120, 240));
        assert!(String::from_utf8(r90).unwrap().contains("rotate(90)"));
    }
}
