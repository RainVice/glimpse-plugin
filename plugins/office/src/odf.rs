use std::{
    io::{Read, Seek},
    path::Path,
};

use anyhow::{Context, Result};
use glimpse_plugin_common::zip_util::{open_zip_buffered, read_zip_entry_bounded};
use glimpse_plugin_sdk::InlineSpan;
use quick_xml::{Reader, events::Event};
use zip::ZipArchive;

use crate::doc_ir::{
    DocBlock, MAX_BLOCKS, MAX_EMBEDDED_IMAGES, MAX_IMAGE_ENTRY_BYTES, MAX_XML_ENTRY_BYTES,
    OfficeDoc, detect_image_format, get_attr, parse_core_metadata, unescape_xml_text,
};

pub fn parse_odf(path: &Path, is_presentation: bool) -> Result<OfficeDoc> {
    let mut zip = open_zip_buffered(path).context("invalid OpenDocument ZIP container")?;

    let mut doc = OfficeDoc {
        format_label: if is_presentation {
            "OpenDocument Presentation"
        } else {
            "OpenDocument Text"
        },
        is_presentation,
        ..Default::default()
    };

    if let Ok(meta_bytes) = read_zip_entry_bounded(&mut zip, "meta.xml", 512 * 1024) {
        parse_core_metadata(&String::from_utf8_lossy(&meta_bytes), &mut doc);
    }

    let content_bytes = read_zip_entry_bounded(&mut zip, "content.xml", MAX_XML_ENTRY_BYTES)
        .context("missing content.xml")?;
    let xml = String::from_utf8_lossy(&content_bytes);

    if is_presentation {
        parse_odp_content(&xml, &mut zip, &mut doc);
    } else {
        parse_odt_content(&xml, &mut zip, &mut doc);
    }

    Ok(doc)
}

fn load_odf_image<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    href: &str,
    doc: &mut OfficeDoc,
) -> Option<String> {
    if doc.blobs.len() >= MAX_EMBEDDED_IMAGES {
        return None;
    }
    let clean = href.trim_start_matches("./").trim_start_matches('/');
    let blob_id = format!("odf-img-{}", clean.replace('/', "_"));
    if doc.blobs.contains_key(&blob_id) {
        return Some(blob_id);
    }
    let bytes = read_zip_entry_bounded(zip, clean, MAX_IMAGE_ENTRY_BYTES).ok()?;
    let fmt = detect_image_format(&bytes)?;
    doc.blobs.insert(blob_id.clone(), (bytes, fmt));
    Some(blob_id)
}

fn parse_odt_content<R: Read + Seek>(xml: &str, zip: &mut ZipArchive<R>, doc: &mut OfficeDoc) {
    let mut reader = Reader::from_str(xml);
    let mut list_depth = 0u8;
    let mut in_p = false;
    let mut heading_level: Option<u8> = None;
    let mut in_table = false;
    let mut in_row = false;
    let mut in_cell = false;

    let mut cur_text = String::new();
    let mut cur_table: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();

    loop {
        if doc.blocks.len() >= MAX_BLOCKS {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "list" => list_depth = list_depth.saturating_add(1),
                "table" if !in_table => {
                    in_table = true;
                    cur_table.clear();
                }
                "table-row" if in_table => {
                    in_row = true;
                    cur_row.clear();
                }
                "table-cell" if in_row => {
                    in_cell = true;
                    cur_cell.clear();
                }
                "h" => {
                    in_p = true;
                    heading_level = get_attr(e, "outline-level")
                        .and_then(|v| v.parse::<u8>().ok())
                        .unwrap_or(1)
                        .clamp(1, 6)
                        .into();
                    cur_text.clear();
                }
                "p" => {
                    in_p = true;
                    heading_level = None;
                    cur_text.clear();
                }
                "image" if !in_table => {
                    if let Some(href) = get_attr(e, "href")
                        && let Some(blob_id) = load_odf_image(zip, &href, doc)
                    {
                        doc.blocks.push(DocBlock::Image {
                            blob_id,
                            alt: String::new(),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                "s" if in_p => {
                    if in_cell {
                        cur_cell.push(' ');
                    } else {
                        cur_text.push(' ');
                    }
                }
                "tab" if in_p => {
                    if in_cell {
                        cur_cell.push(' ');
                    } else {
                        cur_text.push_str("    ");
                    }
                }
                "line-break" if in_p => {
                    if in_cell {
                        cur_cell.push(' ');
                    } else {
                        cur_text.push('\n');
                    }
                }
                "image" if !in_table => {
                    if let Some(href) = get_attr(e, "href")
                        && let Some(blob_id) = load_odf_image(zip, &href, doc)
                    {
                        doc.blocks.push(DocBlock::Image {
                            blob_id,
                            alt: String::new(),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_p => {
                let txt = unescape_xml_text(t.as_ref());
                if in_cell {
                    cur_cell.push_str(&txt);
                } else {
                    cur_text.push_str(&txt);
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "list" => list_depth = list_depth.saturating_sub(1),
                "h" | "p" => {
                    in_p = false;
                    if in_cell {
                        if !cur_cell.is_empty() {
                            cur_cell.push(' ');
                        }
                    } else {
                        let s = cur_text.trim().to_string();
                        if !s.is_empty() {
                            if let Some(level) = heading_level.take() {
                                doc.blocks.push(DocBlock::Heading { level, text: s });
                            } else if list_depth > 0 {
                                doc.blocks.push(DocBlock::ListItem {
                                    depth: list_depth.saturating_sub(1).min(5),
                                    bullet: "•".to_string(),
                                    spans: vec![InlineSpan::Plain { text: s }],
                                });
                            } else {
                                doc.blocks.push(DocBlock::Paragraph {
                                    spans: vec![InlineSpan::Plain { text: s }],
                                });
                            }
                        }
                    }
                    cur_text.clear();
                }
                "table-cell" if in_cell => {
                    in_cell = false;
                    cur_row.push(cur_cell.trim().to_string());
                    cur_cell.clear();
                }
                "table-row" if in_row => {
                    in_row = false;
                    if !cur_row.is_empty() {
                        cur_table.push(std::mem::take(&mut cur_row));
                    }
                }
                "table" if in_table => {
                    in_table = false;
                    if !cur_table.is_empty() {
                        doc.blocks.push(DocBlock::Table {
                            rows: std::mem::take(&mut cur_table),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_odp_content<R: Read + Seek>(xml: &str, zip: &mut ZipArchive<R>, doc: &mut OfficeDoc) {
    let mut reader = Reader::from_str(xml);
    let mut slide_num = 0usize;
    let mut in_page = false;
    let mut in_notes = false;
    let mut in_p = false;

    let mut title: Option<String> = None;
    let mut bullets: Vec<String> = Vec::new();
    let mut images: Vec<String> = Vec::new();
    let mut notes_lines: Vec<String> = Vec::new();
    let mut cur_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "page" => {
                    in_page = true;
                    slide_num += 1;
                    title = get_attr(e, "name").filter(|n| !n.starts_with("page"));
                    bullets.clear();
                    images.clear();
                    notes_lines.clear();
                }
                "notes" if in_page => in_notes = true,
                "p" | "h" if in_page => {
                    in_p = true;
                    cur_text.clear();
                }
                "image" if in_page && !in_notes => {
                    if let Some(href) = get_attr(e, "href")
                        && let Some(blob_id) = load_odf_image(zip, &href, doc)
                    {
                        images.push(blob_id);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e))
                if e.local_name().as_ref() == "image" && in_page && !in_notes =>
            {
                if let Some(href) = get_attr(e, "href")
                    && let Some(blob_id) = load_odf_image(zip, &href, doc)
                {
                    images.push(blob_id);
                }
            }
            Ok(Event::Text(ref t)) if in_p => {
                cur_text.push_str(&unescape_xml_text(t.as_ref()));
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "p" | "h" if in_p => {
                    in_p = false;
                    let s = cur_text.trim().to_string();
                    if !s.is_empty() {
                        if in_notes {
                            notes_lines.push(s);
                        } else if title.is_none() {
                            title = Some(s);
                        } else {
                            bullets.push(s);
                        }
                    }
                    cur_text.clear();
                }
                "notes" => in_notes = false,
                "page" if in_page => {
                    in_page = false;
                    let notes = (!notes_lines.is_empty()).then(|| notes_lines.join("\n"));
                    doc.blocks.push(DocBlock::SlideCard {
                        number: slide_num,
                        title: title.take(),
                        bullets: std::mem::take(&mut bullets),
                        tables: Vec::new(),
                        images: std::mem::take(&mut images),
                        notes,
                    });
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}
