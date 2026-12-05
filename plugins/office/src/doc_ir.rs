use std::collections::HashMap;

use glimpse_plugin_sdk::{ImageFormatKind, InlineSpan, spans_plain_text};
use quick_xml::{Reader, XmlVersion, events::Event};

pub const MAX_XML_ENTRY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_IMAGE_ENTRY_BYTES: usize = 6 * 1024 * 1024;
pub const MAX_EMBEDDED_IMAGES: usize = 40;
pub const MAX_BLOCKS: usize = 3_000;

#[derive(Debug, Clone)]
pub enum DocBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    ListItem {
        depth: u8,
        bullet: String,
        spans: Vec<InlineSpan>,
    },
    Table {
        rows: Vec<Vec<String>>,
    },
    Image {
        blob_id: String,
        alt: String,
    },
    SlideCard {
        number: usize,
        title: Option<String>,
        bullets: Vec<String>,
        tables: Vec<Vec<Vec<String>>>,
        images: Vec<String>,
        notes: Option<String>,
    },
}

#[derive(Debug, Default)]
pub struct OfficeDoc {
    pub format_label: &'static str,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub modified: Option<String>,
    pub blocks: Vec<DocBlock>,
    pub blobs: HashMap<String, (Vec<u8>, ImageFormatKind)>,
    pub is_presentation: bool,
}

impl OfficeDoc {
    pub fn plain_text_summary(&self) -> String {
        let mut out = String::new();
        for blk in &self.blocks {
            match blk {
                DocBlock::Heading { text, .. } => {
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                DocBlock::Paragraph { spans } => {
                    out.push_str(&spans_plain_text(spans));
                    out.push_str("\n\n");
                }
                DocBlock::ListItem { bullet, spans, .. } => {
                    out.push_str(bullet);
                    out.push(' ');
                    out.push_str(&spans_plain_text(spans));
                    out.push('\n');
                }
                DocBlock::Table { rows } => {
                    for r in rows {
                        out.push_str(&r.join("\t"));
                        out.push('\n');
                    }
                    out.push('\n');
                }
                DocBlock::Image { .. } => {}
                DocBlock::SlideCard {
                    number,
                    title,
                    bullets,
                    notes,
                    ..
                } => {
                    out.push_str(&format!("--- Slide {number} ---\n"));
                    if let Some(t) = title {
                        out.push_str(t);
                        out.push('\n');
                    }
                    for b in bullets {
                        out.push_str("• ");
                        out.push_str(b);
                        out.push('\n');
                    }
                    if let Some(n) = notes {
                        out.push_str("Notes: ");
                        out.push_str(n);
                        out.push('\n');
                    }
                    out.push('\n');
                }
            }
        }
        out
    }
}

pub fn detect_image_format(bytes: &[u8]) -> Option<ImageFormatKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageFormatKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormatKind::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormatKind::Gif)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormatKind::Webp)
    } else if bytes.starts_with(b"BM") {
        Some(ImageFormatKind::Bmp)
    } else {
        None
    }
}

pub fn unescape_xml_text(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.to_string())
}

pub fn get_attr(e: &quick_xml::events::BytesStart<'_>, local_name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr
            .key
            .local_name()
            .as_ref()
            .eq_ignore_ascii_case(local_name)
        {
            return attr
                .normalized_value(XmlVersion::default())
                .ok()
                .map(|c| c.into_owned());
        }
    }
    None
}

/// Parses `docProps/core.xml` (OOXML) or `meta.xml` (ODF) for standard Dublin Core metadata.
pub fn parse_core_metadata(xml: &str, doc: &mut OfficeDoc) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut active_tag: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                active_tag = Some(e.local_name().as_ref().to_ascii_lowercase());
            }
            Ok(Event::End(_)) => {
                active_tag = None;
            }
            Ok(Event::Text(ref t)) => {
                let Some(tag) = active_tag.as_deref() else {
                    continue;
                };
                let val = unescape_xml_text(t.as_ref()).trim().to_string();
                if val.is_empty() {
                    continue;
                }
                match tag {
                    "title" if doc.title.is_none() => doc.title = Some(val),
                    "creator" | "initial-creator" if doc.author.is_none() => doc.author = Some(val),
                    "subject" | "description" if doc.subject.is_none() => doc.subject = Some(val),
                    "modified" | "date" if doc.modified.is_none() => doc.modified = Some(val),
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

/// Parses an OOXML `.rels` file mapping `Id -> Target`.
pub fn parse_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if e.local_name().as_ref().eq_ignore_ascii_case("Relationship") =>
            {
                if let (Some(id), Some(target)) = (get_attr(e, "Id"), get_attr(e, "Target")) {
                    map.insert(id, target);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    map
}

pub fn push_styled_span(
    spans: &mut Vec<InlineSpan>,
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
) {
    if text.is_empty() {
        return;
    }
    let span = if strike {
        InlineSpan::Strike { text }
    } else if bold && italic {
        InlineSpan::BoldItalic { text }
    } else if bold {
        InlineSpan::Bold { text }
    } else if italic {
        InlineSpan::Italic { text }
    } else {
        InlineSpan::Plain { text }
    };
    if let (Some(InlineSpan::Plain { text: prev }), InlineSpan::Plain { text: next }) =
        (spans.last_mut(), &span)
    {
        prev.push_str(next);
    } else {
        spans.push(span);
    }
}
