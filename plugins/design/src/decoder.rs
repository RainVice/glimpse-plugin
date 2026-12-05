use std::{fs, io::Read, sync::Arc};

use anyhow::{Result, bail};
use flate2::read::GzDecoder;
use glimpse_plugin_common::{
    CommonKey, common_str, locale_of, tr,
    ui::{kv_section, notice_card},
    zip_util::extract_first_matching_entry,
};
use glimpse_plugin_sdk::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, HeaderItem, HostBridge, HostEffect,
    IconToken, ImageFormatKind, Locale, MediaSource, PluginView, RenderContext, StatusItem, UiNode,
    UiTone, format_bytes,
};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use image::{
    ColorType, DynamicImage, ImageEncoder, ImageFormat, RgbaImage, codecs::png::PngEncoder,
};
use serde_json::Value;

const MAX_DESIGN_THUMB_BYTES: usize = 24 * 1024 * 1024;
const MAX_DESIGN_SCAN_BYTES: usize = 32 * 1024 * 1024;

const ZIP_THUMB_SPECS: &[(&str, &str, &[&str])] = &[
    ("fig", "Figma Design", &["thumbnail.png", "canvas.png"]),
    (
        "sketch",
        "Sketch Document",
        &["previews/preview.png", "preview.png"],
    ),
    (
        "xmind",
        "XMind Mind Map",
        &["Thumbnails/thumbnail.png", "thumbnail.png"],
    ),
    ("kra", "Krita Document", &["mergedimage.png", "preview.png"]),
    (
        "xd",
        "Adobe XD",
        &["thumbnail.png", "rendition.png", "preview.png"],
    ),
    (
        "cdr",
        "CorelDRAW",
        &[
            "metadata/thumbnails/thumbnail.png",
            "previews/thumbnail.png",
            "thumbnail.png",
        ],
    ),
    (
        "pip",
        "Pixso Design",
        &["thumbnail.png", "preview.png", "canvas.png"],
    ),
    (
        "pix",
        "Pixso Design",
        &["thumbnail.png", "preview.png", "canvas.png"],
    ),
];

struct ExtractedDesign {
    kind_label: &'static str,
    source_desc: String,
    image_bytes: Option<Vec<u8>>,
    extra_fields: Vec<(String, String)>,
}

pub fn open_design(
    probe: &FileProbe,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("design plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("design preview cancelled");
    }
    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");

    let mut extracted =
        if let Some(&(_, label, candidates)) = ZIP_THUMB_SPECS.iter().find(|(e, _, _)| *e == ext) {
            extract_zip_design(probe, label, candidates)?
        } else {
            match ext {
                "pdn" => extract_pdn(probe)?,
                "afdesign" => extract_embedded_png(probe, "Affinity Designer")?,
                "afphoto" => extract_embedded_png(probe, "Affinity Photo")?,
                "clip" => extract_embedded_png(probe, "Clip Studio Paint")?,
                "ai" => extract_illustrator_ai(probe)?,
                "blend" => extract_blender(probe)?,
                "lottie" => extract_lottie(probe)?,
                _ => bail!("unsupported design file `.{ext}`"),
            }
        };

    let Some(encoded_bytes) = extracted.image_bytes.take() else {
        let no_thumb = tr(
            locale,
            "此设计文件内未找到嵌入式缩略图，可查看右侧元数据或按 Enter 用默认应用打开。",
            "此設計檔案內未找到內嵌縮圖，可檢視右側中繼資料或按 Enter 以預設應用開啟。",
            "埋め込みサムネイルが見つかりませんでした。右側のメタデータを確認するか、既定のアプリで開いてください。",
            "No embedded preview thumbnail found. Inspect metadata or press Enter to open externally.",
        );
        let body = notice_card(
            IconToken::Image,
            extracted.kind_label,
            no_thumb,
            UiTone::Muted,
        );
        let mut view = PluginView::new("dev.glimpse.design", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!(
            "{} · {}",
            extracted.kind_label,
            format_bytes(probe.file_size)
        ));
        add_design_inspector(&mut view, probe, &extracted, locale);
        return Ok(view);
    };

    let format = if encoded_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormatKind::Jpeg
    } else {
        ImageFormatKind::Png
    };
    let dims = image::ImageReader::new(std::io::Cursor::new(&encoded_bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());

    let caption = match locale {
        Locale::ZhCn | Locale::ZhTw => format!("提取自 {}", extracted.source_desc),
        Locale::Ja => format!("{} から抽出", extracted.source_desc),
        Locale::En => format!("Extracted from {}", extracted.source_desc),
    };
    let body = UiNode::MediaStage {
        id: "design-thumb".to_string(),
        source: MediaSource::Blob {
            blob_id: "thumbnail".to_string(),
            format,
        },
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        interactive: true,
        max_height: None,
        caption: Some(caption),
        on_click: None,
    };

    let mut view = PluginView::new("dev.glimpse.design", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{} · {} · {}",
        extracted.kind_label,
        tr(
            locale,
            "内置预览",
            "內嵌預覽",
            "埋め込みプレビュー",
            "Embedded Preview"
        ),
        format_bytes(probe.file_size)
    ));
    view.blobs.insert("thumbnail".to_string(), encoded_bytes);
    view.default_copy = Some(DefaultCopy::BlobImage {
        blob_id: "thumbnail".to_string(),
        format,
    });

    view.header_items.push(HeaderItem::Stepper {
        id: "design-zoom".to_string(),
        label: tr(locale, "适应", "符合", "全体表示", "Fit").to_string(),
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
            media_id: "design-thumb".to_string(),
            delta: -1,
        }),
        on_reset: Some(EventTarget::host(HostEffect::MediaReset {
            media_id: "design-thumb".to_string(),
        })),
        on_inc: EventTarget::host(HostEffect::MediaZoom {
            media_id: "design-thumb".to_string(),
            delta: 1,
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
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::MediaToggleCheckerboard {
            media_id: "design-thumb".to_string(),
        }),
    });

    let mut fmt_st = StatusItem::left("design-fmt", extracted.kind_label);
    fmt_st.priority = 10;
    view.status_items.push(fmt_st);
    if let Some((w, h)) = dims {
        let mut dim_st = StatusItem::left("design-dim", format!("{w} × {h}"));
        dim_st.priority = 20;
        view.status_items.push(dim_st);
    }

    add_design_inspector(&mut view, probe, &extracted, locale);
    Ok(view)
}

fn add_design_inspector(
    view: &mut PluginView,
    probe: &FileProbe,
    extracted: &ExtractedDesign,
    locale: Locale,
) {
    let mut fields = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            extracted.kind_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
        (
            tr(
                locale,
                "预览来源",
                "預覽來源",
                "プレビュー元",
                "Preview Source",
            )
            .to_string(),
            extracted.source_desc.clone(),
        ),
    ];
    fields.extend(extracted.extra_fields.clone());
    view.inspector_sections.push(kv_section(
        "design-details",
        tr(
            locale,
            "设计文件",
            "設計檔案",
            "デザインファイル",
            "Design File",
        ),
        20,
        fields,
    ));
}

fn extract_zip_design(
    probe: &FileProbe,
    label: &'static str,
    candidates: &[&str],
) -> Result<ExtractedDesign> {
    let found = extract_first_matching_entry(&probe.path, candidates, MAX_DESIGN_THUMB_BYTES)?;
    match found {
        Some((name, bytes)) => Ok(ExtractedDesign {
            kind_label: label,
            source_desc: name,
            image_bytes: Some(bytes),
            extra_fields: Vec::new(),
        }),
        None => Ok(ExtractedDesign {
            kind_label: label,
            source_desc: "ZIP container".to_string(),
            image_bytes: None,
            extra_fields: Vec::new(),
        }),
    }
}

/// Paint.NET `.pdn` header starts with `PDN3` + 3-byte LE XML length + UTF-8 XML containing `<thumb png="BASE64"/>`.
fn extract_pdn(probe: &FileProbe) -> Result<ExtractedDesign> {
    let raw = read_prefix(&probe.path, 4 * 1024 * 1024)?;
    let mut img = None;
    let mut extra = Vec::new();
    if raw.starts_with(b"PDN3") && raw.len() > 16 {
        let xml_len = (raw[4] as usize) | ((raw[5] as usize) << 8) | ((raw[6] as usize) << 16);
        let xml = String::from_utf8_lossy(&raw[7..raw.len().min(7 + xml_len)]);
        if let Some(b64) = extract_xml_attr(&xml, "png") {
            img = base64_decode(&b64);
        }
        if let Some(w) = extract_xml_attr(&xml, "width")
            && let Some(h) = extract_xml_attr(&xml, "height")
        {
            extra.push(("Canvas".to_string(), format!("{w} × {h}")));
        }
        if let Some(layers) = extract_xml_attr(&xml, "layers") {
            extra.push(("Layers".to_string(), layers));
        }
    }
    Ok(ExtractedDesign {
        kind_label: "Paint.NET (PDN)",
        source_desc: "PDN3 XML <thumb>".to_string(),
        image_bytes: img,
        extra_fields: extra,
    })
}

/// Scans binary design files (Affinity `.afdesign`/`.afphoto`, Clip Studio `.clip`) for the largest
/// valid embedded PNG stream (`\x89PNG\r\n\x1a\n .. IEND`).
fn extract_embedded_png(probe: &FileProbe, label: &'static str) -> Result<ExtractedDesign> {
    let raw = read_prefix(&probe.path, MAX_DESIGN_SCAN_BYTES)?;
    let png = find_largest_embedded_png(&raw);
    Ok(ExtractedDesign {
        kind_label: label,
        source_desc: "Embedded PNG chunk".to_string(),
        image_bytes: png,
        extra_fields: Vec::new(),
    })
}

fn find_largest_embedded_png(bytes: &[u8]) -> Option<Vec<u8>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0usize;
    while i + 32 < bytes.len() {
        if &bytes[i..i + 8] == SIG {
            let mut pos = i + 8;
            while pos + 12 <= bytes.len() {
                let len = u32::from_be_bytes([
                    bytes[pos],
                    bytes[pos + 1],
                    bytes[pos + 2],
                    bytes[pos + 3],
                ]) as usize;
                let kind = &bytes[pos + 4..pos + 8];
                let next = pos.saturating_add(12).saturating_add(len);
                if next > bytes.len() || next <= pos {
                    break;
                }
                if kind == b"IEND" {
                    let span = next - i;
                    if span >= 256 && best.is_none_or(|(bs, be)| span > (be - bs)) {
                        best = Some((i, next));
                    }
                    i = next;
                    break;
                }
                pos = next;
            }
        }
        i += 1;
    }
    best.map(|(s, e)| bytes[s..e].to_vec())
}

/// Adobe Illustrator `.ai` files saved with PDF compatibility start with `%PDF-`; render page 1 with `hayro`.
fn extract_illustrator_ai(probe: &FileProbe) -> Result<ExtractedDesign> {
    let raw = read_prefix(&probe.path, MAX_DESIGN_SCAN_BYTES)?;
    let mut img = None;
    let mut extra = Vec::new();
    if let Some(pdf_pos) = raw.windows(5).position(|w| w == b"%PDF-")
        && let Ok(pdf) = Pdf::new(Arc::new(raw[pdf_pos..].to_vec()))
    {
        let pages = pdf.pages();
        extra.push(("Artboards / Pages".to_string(), pages.len().to_string()));
        if let Some(page) = pages.first() {
            let (raw_w, raw_h) = page.render_dimensions();
            let scale = (1440.0 / raw_w.max(raw_h).max(1.0)).clamp(1.0, 2.0);
            let pixmap = render(
                page,
                &RenderCache::new(),
                &InterpreterSettings::default(),
                &RenderSettings::default(),
                &PixmapSettings {
                    x_scale: scale,
                    y_scale: scale,
                    bg_color: WHITE,
                },
            );
            let mut png = Vec::new();
            if PngEncoder::new(&mut png)
                .write_image(
                    pixmap.data_as_u8_slice(),
                    u32::from(pixmap.width()),
                    u32::from(pixmap.height()),
                    ColorType::Rgba8.into(),
                )
                .is_ok()
            {
                img = Some(png);
            }
        }
    }
    Ok(ExtractedDesign {
        kind_label: "Adobe Illustrator (AI)",
        source_desc: "PDF compatibility stream (Page 1)".to_string(),
        image_bytes: img,
        extra_fields: extra,
    })
}

/// Blender `.blend` header + `TEST` thumbnail block decoder (supports raw & gzip-compressed `.blend`).
fn extract_blender(probe: &FileProbe) -> Result<ExtractedDesign> {
    let raw = read_prefix(&probe.path, 4 * 1024 * 1024)?;
    let data = if raw.starts_with(&[0x1F, 0x8B]) {
        let mut dec = GzDecoder::new(&raw[..]);
        let mut out = Vec::new();
        (&mut dec).take(4 * 1024 * 1024).read_to_end(&mut out)?;
        out
    } else {
        raw
    };
    let mut extra = Vec::new();
    let mut img = None;
    if data.len() >= 12 && &data[0..7] == b"BLENDER" {
        let ptr_size = if data[7] == b'-' { 8usize } else { 4usize };
        let little_endian = data[8] == b'v';
        let ver = String::from_utf8_lossy(&data[9..12]).to_string();
        extra.push((
            "Blender Version".to_string(),
            format!("{}.{}", &ver[..1], &ver[1..]),
        ));
        extra.push(("Pointer Size".to_string(), format!("{}-bit", ptr_size * 8)));

        let hdr_size = 4 + 4 + ptr_size + 4 + 4;
        let mut pos = 12usize;
        while pos + hdr_size <= data.len() {
            let code = &data[pos..pos + 4];
            let block_len = if little_endian {
                u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize
            } else {
                u32::from_be_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize
            };
            let body_start = pos + hdr_size;
            let body_end = body_start.saturating_add(block_len);
            if body_end > data.len() {
                break;
            }
            if code == b"TEST" && block_len >= 12 {
                let body = &data[body_start..body_end];
                let w = if little_endian {
                    u32::from_le_bytes(body[0..4].try_into().unwrap())
                } else {
                    u32::from_be_bytes(body[0..4].try_into().unwrap())
                };
                let h = if little_endian {
                    u32::from_le_bytes(body[4..8].try_into().unwrap())
                } else {
                    u32::from_be_bytes(body[4..8].try_into().unwrap())
                };
                let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
                if w > 0 && h > 0 && w <= 2048 && h <= 2048 && body.len() >= 8 + expected {
                    // Blender stores thumbnail bottom-to-top RGBA; flip vertically
                    let pixels = &body[8..8 + expected];
                    let row_bytes = (w as usize) * 4;
                    let mut flipped = Vec::with_capacity(expected);
                    for row in (0..h as usize).rev() {
                        flipped.extend_from_slice(&pixels[row * row_bytes..(row + 1) * row_bytes]);
                    }
                    if let Some(rgba) = RgbaImage::from_raw(w, h, flipped) {
                        let mut png = std::io::Cursor::new(Vec::new());
                        if DynamicImage::ImageRgba8(rgba)
                            .write_to(&mut png, ImageFormat::Png)
                            .is_ok()
                        {
                            img = Some(png.into_inner());
                        }
                    }
                }
                break;
            }
            if code == b"ENDB" {
                break;
            }
            pos = body_end;
        }
    }
    Ok(ExtractedDesign {
        kind_label: "Blender Scene (.blend)",
        source_desc: "BLENDER TEST thumbnail".to_string(),
        image_bytes: img,
        extra_fields: extra,
    })
}

/// Lottie / dotLottie extractor (handles both `.lottie` ZIP packages and raw Lottie JSON).
fn extract_lottie(probe: &FileProbe) -> Result<ExtractedDesign> {
    let raw = read_prefix(&probe.path, 8 * 1024 * 1024)?;
    let mut img = None;
    let mut json_bytes = None;
    if raw.starts_with(b"PK\x03\x04") {
        if let Ok(Some((_, thumb))) = extract_first_matching_entry(
            &probe.path,
            &["preview.png", "thumbnail.png", "*.png"],
            MAX_DESIGN_THUMB_BYTES,
        ) {
            img = Some(thumb);
        }
        if let Ok(Some((_, anim))) = extract_first_matching_entry(
            &probe.path,
            &["animations/*.json", "*.json"],
            4 * 1024 * 1024,
        ) {
            json_bytes = Some(anim);
        }
    } else {
        json_bytes = Some(raw);
    }

    let mut extra = Vec::new();
    if let Some(jb) = json_bytes
        && let Ok(val) = serde_json::from_slice::<Value>(&jb)
    {
        if let Some(nm) = val.get("nm").and_then(Value::as_str) {
            extra.push(("Name".to_string(), nm.to_string()));
        }
        if let (Some(w), Some(h)) = (
            val.get("w").and_then(Value::as_f64),
            val.get("h").and_then(Value::as_f64),
        ) {
            extra.push(("Dimensions".to_string(), format!("{w:.0} × {h:.0}")));
        }
        if let Some(fr) = val.get("fr").and_then(Value::as_f64) {
            extra.push(("Frame Rate".to_string(), format!("{fr:.1} fps")));
            if let (Some(ip), Some(op)) = (
                val.get("ip").and_then(Value::as_f64),
                val.get("op").and_then(Value::as_f64),
            ) && fr > 0.0
            {
                extra.push(("Duration".to_string(), format!("{:.2}s", (op - ip) / fr)));
            }
        }
        if let Some(layers) = val.get("layers").and_then(Value::as_array) {
            extra.push(("Layers".to_string(), layers.len().to_string()));
        }
    }

    Ok(ExtractedDesign {
        kind_label: "Lottie Animation",
        source_desc: "dotLottie / JSON".to_string(),
        image_bytes: img,
        extra_fields: extra,
    })
}

fn read_prefix(path: &std::path::Path, max_bytes: usize) -> Result<Vec<u8>> {
    let mut f = fs::File::open(path)?;
    let mut buf = Vec::new();
    (&mut f).take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn extract_xml_attr(xml: &str, attr: &str) -> Option<String> {
    let pat = format!("{attr}=\"");
    let start = xml.find(&pat)? + pat.len();
    let end = xml[start..].find('"')?;
    Some(xml[start..start + end].to_string())
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_pdn_and_blender_and_lottie_metadata() {
        let dir = std::env::temp_dir().join(format!("glimpse-design-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Synthetic Lottie JSON
        let lottie_path = dir.join("anim.lottie");
        fs::write(
            &lottie_path,
            r#"{"nm":"Spinner","w":512,"h":512,"fr":60,"ip":0,"op":120,"layers":[{},{}]}"#,
        )
        .unwrap();
        let view = open_design(
            &FileProbe::from_path(&lottie_path).unwrap(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.subtitle.as_deref().unwrap_or("").contains("Lottie"));
        assert!(!view.inspector_sections.is_empty());

        // Synthetic Blender .blend with 2x2 TEST thumbnail
        let blend_path = dir.join("scene.blend");
        let mut blend = b"BLENDER-v306".to_vec();
        blend.extend_from_slice(b"TEST");
        blend.extend_from_slice(&(8u32 + 16).to_le_bytes()); // size = 24
        blend.extend_from_slice(&[0u8; 8]); // old pointer
        blend.extend_from_slice(&0u32.to_le_bytes()); // sdna
        blend.extend_from_slice(&1u32.to_le_bytes()); // count
        blend.extend_from_slice(&2u32.to_le_bytes()); // width = 2
        blend.extend_from_slice(&2u32.to_le_bytes()); // height = 2
        blend.extend_from_slice(&[255u8; 16]); // 2x2 white RGBA
        fs::write(&blend_path, blend).unwrap();
        let bview = open_design(
            &FileProbe::from_path(&blend_path).unwrap(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(
            bview.body,
            UiNode::MediaStage {
                width: Some(2),
                height: Some(2),
                ..
            }
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
