use std::{fs, io::Cursor};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, ContextMenuItem, DefaultCopy, Direction, EventTarget, FileProbe,
    HeaderItem, HostEffect, IconToken, ImageFormatKind, InspectorField, InspectorSection, Justify,
    MediaSource, PluginView, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone,
    WebFrameSource, format_bytes, parse_svg_dimensions, parse_svg_viewbox,
};
use serde::{Deserialize, Serialize};

/// Upper bound for loading an image payload into memory for preview (64 MiB).
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImageSession {
    pub quarters: u8,
    pub checkerboard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawImageInput {
    Native(ImageFormatKind),
    Psd,
    Transcode(image::ImageFormat, &'static str),
}

fn detect_input(probe: &FileProbe) -> Option<RawImageInput> {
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

struct ImageStrings {
    fit: &'static str,
    reset_zoom_tip: &'static str,
    reset_svg_zoom_tip: &'static str,
    rotate_tip: &'static str,
    checkerboard_tip: &'static str,
    ctx_copy_image: &'static str,
    ctx_reset_zoom: &'static str,
    ctx_rotate_cw: &'static str,
    ctx_checkerboard: &'static str,
    vector_unknown: &'static str,
    too_large_tag: &'static str,
    psd_flattened: &'static str,
    inspector_title: &'static str,
    prop_format: &'static str,
    prop_dimensions: &'static str,
    prop_size: &'static str,
    prop_orientation: &'static str,
}

fn image_strings(locale: glimpse_plugin_sdk::Locale) -> ImageStrings {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => ImageStrings {
            fit: "适应",
            reset_zoom_tip: "重置缩放以适应窗口 (0)",
            reset_svg_zoom_tip: "重置 SVG 缩放 (0)",
            rotate_tip: "顺时针旋转 90°",
            checkerboard_tip: "切换透明网格背景",
            ctx_copy_image: "复制图片",
            ctx_reset_zoom: "重置缩放",
            ctx_rotate_cw: "顺时针旋转 90°",
            ctx_checkerboard: "切换透明网格",
            vector_unknown: "矢量 / 未知",
            too_large_tag: "文件过大",
            psd_flattened: "Adobe Photoshop 文档（合成预览）",
            inspector_title: "图片",
            prop_format: "格式",
            prop_dimensions: "尺寸",
            prop_size: "大小",
            prop_orientation: "方向",
        },
        Locale::ZhTw => ImageStrings {
            fit: "符合",
            reset_zoom_tip: "重設縮放以符合視窗 (0)",
            reset_svg_zoom_tip: "重設 SVG 縮放 (0)",
            rotate_tip: "順時針旋轉 90°",
            checkerboard_tip: "切換透明棋盤格背景",
            ctx_copy_image: "複製圖片",
            ctx_reset_zoom: "重設縮放",
            ctx_rotate_cw: "順時針旋轉 90°",
            ctx_checkerboard: "切換透明棋盤格",
            vector_unknown: "向量 / 未知",
            too_large_tag: "檔案過大",
            psd_flattened: "Adobe Photoshop 文件（平面化預覽）",
            inspector_title: "圖片",
            prop_format: "格式",
            prop_dimensions: "尺寸",
            prop_size: "大小",
            prop_orientation: "方向",
        },
        Locale::Ja => ImageStrings {
            fit: "全体表示",
            reset_zoom_tip: "ウィンドウに合わせてリセット (0)",
            reset_svg_zoom_tip: "SVG ズームをリセット (0)",
            rotate_tip: "右に 90° 回転",
            checkerboard_tip: "透過チェッカーボードを切替",
            ctx_copy_image: "画像をコピー",
            ctx_reset_zoom: "ズームをリセット",
            ctx_rotate_cw: "右に 90° 回転",
            ctx_checkerboard: "透過背景を切替",
            vector_unknown: "ベクター / 不明",
            too_large_tag: "サイズ超過",
            psd_flattened: "Adobe Photoshop ドキュメント（統合プレビュー）",
            inspector_title: "画像",
            prop_format: "形式",
            prop_dimensions: "解像度",
            prop_size: "サイズ",
            prop_orientation: "向き",
        },
        Locale::En => ImageStrings {
            fit: "Fit",
            reset_zoom_tip: "Reset zoom to fit (0)",
            reset_svg_zoom_tip: "Reset SVG zoom (0)",
            rotate_tip: "Rotate 90° clockwise",
            checkerboard_tip: "Toggle transparency checkerboard",
            ctx_copy_image: "Copy Image",
            ctx_reset_zoom: "Reset Zoom",
            ctx_rotate_cw: "Rotate 90° CW",
            ctx_checkerboard: "Toggle Checkerboard",
            vector_unknown: "Vector / Unknown",
            too_large_tag: "too large",
            psd_flattened: "Adobe Photoshop Document (flattened preview)",
            inspector_title: "Image",
            prop_format: "Format",
            prop_dimensions: "Dimensions",
            prop_size: "Size",
            prop_orientation: "Orientation",
        },
    }
}

pub fn open_image(
    probe: &FileProbe,
    session: &ImageSession,
    ctx: &glimpse_plugin_sdk::RenderContext,
    cancel: &CancelToken,
) -> Result<PluginView> {
    use glimpse_plugin_sdk::Locale;
    if probe.is_dir {
        bail!("image plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("image decode cancelled");
    }
    let input = detect_input(probe).ok_or_else(|| anyhow::anyhow!("unsupported image format"))?;
    let locale = Locale::from_tag(&ctx.locale).unwrap_or(Locale::En);
    let s = image_strings(locale);

    let display_format_label = match input {
        RawImageInput::Native(f) => f.label(),
        RawImageInput::Psd => "PSD",
        RawImageInput::Transcode(_, label) => label,
    };

    if probe.file_size > MAX_IMAGE_BYTES {
        let lim = format_bytes(MAX_IMAGE_BYTES);
        let cur = format_bytes(probe.file_size);
        let notice = match locale {
            Locale::ZhCn => {
                format!("图片超出 {lim} 即时预览上限（当前 {cur}）。按 Enter 使用默认应用打开。")
            }
            Locale::ZhTw => {
                format!(
                    "圖片超出 {lim} 即時預覽上限（目前 {cur}）。按 Enter 使用預設應用程式開啟。"
                )
            }
            Locale::Ja => format!(
                "画像が即時プレビューの上限 {lim} を超えています（{cur}）。Enter で既定のアプリで開きます。"
            ),
            Locale::En => format!(
                "Image exceeds {lim} instant-preview limit ({cur}). Press Enter to open externally."
            ),
        };
        let body = UiNode::Stack {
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
                gap: 8.0,
                padding: 20.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: Some(480.0),
                children: vec![
                    UiNode::Text {
                        text: probe.file_name.clone(),
                        size: TextSize::Md,
                        weight: TextWeight::Semibold,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                    UiNode::Text {
                        text: notice,
                        size: TextSize::Sm,
                        weight: TextWeight::Normal,
                        tone: UiTone::Muted,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: false,
                    },
                ],
            }],
        };
        let mut view = PluginView::new("dev.glimpse.image", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!(
            "{display_format_label} · {cur} ({})",
            s.too_large_tag
        ));
        return Ok(view);
    }

    let raw_bytes = fs::read(&probe.path)?;
    if cancel.is_cancelled() {
        bail!("image decode cancelled");
    }

    let (mut format, mut encoded_bytes, mut width, mut height, source_note, exif_note) = match input
    {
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
                Some(s.psd_flattened.to_string()),
                None,
            )
        }
        RawImageInput::Transcode(img_fmt, label) => {
            let decoded = image::load_from_memory_with_format(&raw_bytes, img_fmt)?;
            let (w, h) = (decoded.width(), decoded.height());
            let mut out = Cursor::new(Vec::new());
            decoded.write_to(&mut out, image::ImageFormat::Png)?;
            let caption = match locale {
                Locale::ZhCn => format!("{label} 位图预览"),
                Locale::ZhTw => format!("{label} 點陣預覽"),
                Locale::Ja => format!("{label} ラスタープレビュー"),
                Locale::En => format!("{label} raster preview"),
            };
            (
                ImageFormatKind::Png,
                out.into_inner(),
                Some(w),
                Some(h),
                Some(caption),
                None,
            )
        }
    };

    // Apply lossless 90°/180°/270° rotation when requested via Dispatch.
    let q = session.quarters % 4;
    if q != 0 {
        if format == ImageFormatKind::Svg {
            if let Some((rotated, rw, rh)) = rotate_svg_bytes(&encoded_bytes, q) {
                encoded_bytes = rotated;
                width = Some(rw);
                height = Some(rh);
            }
        } else if let Ok(decoded) = image::load_from_memory(&encoded_bytes) {
            let rotated = match q {
                1 => decoded.rotate90(),
                2 => decoded.rotate180(),
                3 => decoded.rotate270(),
                _ => decoded,
            };
            let (rw, rh) = (rotated.width(), rotated.height());
            let mut out = Cursor::new(Vec::new());
            if rotated.write_to(&mut out, image::ImageFormat::Png).is_ok() {
                width = Some(rw);
                height = Some(rh);
                format = ImageFormatKind::Png;
                encoded_bytes = out.into_inner();
            }
        }
    }

    let dim_label = match (width, height) {
        (Some(w), Some(h)) => format!("{w} × {h}"),
        _ => s.vector_unknown.to_string(),
    };

    let use_browser_svg =
        format == ImageFormatKind::Svg && svg_requires_browser_renderer(&encoded_bytes);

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
            label: s.fit.to_string(),
            tooltip: Some(s.reset_svg_zoom_tip.to_string()),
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
            label: None,
            tooltip: Some(s.rotate_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::plugin("rotate_cw"),
        });
        v.header_items.push(HeaderItem::Button {
            id: "checkerboard".to_string(),
            icon: Some(IconToken::Grid2x2),
            label: None,
            tooltip: Some(s.checkerboard_tip.to_string()),
            active: session.checkerboard,
            primary: false,
            disabled: false,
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

        let rotate_action = if format == ImageFormatKind::Svg {
            EventTarget::host(HostEffect::MediaRotateCw {
                media_id: "img-main".to_string(),
            })
        } else {
            EventTarget::plugin("rotate_cw")
        };

        v.header_items.push(HeaderItem::Stepper {
            id: "img-zoom".to_string(),
            label: s.fit.to_string(),
            tooltip: Some(s.reset_zoom_tip.to_string()),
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
            id: "rotate".to_string(),
            icon: Some(IconToken::RotateCw),
            label: None,
            tooltip: Some(s.rotate_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: rotate_action.clone(),
        });
        v.header_items.push(HeaderItem::Button {
            id: "checkerboard".to_string(),
            icon: Some(IconToken::Grid2x2),
            label: None,
            tooltip: Some(s.checkerboard_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::host(HostEffect::MediaToggleCheckerboard {
                media_id: "img-main".to_string(),
            }),
        });

        v.context_menu.push(ContextMenuItem::Action {
            label: s.ctx_copy_image.to_string(),
            icon: Some(IconToken::Copy),
            action: EventTarget::host(HostEffect::CopyBlobImage {
                blob_id: "image".to_string(),
                format,
            }),
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: s.ctx_reset_zoom.to_string(),
            icon: Some(IconToken::Eye),
            action: EventTarget::host(HostEffect::MediaReset {
                media_id: "img-main".to_string(),
            }),
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: s.ctx_rotate_cw.to_string(),
            icon: Some(IconToken::RotateCw),
            action: rotate_action,
        });
        v.context_menu.push(ContextMenuItem::Action {
            label: s.ctx_checkerboard.to_string(),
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
        InspectorField::kv(s.prop_format, display_format_label),
        InspectorField::kv(s.prop_dimensions, dim_label),
        InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
        InspectorField::kv(
            "MIME",
            probe
                .mime
                .clone()
                .unwrap_or_else(|| format!("image/{}", display_format_label.to_ascii_lowercase())),
        ),
    ];
    if let Some(exif) = exif_note {
        fields.push(InspectorField::kv(s.prop_orientation, exif));
    }
    view.inspector_sections.push(InspectorSection {
        id: "image-details".to_string(),
        title: s.inspector_title.to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
}

/// Self-contained interactive HTML stage emitted ONLY for complex SVGs using browser-only
/// features (`<foreignObject>`, CSS `var(--)`, `color-mix()`, SMIL animations) via `UiNode::WebFrame`.
/// Signals `window.ipc.postMessage('glimpse:ready')` after the first painted frame so the host
/// reveals the WebView with zero flash.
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
    const next = Math.max(0.15, Math.min(16, cur * (dir > 0 ? 1.18 : 1 / 1.18)));
    scale = next;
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

/// Performs lossless vector rotation of an SVG document by `(quarters % 4) * 90` degrees clockwise
/// by rewriting root `viewBox`/`width`/`height` and wrapping inner elements in a `<g transform>`.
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
    // Preserve XML prolog/comments before `<svg` and all non-dimension attributes on `<svg ...>`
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
                    // Self-closing `<svg .../>` has no inner body to wrap.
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

/// Strips `viewBox`, `width`, and `height` attributes from an `<svg ...>` attribute string while
/// leaving namespaces (`xmlns`, `xmlns:xlink`), `id`, `class`, etc. intact.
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

/// Returns `true` when an SVG uses modern browser-only features (`<foreignObject>`, CSS variables,
/// `color-mix()`, SMIL animations, `<script>`, `@import`, `@keyframes`) that pure-Rust `usvg/resvg`
/// cannot faithfully render, routing it on demand to `UiNode::WebFrame`.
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

/// Pure-Rust JPEG APP1 EXIF Orientation tag (`0x0112`) reader.
/// Returns values 1..=8 when present.
fn parse_jpeg_exif_orientation(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 12 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            break;
        }
        // Skip fill 0xFF bytes
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        // Start of Scan / End of Image — stop scanning headers
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        if marker == 0xE1 && seg_len >= 16 {
            let payload = &bytes[pos + 2..pos + seg_len];
            if payload.starts_with(b"Exif\0\0") {
                return parse_tiff_orientation(&payload[6..]);
            }
        }
        pos += seg_len;
    }
    None
}

fn parse_tiff_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 14 {
        return None;
    }
    let little_endian = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let s = tiff.get(off..off + 2)?;
        Some(if little_endian {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if little_endian {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    if read_u16(2)? != 42 {
        return None;
    }
    let ifd0 = read_u32(4)? as usize;
    let count = read_u16(ifd0)? as usize;
    for i in 0..count.min(64) {
        let entry_off = ifd0 + 2 + i * 12;
        let tag = read_u16(entry_off)?;
        if tag == 0x0112 {
            return read_u16(entry_off + 8);
        }
    }
    None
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
    fn decodes_png_dimensions_and_payload() {
        let dir = std::env::temp_dir().join(format!("glimpse-img-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.png");

        let img = ImageBuffer::from_pixel(12, 8, Rgba([255u8, 0, 128, 255]));
        img.save(&path).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let ctx = glimpse_plugin_sdk::RenderContext::default();
        let view = open_image(&probe, &ImageSession::default(), &ctx, &CancelToken::new()).unwrap();
        match &view.body {
            UiNode::MediaStage {
                width,
                height,
                source: MediaSource::Blob { blob_id, format },
                ..
            } => {
                assert_eq!(*width, Some(12));
                assert_eq!(*height, Some(8));
                assert_eq!(*format, ImageFormatKind::Png);
                assert!(!view.blobs.get(blob_id).unwrap().is_empty());
            }
            other => panic!("expected MediaStage body, got {other:?}"),
        }

        // Complex SVG routes to UiNode::WebFrame; simple SVG stays 100% GPUI MediaStage!
        let simple_svg = dir.join("simple.svg");
        fs::write(
            &simple_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="24" fill="#2563eb"/></svg>"##,
        )
        .unwrap();
        let simple_view = open_image(
            &FileProbe::from_path(&simple_svg).unwrap(),
            &ImageSession::default(),
            &ctx,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(simple_view.body, UiNode::MediaStage { .. }));

        let complex_svg = dir.join("complex.svg");
        fs::write(
            &complex_svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><foreignObject width="120" height="30"><div>Mermaid</div></foreignObject></svg>"#,
        )
        .unwrap();
        let complex_view = open_image(
            &FileProbe::from_path(&complex_svg).unwrap(),
            &ImageSession::default(),
            &ctx,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(complex_view.body, UiNode::WebFrame { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_svg_viewbox_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120"><rect/></svg>"#;
        assert_eq!(parse_svg_dimensions(svg), (Some(240), Some(120)));
        assert!(!svg_requires_browser_renderer(svg));

        let complex = br#"<svg viewBox="0 0 400 200"><foreignObject width="100" height="24"><div>Node</div></foreignObject></svg>"#;
        assert!(svg_requires_browser_renderer(complex));
    }

    #[test]
    fn rotates_svg_losslessly_and_swaps_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" viewBox="-4 -6 240 120"><rect width="200" height="80"/></svg>"#;
        let (r90, w90, h90) = rotate_svg_bytes(svg, 1).expect("90-deg SVG rotation");
        assert_eq!((w90, h90), (120, 240));
        let s90 = String::from_utf8(r90).unwrap();
        assert!(s90.contains(r#"xmlns="http://www.w3.org/2000/svg""#));
        assert!(s90.contains(r#"width="120" height="240""#));
        assert!(s90.contains("rotate(90)"));
        assert!(s90.contains("<rect width=\"200\" height=\"80\"/>"));

        let (r180, w180, h180) = rotate_svg_bytes(svg, 2).expect("180-deg SVG rotation");
        assert_eq!((w180, h180), (240, 120));
        assert!(String::from_utf8(r180).unwrap().contains("rotate(180)"));

        let (r270, w270, h270) = rotate_svg_bytes(svg, 3).expect("270-deg SVG rotation");
        assert_eq!((w270, h270), (120, 240));
        assert!(String::from_utf8(r270).unwrap().contains("rotate(270)"));
    }

    #[test]
    fn parses_jpeg_exif_orientation_tag() {
        // Minimal JPEG SOI + APP1 Exif (little-endian TIFF with 1 IFD0 entry: tag 0x0112 = 6)
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x22];
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(b"II"); // little-endian
        jpeg.extend_from_slice(&42u16.to_le_bytes());
        jpeg.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
        jpeg.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        jpeg.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
        jpeg.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        jpeg.extend_from_slice(&1u32.to_le_bytes()); // count
        jpeg.extend_from_slice(&6u16.to_le_bytes()); // value = 6 (Rotate 90 CW)
        jpeg.extend_from_slice(&0u16.to_le_bytes());
        jpeg.extend_from_slice(&0u32.to_le_bytes()); // next IFD offset = 0
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(parse_jpeg_exif_orientation(&jpeg), Some(6));
    }
}
