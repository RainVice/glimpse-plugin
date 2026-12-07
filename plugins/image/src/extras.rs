//! Extended image decoders & metadata extractors for `plugins/image`:
//! - Camera RAW embedded full-size JPEG extractor (CR2/CR3/NEF/ARW/DNG/ORF/RW2/RAF/PEF)
//! - Pure-Rust Aseprite (`.ase` / `.aseprite`) first-frame composite renderer
//! - Pure-Rust Excalidraw (`.excalidraw`) vector SVG renderer
//! - Full camera EXIF Inspector via `kamadak-exif`
//! - Stable Diffusion / ComfyUI / NovelAI AI generation prompt Inspector

use std::io::{Cursor, Read};

use anyhow::{Result, bail};
use exif::{In, Tag};
use flate2::read::ZlibDecoder;
use glimpse_plugin_common::{tr, ui::html_escape};
use glimpse_plugin_sdk::{InspectorField, InspectorSection, Locale};
use image::{DynamicImage, ImageFormat, RgbaImage};
use serde_json::Value;

/// Scans a camera RAW file (CR2/CR3/NEF/ARW/DNG/ORF/RW2/RAF/PEF) and returns the largest valid
/// embedded JPEG preview image (`FF D8 FF .. FF D9`).
pub fn extract_camera_raw_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0usize;
    let len = bytes.len();

    while i + 4 < len {
        if bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF {
            let marker = bytes[i + 3];
            // Valid JPEG start segment immediately following SOI (APP0..APP15, DQT, DHT, SOF0..2)
            if matches!(marker, 0xE0..=0xEF | 0xDB | 0xC4 | 0xC0..=0xC2)
                && let Some(end) = find_jpeg_end(bytes, i)
            {
                let span = end - i;
                // Prefer the largest embedded JPEG preview (skip tiny 160x120 thumbnails when a full preview exists)
                if span >= 2048 && best.is_none_or(|(bs, be)| span > (be - bs)) {
                    best = Some((i, end));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }

    best.map(|(s, e)| bytes[s..e].to_vec())
}

fn find_jpeg_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start + 2;
    let mut saw_sos = false;
    while pos + 2 <= bytes.len() {
        if !saw_sos {
            if bytes[pos] != 0xFF {
                return None;
            }
            while pos < bytes.len() && bytes[pos] == 0xFF {
                pos += 1;
            }
            if pos >= bytes.len() {
                return None;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0xD9 {
                return Some(pos);
            }
            if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
                continue;
            }
            if pos + 2 > bytes.len() {
                return None;
            }
            let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > bytes.len() {
                return None;
            }
            pos += seg_len;
            if marker == 0xDA {
                saw_sos = true;
            }
        } else {
            // Inside entropy-coded scan: look for unstuffed FF D9 (EOI)
            if bytes[pos] == 0xFF && pos + 1 < bytes.len() {
                let next = bytes[pos + 1];
                if next == 0xD9 {
                    return Some(pos + 2);
                }
                if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                    pos += 2;
                    continue;
                }
            }
            pos += 1;
        }
    }
    None
}

/// Pure-Rust Aseprite (`.ase` / `.aseprite`) decoder rendering Frame 1 as PNG.
/// Returns `(png_bytes, width, height, frame_count)`.
pub fn decode_aseprite_first_frame(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32, u16)> {
    if bytes.len() < 128 {
        bail!("truncated Aseprite header");
    }
    let magic = u16::from_le_bytes([bytes[4], bytes[5]]);
    if magic != 0xA5E0 {
        bail!("invalid Aseprite magic (expected 0xA5E0)");
    }
    let frames = u16::from_le_bytes([bytes[6], bytes[7]]);
    let width = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    let height = u16::from_le_bytes([bytes[10], bytes[11]]) as u32;
    let color_depth = u16::from_le_bytes([bytes[12], bytes[13]]);
    let transparent_idx = bytes[28];

    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        bail!("invalid Aseprite canvas dimensions ({width}x{height})");
    }
    if bytes.len() < 128 + 16 {
        bail!("Aseprite file has no frame data");
    }

    let frame_magic = u16::from_le_bytes([bytes[132], bytes[133]]);
    if frame_magic != 0xF1FA {
        bail!("invalid Aseprite frame magic");
    }
    let old_chunks = u16::from_le_bytes([bytes[134], bytes[135]]) as u32;
    let new_chunks = u32::from_le_bytes([bytes[140], bytes[141], bytes[142], bytes[143]]);
    let chunk_count = if new_chunks != 0 {
        new_chunks
    } else {
        old_chunks
    };

    let mut palette = vec![[0u8, 0, 0, 255]; 256];
    let mut canvas = vec![0u8; (width * height * 4) as usize];
    let mut pos = 128 + 16;

    for _ in 0..chunk_count.min(4096) {
        if pos + 6 > bytes.len() {
            break;
        }
        let chunk_size =
            u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                as usize;
        let chunk_type = u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]);
        if chunk_size < 6 || pos + chunk_size > bytes.len() {
            break;
        }
        let body = &bytes[pos + 6..pos + chunk_size];
        match chunk_type {
            // New Palette Chunk (0x2019)
            0x2019 if body.len() >= 20 => {
                let first = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
                let last = u32::from_le_bytes([body[8], body[9], body[10], body[11]]) as usize;
                let mut p = 20usize;
                for slot in palette.iter_mut().take(last.min(255) + 1).skip(first) {
                    if p + 6 > body.len() {
                        break;
                    }
                    let flags = u16::from_le_bytes([body[p], body[p + 1]]);
                    *slot = [body[p + 2], body[p + 3], body[p + 4], body[p + 5]];
                    p += 6;
                    if (flags & 1) != 0 && p + 2 <= body.len() {
                        let name_len = u16::from_le_bytes([body[p], body[p + 1]]) as usize;
                        p = p.saturating_add(2 + name_len);
                    }
                }
            }
            // Old Palette Chunk (0x0004)
            0x0004 if body.len() >= 2 => {
                let packets = u16::from_le_bytes([body[0], body[1]]);
                let mut p = 2usize;
                let mut idx = 0usize;
                for _ in 0..packets {
                    if p + 2 > body.len() {
                        break;
                    }
                    idx += body[p] as usize;
                    let count = if body[p + 1] == 0 {
                        256
                    } else {
                        body[p + 1] as usize
                    };
                    p += 2;
                    for _ in 0..count {
                        if p + 3 > body.len() || idx >= 256 {
                            break;
                        }
                        palette[idx] = [body[p], body[p + 1], body[p + 2], 255];
                        idx += 1;
                        p += 3;
                    }
                }
            }
            // Cel Chunk (0x2005)
            0x2005 if body.len() >= 20 => {
                let cel_x = i16::from_le_bytes([body[2], body[3]]) as i32;
                let cel_y = i16::from_le_bytes([body[4], body[5]]) as i32;
                let opacity = body[6];
                let cel_type = u16::from_le_bytes([body[7], body[8]]);
                if cel_type == 0 || cel_type == 2 {
                    let cw = u16::from_le_bytes([body[16], body[17]]) as u32;
                    let ch = u16::from_le_bytes([body[18], body[19]]) as u32;
                    let bpp = (color_depth / 8).max(1) as usize;
                    let expected = (cw as usize)
                        .saturating_mul(ch as usize)
                        .saturating_mul(bpp);
                    if expected > 0 && expected <= 32 * 1024 * 1024 {
                        let raw_pixels = if cel_type == 0 {
                            body.get(20..20 + expected).map(|s| s.to_vec())
                        } else {
                            let mut dec = ZlibDecoder::new(&body[20..]);
                            let mut buf = Vec::with_capacity(expected.min(1024 * 1024));
                            (&mut dec)
                                .take(expected as u64 + 1)
                                .read_to_end(&mut buf)
                                .ok()
                                .map(|_| buf)
                        };
                        if let Some(px) = raw_pixels {
                            blit_ase_cel(
                                &mut AseCanvas {
                                    pixels: &mut canvas,
                                    width,
                                    height,
                                    color_depth,
                                    transparent_idx,
                                    palette: &palette,
                                },
                                &AseCel {
                                    pixels: &px,
                                    width: cw,
                                    height: ch,
                                    x: cel_x,
                                    y: cel_y,
                                    opacity,
                                },
                            );
                        }
                    }
                }
            }
            _ => {}
        }
        pos += chunk_size;
    }

    let img = RgbaImage::from_raw(width, height, canvas)
        .ok_or_else(|| anyhow::anyhow!("Aseprite pixel buffer mismatch"))?;
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img).write_to(&mut png, ImageFormat::Png)?;
    Ok((png.into_inner(), width, height, frames))
}

struct AseCanvas<'a> {
    pixels: &'a mut [u8],
    width: u32,
    height: u32,
    color_depth: u16,
    transparent_idx: u8,
    palette: &'a [[u8; 4]],
}

struct AseCel<'a> {
    pixels: &'a [u8],
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    opacity: u8,
}

fn blit_ase_cel(canvas: &mut AseCanvas<'_>, cel: &AseCel<'_>) {
    let bpp = (canvas.color_depth / 8).max(1) as usize;
    for y in 0..cel.height {
        let dy = cel.y + y as i32;
        if dy < 0 || dy >= canvas.height as i32 {
            continue;
        }
        for x in 0..cel.width {
            let dx = cel.x + x as i32;
            if dx < 0 || dx >= canvas.width as i32 {
                continue;
            }
            let si = ((y * cel.width + x) as usize) * bpp;
            let Some(src) = cel.pixels.get(si..si + bpp) else {
                continue;
            };
            let [r, g, b, mut a] = match canvas.color_depth {
                32 => [src[0], src[1], src[2], src[3]],
                16 => [src[0], src[0], src[0], src[1]],
                8 => {
                    let idx = src[0];
                    if idx == canvas.transparent_idx {
                        [0, 0, 0, 0]
                    } else {
                        canvas.palette[idx as usize]
                    }
                }
                _ => [0, 0, 0, 0],
            };
            a = ((a as u16 * cel.opacity as u16) / 255) as u8;
            if a == 0 {
                continue;
            }
            let di = ((dy as u32 * canvas.width + dx as u32) as usize) * 4;
            let sa = a as f32 / 255.0;
            let da = canvas.pixels[di + 3] as f32 / 255.0;
            let out_a = sa + da * (1.0 - sa);
            if out_a > 0.0 {
                let blend = |sc: u8, dc: u8| -> u8 {
                    (((sc as f32 * sa) + (dc as f32 * da * (1.0 - sa))) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                canvas.pixels[di] = blend(r, canvas.pixels[di]);
                canvas.pixels[di + 1] = blend(g, canvas.pixels[di + 1]);
                canvas.pixels[di + 2] = blend(b, canvas.pixels[di + 2]);
                canvas.pixels[di + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Pure-Rust Excalidraw JSON -> clean vector SVG renderer.
pub fn render_excalidraw_to_svg(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let root: Value = serde_json::from_slice(bytes)?;
    let elements = root
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("Excalidraw JSON missing `elements` array"))?;

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let live: Vec<&Value> = elements
        .iter()
        .filter(|e| !e.get("isDeleted").and_then(Value::as_bool).unwrap_or(false))
        .take(2000)
        .collect();

    for el in &live {
        let x = el.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = el.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let w = el.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let h = el.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        min_x = min_x.min(x.min(x + w));
        min_y = min_y.min(y.min(y + h));
        max_x = max_x.max(x.max(x + w));
        max_y = max_y.max(y.max(y + h));
    }

    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 640.0;
        max_y = 400.0;
    }
    let pad = 32.0;
    let vx = min_x - pad;
    let vy = min_y - pad;
    let vw = (max_x - min_x + pad * 2.0).max(160.0);
    let vh = (max_y - min_y + pad * 2.0).max(120.0);
    let bg = root
        .get("appState")
        .and_then(|s| s.get("viewBackgroundColor"))
        .and_then(Value::as_str)
        .unwrap_or("#ffffff");

    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vx:.1} {vy:.1} {vw:.1} {vh:.1}" width="{}" height="{}"><rect x="{vx:.1}" y="{vy:.1}" width="{vw:.1}" height="{vh:.1}" fill="{}"/>"#,
        vw.round() as u32,
        vh.round() as u32,
        html_escape(bg)
    );

    for el in live {
        let kind = el.get("type").and_then(Value::as_str).unwrap_or("");
        let x = el.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = el.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let w = el.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let h = el.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        let stroke = html_escape(
            el.get("strokeColor")
                .and_then(Value::as_str)
                .unwrap_or("#1e1e1e"),
        );
        let fill_raw = el
            .get("backgroundColor")
            .and_then(Value::as_str)
            .unwrap_or("transparent");
        let fill = if fill_raw == "transparent" {
            "none".to_string()
        } else {
            html_escape(fill_raw)
        };
        let sw = el.get("strokeWidth").and_then(Value::as_f64).unwrap_or(2.0);
        let opacity = el.get("opacity").and_then(Value::as_f64).unwrap_or(100.0) / 100.0;

        match kind {
            "rectangle" => {
                svg.push_str(&format!(
                    r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="6" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}" opacity="{opacity:.2}"/>"#
                ));
            }
            "ellipse" => {
                let cx = x + w * 0.5;
                let cy = y + h * 0.5;
                svg.push_str(&format!(
                    r#"<ellipse cx="{cx:.1}" cy="{cy:.1}" rx="{:.1}" ry="{:.1}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}" opacity="{opacity:.2}"/>"#,
                    (w * 0.5).abs(),
                    (h * 0.5).abs()
                ));
            }
            "diamond" => {
                let pts = format!(
                    "{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}",
                    x + w * 0.5,
                    y,
                    x + w,
                    y + h * 0.5,
                    x + w * 0.5,
                    y + h,
                    x,
                    y + h * 0.5
                );
                svg.push_str(&format!(
                    r#"<polygon points="{pts}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.1}" opacity="{opacity:.2}"/>"#
                ));
            }
            "line" | "arrow" | "freedraw" => {
                if let Some(pts) = el.get("points").and_then(Value::as_array) {
                    let mut d = String::new();
                    for (idx, pt) in pts.iter().enumerate() {
                        if let Some(arr) = pt.as_array()
                            && arr.len() >= 2
                        {
                            let px = x + arr[0].as_f64().unwrap_or(0.0);
                            let py = y + arr[1].as_f64().unwrap_or(0.0);
                            if idx == 0 {
                                d.push_str(&format!("M{px:.1},{py:.1}"));
                            } else {
                                d.push_str(&format!(" L{px:.1},{py:.1}"));
                            }
                        }
                    }
                    if !d.is_empty() {
                        svg.push_str(&format!(
                            r#"<path d="{d}" fill="none" stroke="{stroke}" stroke-width="{sw:.1}" stroke-linecap="round" stroke-linejoin="round" opacity="{opacity:.2}"/>"#
                        ));
                    }
                }
            }
            "text" => {
                let text = el.get("text").and_then(Value::as_str).unwrap_or("");
                let fs = el.get("fontSize").and_then(Value::as_f64).unwrap_or(18.0);
                for (li, line) in text.lines().enumerate() {
                    let ty = y + fs + (li as f64) * fs * 1.25;
                    svg.push_str(&format!(
                        r#"<text x="{x:.1}" y="{ty:.1}" font-family="sans-serif" font-size="{fs:.1}" fill="{stroke}" opacity="{opacity:.2}">{}</text>"#,
                        html_escape(line)
                    ));
                }
            }
            _ => {}
        }
    }

    svg.push_str("</svg>");
    Ok((svg.into_bytes(), vw.round() as u32, vh.round() as u32))
}

/// Full camera EXIF Inspector section powered by `kamadak-exif`.
pub fn extract_exif_section(bytes: &[u8], locale: Locale) -> Option<InspectorSection> {
    let mut cursor = Cursor::new(bytes);
    let exif = exif::Reader::new().read_from_container(&mut cursor).ok()?;
    let mut fields = Vec::new();

    let get_str = |tag: Tag| -> Option<String> {
        exif.get_field(tag, In::PRIMARY)
            .map(|f| f.display_value().with_unit(&exif).to_string())
            .map(|s| s.trim_matches('"').trim().to_string())
            .filter(|s| !s.is_empty())
    };

    if let Some(make) = get_str(Tag::Make) {
        let model = get_str(Tag::Model).unwrap_or_default();
        let cam = if model.is_empty() {
            make
        } else if model
            .to_ascii_lowercase()
            .starts_with(&make.to_ascii_lowercase())
        {
            model
        } else {
            format!("{make} {model}")
        };
        fields.push(InspectorField::kv(
            tr(locale, "相机", "相機", "カメラ", "Camera"),
            cam,
        ));
    } else if let Some(model) = get_str(Tag::Model) {
        fields.push(InspectorField::kv(
            tr(locale, "相机", "相機", "カメラ", "Camera"),
            model,
        ));
    }

    if let Some(lens) = get_str(Tag::LensModel) {
        fields.push(InspectorField::kv(
            tr(locale, "镜头", "鏡頭", "レンズ", "Lens"),
            lens,
        ));
    }
    if let Some(fl) = get_str(Tag::FocalLength) {
        fields.push(InspectorField::kv(
            tr(locale, "焦距", "焦距", "焦点距離", "Focal Length"),
            fl,
        ));
    }
    if let Some(ap) = get_str(Tag::FNumber) {
        fields.push(InspectorField::kv(
            tr(locale, "光圈", "光圈", "絞り", "Aperture"),
            ap,
        ));
    }
    if let Some(exp) = get_str(Tag::ExposureTime) {
        fields.push(InspectorField::kv(
            tr(locale, "快门", "快門", "シャッター", "Shutter"),
            exp,
        ));
    }
    if let Some(iso) = get_str(Tag::PhotographicSensitivity) {
        fields.push(InspectorField::kv("ISO", iso));
    }
    if let Some(dt) = get_str(Tag::DateTimeOriginal).or_else(|| get_str(Tag::DateTime)) {
        fields.push(InspectorField::kv(
            tr(locale, "拍摄时间", "拍攝時間", "撮影日時", "Captured"),
            dt,
        ));
    }
    if let Some(sw) = get_str(Tag::Software) {
        fields.push(InspectorField::kv(
            tr(locale, "软件", "軟體", "ソフトウェア", "Software"),
            sw,
        ));
    }
    if let (Some(lat), Some(lon)) = (
        extract_gps_decimal(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef),
        extract_gps_decimal(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef),
    ) {
        fields.push(InspectorField::copyable(
            "GPS",
            format!("{lat:.6}, {lon:.6}"),
        ));
    }

    if fields.is_empty() {
        return None;
    }

    Some(InspectorSection {
        id: "image-exif".to_string(),
        title: tr(
            locale,
            "拍摄参数 (EXIF)",
            "拍攝參數 (EXIF)",
            "撮影情報 (EXIF)",
            "Camera (EXIF)",
        )
        .to_string(),
        priority: 30,
        fields,
    })
}

fn extract_gps_decimal(exif: &exif::Exif, coord_tag: Tag, ref_tag: Tag) -> Option<f64> {
    let field = exif.get_field(coord_tag, In::PRIMARY)?;
    let exif::Value::Rational(ref vals) = field.value else {
        return None;
    };
    if vals.len() < 3 {
        return None;
    }
    let deg = vals[0].to_f64();
    let min = vals[1].to_f64();
    let sec = vals[2].to_f64();
    let mut dec = deg + min / 60.0 + sec / 3600.0;
    if let Some(rf) = exif.get_field(ref_tag, In::PRIMARY) {
        let s = rf.display_value().to_string();
        if s.contains('S') || s.contains('W') {
            dec = -dec;
        }
    }
    dec.is_finite().then_some(dec)
}

/// Extracts Stable Diffusion (Automatic1111 / Forge), ComfyUI, or NovelAI prompt metadata
/// from PNG `tEXt` / `iTXt` chunks into a copyable Inspector section.
pub fn extract_ai_prompt_section(bytes: &[u8], locale: Locale) -> Option<InspectorSection> {
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return None;
    }
    let mut pos = 8usize;
    let mut params: Option<String> = None;
    let mut comfy_prompt: Option<String> = None;
    let mut software: Option<String> = None;

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(len);
        if body_end + 4 > bytes.len() {
            break;
        }
        let body = &bytes[body_start..body_end];
        if kind == b"tEXt"
            && let Some(nul) = body.iter().position(|&b| b == 0)
        {
            let key = String::from_utf8_lossy(&body[..nul]);
            let val = String::from_utf8_lossy(&body[nul + 1..]).trim().to_string();
            match key.as_ref() {
                "parameters" => params = Some(val),
                "prompt" => comfy_prompt = Some(val),
                "Software" => software = Some(val),
                _ => {}
            }
        } else if kind == b"iTXt"
            && let Some(nul) = body.iter().position(|&b| b == 0)
        {
            let key = String::from_utf8_lossy(&body[..nul]);
            // iTXt: keyword \0 comp_flag comp_method lang \0 translated \0 text
            if nul + 3 < body.len() && body[nul + 1] == 0 {
                let mut p = nul + 3;
                if let Some(n1) = body[p..].iter().position(|&b| b == 0) {
                    p += n1 + 1;
                    if let Some(n2) = body[p..].iter().position(|&b| b == 0) {
                        p += n2 + 1;
                        let val = String::from_utf8_lossy(&body[p..]).trim().to_string();
                        match key.as_ref() {
                            "parameters" => params = Some(val),
                            "prompt" => comfy_prompt = Some(val),
                            _ => {}
                        }
                    }
                }
            }
        } else if kind == b"IEND" {
            break;
        }
        pos = body_end + 4;
    }

    let mut fields = Vec::new();
    if let Some(raw) = params {
        if let Some((pos_p, rest)) = raw.split_once("Negative prompt:") {
            let p = pos_p.trim();
            if !p.is_empty() {
                fields.push(InspectorField::copyable(
                    tr(locale, "正向提示词", "正向提示詞", "プロンプト", "Prompt"),
                    p.chars().take(1200).collect::<String>(),
                ));
            }
            if let Some((neg, meta)) = rest.split_once("\nSteps:") {
                let n = neg.trim();
                if !n.is_empty() {
                    fields.push(InspectorField::copyable(
                        tr(
                            locale,
                            "负向提示词",
                            "負向提示詞",
                            "ネガティブ",
                            "Negative Prompt",
                        ),
                        n.chars().take(800).collect::<String>(),
                    ));
                }
                fields.push(InspectorField::copyable(
                    tr(
                        locale,
                        "采样参数",
                        "取樣參數",
                        "生成パラメータ",
                        "Parameters",
                    ),
                    format!("Steps:{meta}")
                        .chars()
                        .take(600)
                        .collect::<String>(),
                ));
            } else {
                fields.push(InspectorField::copyable(
                    tr(
                        locale,
                        "负向提示词",
                        "負向提示詞",
                        "ネガティブ",
                        "Negative Prompt",
                    ),
                    rest.trim().chars().take(800).collect::<String>(),
                ));
            }
        } else {
            fields.push(InspectorField::copyable(
                tr(locale, "提示词", "提示詞", "プロンプト", "Prompt"),
                raw.chars().take(1200).collect::<String>(),
            ));
        }
    } else if let Some(cp) = comfy_prompt {
        let extracted = extract_comfyui_text_nodes(&cp).unwrap_or(cp);
        fields.push(InspectorField::copyable(
            tr(
                locale,
                "ComfyUI 提示词",
                "ComfyUI 提示詞",
                "ComfyUI プロンプト",
                "ComfyUI Prompt",
            ),
            extracted.chars().take(1200).collect::<String>(),
        ));
    }

    if fields.is_empty() {
        return None;
    }
    if let Some(sw) = software {
        fields.push(InspectorField::kv(
            tr(locale, "生成器", "生成器", "ジェネレータ", "Generator"),
            sw,
        ));
    }

    Some(InspectorSection {
        id: "image-ai-prompt".to_string(),
        title: tr(
            locale,
            "AI 生成参数",
            "AI 生成參數",
            "AI 生成パラメータ",
            "AI Generation",
        )
        .to_string(),
        priority: 35,
        fields,
    })
}

fn extract_comfyui_text_nodes(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let map = val.as_object()?;
    let mut texts = Vec::new();
    for node in map.values() {
        let ct = node.get("class_type").and_then(Value::as_str).unwrap_or("");
        if ct.contains("CLIPTextEncode")
            && let Some(t) = node
                .get("inputs")
                .and_then(|i| i.get("text"))
                .and_then(Value::as_str)
            && !t.trim().is_empty()
        {
            texts.push(t.trim().to_string());
        }
    }
    (!texts.is_empty()).then(|| texts.join("\n---\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_excalidraw_elements_to_valid_svg() {
        let json = br##"{
          "type": "excalidraw",
          "elements": [
            {"type":"rectangle","x":10,"y":20,"width":120,"height":60,"strokeColor":"#111","backgroundColor":"#eef"},
            {"type":"text","x":24,"y":40,"width":90,"height":20,"text":"Glimpse","fontSize":18,"strokeColor":"#111"}
          ]
        }"##;
        let (svg, w, h) = render_excalidraw_to_svg(json).unwrap();
        let text = String::from_utf8(svg).unwrap();
        assert!(text.contains("<svg "));
        assert!(text.contains("<rect "));
        assert!(text.contains("Glimpse"));
        assert!(w >= 160 && h >= 120);
    }

    #[test]
    fn extracts_sd_ai_prompt_from_png_text_chunk() {
        // Minimal PNG with tEXt chunk "parameters\0masterpiece, cat\nNegative prompt: blurry\nSteps: 20"
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let payload = b"parameters\0masterpiece, cat\nNegative prompt: blurry\nSteps: 20, Seed: 42";
        png.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        png.extend_from_slice(b"tEXt");
        png.extend_from_slice(payload);
        png.extend_from_slice(&[0u8; 4]);
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0u8; 4]);

        let sec = extract_ai_prompt_section(&png, Locale::En).unwrap();
        assert_eq!(sec.id, "image-ai-prompt");
        assert_eq!(sec.fields.len(), 3);
    }
}
