use std::collections::HashMap;

use glimpse_plugin_sdk::{ImageFormatKind, InlineSpan};
use quick_xml::{Reader, XmlVersion, events::Event};

pub const MAX_CHAPTER_BLOCKS: usize = 2_000;

#[derive(Debug, Clone)]
pub enum BookBlock {
    Heading { level: u8, text: String },
    Paragraph { spans: Vec<InlineSpan> },
    Quote { text: String },
    ListItem { spans: Vec<InlineSpan> },
    Image { blob_id: String, alt: String },
    Rule,
}

#[derive(Debug, Default)]
pub struct BookChapterMeta {
    pub title: String,
    pub depth: u8,
}

#[derive(Debug, Default)]
pub struct BookRenderData {
    pub format_label: &'static str,
    pub title: Option<String>,
    pub author: Option<String>,
    pub publisher: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub chapters: Vec<BookChapterMeta>,
    pub active_chapter: usize,
    pub blocks: Vec<BookBlock>,
    pub cover_blob: Option<String>,
    pub blobs: HashMap<String, (Vec<u8>, ImageFormatKind)>,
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

pub fn get_attr(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref().eq_ignore_ascii_case(name) {
            return attr
                .normalized_value(XmlVersion::default())
                .ok()
                .map(|c| c.into_owned());
        }
    }
    None
}

pub fn unescape_html(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.to_string())
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&ldquo;", "“")
        .replace("&rdquo;", "”")
        .replace("&lsquo;", "‘")
        .replace("&rsquo;", "’")
        .replace("&hellip;", "…")
}

/// Parses chapter XHTML/HTML into clean native GPUI [`BookBlock`]s, resolving `<img src>` via `resolve_img`.
pub fn parse_xhtml_blocks<F>(html: &str, mut resolve_img: F) -> Vec<BookBlock>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;

    let mut blocks = Vec::new();
    let mut skip_depth = 0usize;
    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut in_li = false;
    let mut heading_level: Option<u8> = None;
    let mut spans: Vec<InlineSpan> = Vec::new();

    let flush_spans = |blocks: &mut Vec<BookBlock>,
                       spans: &mut Vec<InlineSpan>,
                       heading: &mut Option<u8>,
                       quote_depth: usize,
                       in_li: bool| {
        if blocks.len() >= MAX_CHAPTER_BLOCKS {
            spans.clear();
            *heading = None;
            return;
        }
        let plain: String = spans.iter().map(|s| s.text()).collect();
        let trimmed = plain.trim();
        if trimmed.is_empty() {
            spans.clear();
            *heading = None;
            return;
        }
        if let Some(level) = heading.take() {
            blocks.push(BookBlock::Heading {
                level,
                text: collapse_ws(trimmed),
            });
            spans.clear();
        } else if quote_depth > 0 {
            blocks.push(BookBlock::Quote {
                text: collapse_ws(trimmed),
            });
            spans.clear();
        } else if in_li {
            blocks.push(BookBlock::ListItem {
                spans: std::mem::take(spans),
            });
        } else {
            blocks.push(BookBlock::Paragraph {
                spans: std::mem::take(spans),
            });
        }
    };

    loop {
        if blocks.len() >= MAX_CHAPTER_BLOCKS {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = e.local_name().as_ref().to_ascii_lowercase();
                if matches!(tag.as_str(), "head" | "script" | "style" | "title" | "svg") {
                    skip_depth += 1;
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                match tag.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        heading_level = tag.as_bytes()[1].checked_sub(b'0');
                    }
                    "p" | "div" | "section" | "article" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                    }
                    "blockquote" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        quote_depth += 1;
                    }
                    "li" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        in_li = true;
                    }
                    "b" | "strong" => bold_depth += 1,
                    "i" | "em" => italic_depth += 1,
                    "code" | "pre" => code_depth += 1,
                    "img" | "image" => {
                        if let Some(src) = get_attr(e, "src").or_else(|| get_attr(e, "href"))
                            && let Some(blob_id) = resolve_img(&src)
                        {
                            flush_spans(
                                &mut blocks,
                                &mut spans,
                                &mut heading_level,
                                quote_depth,
                                in_li,
                            );
                            blocks.push(BookBlock::Image {
                                blob_id,
                                alt: get_attr(e, "alt").unwrap_or_default(),
                            });
                        }
                    }
                    "br" => push_span(&mut spans, "\n".to_string(), false, false, false),
                    "hr" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        blocks.push(BookBlock::Rule);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) if skip_depth == 0 => {
                let tag = e.local_name().as_ref().to_ascii_lowercase();
                match tag.as_str() {
                    "br" => push_span(&mut spans, "\n".to_string(), false, false, false),
                    "hr" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        blocks.push(BookBlock::Rule);
                    }
                    "img" | "image" => {
                        if let Some(src) = get_attr(e, "src").or_else(|| get_attr(e, "href"))
                            && let Some(blob_id) = resolve_img(&src)
                        {
                            flush_spans(
                                &mut blocks,
                                &mut spans,
                                &mut heading_level,
                                quote_depth,
                                in_li,
                            );
                            blocks.push(BookBlock::Image {
                                blob_id,
                                alt: get_attr(e, "alt").unwrap_or_default(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref t)) if skip_depth == 0 => {
                let raw = unescape_html(t.as_ref());
                let normalized = normalize_inline_ws(&raw);
                if !normalized.is_empty() {
                    push_span(
                        &mut spans,
                        normalized,
                        bold_depth > 0,
                        italic_depth > 0,
                        code_depth > 0,
                    );
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.local_name().as_ref().to_ascii_lowercase();
                if matches!(tag.as_str(), "head" | "script" | "style" | "title" | "svg") {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                match tag.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                    }
                    "blockquote" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        quote_depth = quote_depth.saturating_sub(1);
                    }
                    "li" => {
                        flush_spans(
                            &mut blocks,
                            &mut spans,
                            &mut heading_level,
                            quote_depth,
                            in_li,
                        );
                        in_li = false;
                    }
                    "b" | "strong" => bold_depth = bold_depth.saturating_sub(1),
                    "i" | "em" => italic_depth = italic_depth.saturating_sub(1),
                    "code" | "pre" => code_depth = code_depth.saturating_sub(1),
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    flush_spans(
        &mut blocks,
        &mut spans,
        &mut heading_level,
        quote_depth,
        in_li,
    );
    blocks
}

fn push_span(spans: &mut Vec<InlineSpan>, text: String, bold: bool, italic: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    if spans.is_empty() && text.trim().is_empty() {
        return;
    }
    let span = if code {
        InlineSpan::Code { text }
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

fn normalize_inline_ws(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
