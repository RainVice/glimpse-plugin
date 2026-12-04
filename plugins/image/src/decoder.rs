use std::{fs, io::Cursor};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, ImageFormatKind, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, format_bytes, parse_svg_dimensions, parse_svg_viewbox,
};

/// Upper bound for loading an image payload into memory for preview (64 MiB).
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

pub struct ImageDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawImageInput {
    Native(ImageFormatKind),
    Psd,
    Transcode(image::ImageFormat, &'static str),
}

impl ImageDecoder {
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
}

impl Decoder for ImageDecoder {
    fn id(&self) -> &'static str {
        "dev.glimpse.image"
    }

    fn priority(&self) -> i32 {
        60
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && Self::detect_input(probe).is_some()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("image decode cancelled");
        }
        let input =
            Self::detect_input(probe).ok_or_else(|| anyhow::anyhow!("unsupported image format"))?;

        let display_format_label = match input {
            RawImageInput::Native(f) => f.label(),
            RawImageInput::Psd => "PSD",
            RawImageInput::Transcode(_, label) => label,
        };

        if probe.file_size > MAX_IMAGE_BYTES {
            return Ok(PreviewDocument {
                title: probe.file_name.clone(),
                subtitle: Some(format!(
                    "{display_format_label} · {} (too large for instant preview)",
                    format_bytes(probe.file_size)
                )),
                decoder_id: self.id().to_string(),
                body: PreviewBody::Unsupported {
                    reason: format!(
                        "Image exceeds {} preview limit ({})",
                        format_bytes(MAX_IMAGE_BYTES),
                        format_bytes(probe.file_size)
                    ),
                },
                properties: vec![
                    PropertyItem::new("Format", display_format_label),
                    PropertyItem::new("Size", format_bytes(probe.file_size)),
                ],
                actions: Vec::new(),
            });
        }

        let raw_bytes = fs::read(&probe.path)?;
        if cancel.is_cancelled() {
            bail!("image decode cancelled");
        }

        let (format, encoded_bytes, width, height, source_note, exif_note) = match input {
            RawImageInput::Native(ImageFormatKind::Jpeg) => {
                // Auto-correct EXIF orientation (values 2..=8) so portrait photos render upright!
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
                            let (w, h) = Self::read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                            (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
                        }
                    } else {
                        let (w, h) = Self::read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                        (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
                    }
                } else {
                    let (w, h) = Self::read_dimensions(ImageFormatKind::Jpeg, &raw_bytes);
                    (ImageFormatKind::Jpeg, raw_bytes, w, h, None, None)
                }
            }
            RawImageInput::Native(fmt) => {
                let (w, h) = Self::read_dimensions(fmt, &raw_bytes);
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
                    Some("Adobe Photoshop Document (flattened preview)".to_string()),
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
                    Some(format!("{label} raster preview")),
                    None,
                )
            }
        };

        let dim_label = match (width, height) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => "Vector / Unknown".to_string(),
        };

        let subtitle = Some(format!(
            "{display_format_label} · {dim_label} · {}",
            format_bytes(probe.file_size)
        ));

        let mut properties = vec![
            PropertyItem::new("Format", display_format_label),
            PropertyItem::new("Dimensions", dim_label),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new(
                "MIME",
                probe.mime.clone().unwrap_or_else(|| {
                    format!("image/{}", display_format_label.to_ascii_lowercase())
                }),
            ),
        ];
        if let Some(exif) = exif_note {
            properties.push(PropertyItem::new("Orientation", exif));
        }

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Image {
                width,
                height,
                format,
                encoded_bytes,
                source_note,
            },
            properties,
            actions: vec![
                PreviewAction::new("copy_image", "Copy Image").with_shortcut("Ctrl+C"),
                PreviewAction::new("zoom_reset", "Fit").with_shortcut("0"),
            ],
        })
    }
}

/// Decodes and rotates a raster image or SVG clockwise by `(quarters % 4) * 90` degrees.
pub fn decode_rotated_image(
    probe: &FileProbe,
    quarters: u8,
    cancel: &CancelToken,
) -> Result<PreviewDocument> {
    let mut doc = ImageDecoder.decode(probe, cancel)?;
    let q = quarters % 4;
    if q == 0 {
        return Ok(doc);
    }
    let mut updated_dims: Option<(u32, u32)> = None;
    if let PreviewBody::Image {
        width,
        height,
        format,
        encoded_bytes,
        ..
    } = &mut doc.body
    {
        if *format == ImageFormatKind::Svg {
            if let Some((rotated_bytes, rw, rh)) = rotate_svg_bytes(encoded_bytes, q) {
                *encoded_bytes = rotated_bytes;
                *width = Some(rw);
                *height = Some(rh);
                updated_dims = Some((rw, rh));
            }
        } else if let Ok(decoded) = image::load_from_memory(encoded_bytes) {
            let rotated = match q {
                1 => decoded.rotate90(),
                2 => decoded.rotate180(),
                3 => decoded.rotate270(),
                _ => decoded,
            };
            let (rw, rh) = (rotated.width(), rotated.height());
            let mut out = Cursor::new(Vec::new());
            if rotated.write_to(&mut out, image::ImageFormat::Png).is_ok() {
                *width = Some(rw);
                *height = Some(rh);
                *format = ImageFormatKind::Png;
                *encoded_bytes = out.into_inner();
                updated_dims = Some((rw, rh));
            }
        }
    }
    if let Some((rw, rh)) = updated_dims {
        let dim_label = format!("{rw} × {rh}");
        if let Some(prop) = doc.properties.iter_mut().find(|p| p.label == "Dimensions") {
            prop.value = dim_label.clone();
        }
        if let Some(fmt_prop) = doc.properties.iter().find(|p| p.label == "Format") {
            doc.subtitle = Some(format!(
                "{} · {dim_label} · {}",
                fmt_prop.value,
                format_bytes(probe.file_size)
            ));
        }
    }
    Ok(doc)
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
        let decoder = ImageDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Image {
                width,
                height,
                format,
                encoded_bytes,
                ..
            } => {
                assert_eq!(width, Some(12));
                assert_eq!(height, Some(8));
                assert_eq!(format, ImageFormatKind::Png);
                assert!(!encoded_bytes.is_empty());
            }
            other => panic!("expected Image body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_svg_viewbox_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120"><rect/></svg>"#;
        assert_eq!(parse_svg_dimensions(svg), (Some(240), Some(120)));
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
