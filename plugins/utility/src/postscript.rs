use std::io::Cursor;

use glimpse_plugin_sdk::ImageFormatKind;

#[derive(Debug, Default)]
pub struct PostScriptInfo {
    pub format_label: &'static str,
    pub title: Option<String>,
    pub creator: Option<String>,
    pub creation_date: Option<String>,
    pub bounding_box: Option<String>,
    pub pages: Option<String>,
    pub language_level: Option<String>,
    pub preview_png: Option<(Vec<u8>, u32, u32)>,
}

pub fn parse_postscript(bytes: &[u8], ext: &str) -> PostScriptInfo {
    let mut info = PostScriptInfo {
        format_label: if ext == "eps" {
            "Encapsulated PostScript (EPS)"
        } else {
            "PostScript Document (PS)"
        },
        ..Default::default()
    };

    let mut ps_slice = bytes;

    // Check DOS EPS Binary header: C5 D0 D3 C6
    if bytes.len() >= 30 && bytes[0..4] == [0xC5, 0xD0, 0xD3, 0xC6] {
        let ps_off = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let ps_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let tiff_off = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as usize;
        let tiff_len = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;

        if ps_off < bytes.len() {
            let end = ps_off.saturating_add(ps_len).min(bytes.len());
            ps_slice = &bytes[ps_off..end];
        }
        if tiff_len > 16
            && tiff_len <= 12 * 1024 * 1024
            && tiff_off.saturating_add(tiff_len) <= bytes.len()
        {
            let tiff_bytes = &bytes[tiff_off..tiff_off + tiff_len];
            if let Ok(img) = image::load_from_memory(tiff_bytes) {
                let w = img.width();
                let h = img.height();
                let mut png_out = Vec::new();
                if img
                    .write_to(&mut Cursor::new(&mut png_out), image::ImageFormat::Png)
                    .is_ok()
                {
                    info.preview_png = Some((png_out, w, h));
                }
            }
        }
    }

    // Parse DSC comments from first 64 KiB of PostScript text
    let head = &ps_slice[..ps_slice.len().min(64 * 1024)];
    let text = String::from_utf8_lossy(head);
    for raw_line in text.lines().take(200) {
        let line = raw_line.trim();
        if line == "%%EndComments" {
            break;
        }
        if let Some(rest) = line.strip_prefix("%%Title:") {
            info.title = Some(rest.trim().trim_matches(['(', ')']).to_string());
        } else if let Some(rest) = line.strip_prefix("%%Creator:") {
            info.creator = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("%%CreationDate:") {
            info.creation_date = Some(rest.trim().to_string());
        } else if let Some(rest) = line
            .strip_prefix("%%HiResBoundingBox:")
            .or_else(|| line.strip_prefix("%%BoundingBox:"))
            && info.bounding_box.is_none()
            && !rest.contains("atend")
        {
            info.bounding_box = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("%%Pages:")
            && !rest.contains("atend")
        {
            info.pages = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("%%LanguageLevel:") {
            info.language_level = Some(rest.trim().to_string());
        }
    }

    info
}

pub const fn png_format() -> ImageFormatKind {
    ImageFormatKind::Png
}
