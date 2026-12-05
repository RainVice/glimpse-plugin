use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
};

use anyhow::{Context, Result};
use glimpse_plugin_common::zip_util::read_zip_entry_bounded;
use glimpse_plugin_sdk::{InlineSpan, spans_plain_text};
use quick_xml::{Reader, events::Event};
use zip::ZipArchive;

use crate::doc_ir::{
    DocBlock, MAX_BLOCKS, MAX_EMBEDDED_IMAGES, MAX_IMAGE_ENTRY_BYTES, MAX_XML_ENTRY_BYTES,
    OfficeDoc, detect_image_format, get_attr, parse_core_metadata, parse_rels, push_styled_span,
    unescape_xml_text,
};

pub fn parse_docx(path: &Path) -> Result<OfficeDoc> {
    let file = File::open(path).context("failed to open DOCX archive")?;
    let mut zip = ZipArchive::new(file).context("invalid DOCX ZIP container")?;

    let mut doc = OfficeDoc {
        format_label: "Word Document",
        ..Default::default()
    };

    if let Ok(core_bytes) = read_zip_entry_bounded(&mut zip, "docProps/core.xml", 512 * 1024) {
        let core_xml = String::from_utf8_lossy(&core_bytes);
        parse_core_metadata(&core_xml, &mut doc);
    }

    let rels = read_zip_entry_bounded(&mut zip, "word/_rels/document.xml.rels", 1024 * 1024)
        .ok()
        .map(|b| parse_rels(&String::from_utf8_lossy(&b)))
        .unwrap_or_default();

    let doc_bytes = read_zip_entry_bounded(&mut zip, "word/document.xml", MAX_XML_ENTRY_BYTES)
        .context("missing word/document.xml")?;
    let xml = String::from_utf8_lossy(&doc_bytes);

    let mut reader = Reader::from_str(&xml);
    let mut in_p = false;
    let mut in_r = false;
    let mut in_t = false;
    let mut in_tbl = false;
    let mut in_tr = false;
    let mut in_tc = false;

    let mut p_heading: Option<u8> = None;
    let mut p_list_depth: Option<u8> = None;
    let mut p_spans: Vec<InlineSpan> = Vec::new();
    let mut p_images: Vec<String> = Vec::new();

    let mut r_bold = false;
    let mut r_italic = false;
    let mut r_strike = false;

    let mut tbl_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();

    loop {
        if doc.blocks.len() >= MAX_BLOCKS {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "tbl" if !in_tbl => {
                    in_tbl = true;
                    tbl_rows.clear();
                }
                "tr" if in_tbl => {
                    in_tr = true;
                    cur_row.clear();
                }
                "tc" if in_tr => {
                    in_tc = true;
                    cur_cell.clear();
                }
                "p" => {
                    in_p = true;
                    p_heading = None;
                    p_list_depth = None;
                    p_spans.clear();
                    p_images.clear();
                }
                "r" if in_p => {
                    in_r = true;
                    r_bold = false;
                    r_italic = false;
                    r_strike = false;
                }
                "t" if in_r => in_t = true,
                "pStyle" if in_p => {
                    if let Some(val) = get_attr(e, "val") {
                        p_heading = parse_heading_style(&val);
                    }
                }
                "ilvl" if in_p => {
                    p_list_depth = get_attr(e, "val")
                        .and_then(|v| v.parse::<u8>().ok())
                        .or(Some(0));
                }
                "numPr" if in_p && p_list_depth.is_none() => {
                    p_list_depth = Some(0);
                }
                "b" if in_r => {
                    r_bold = get_attr(e, "val").as_deref() != Some("0")
                        && get_attr(e, "val").as_deref() != Some("false");
                }
                "i" if in_r => {
                    r_italic = get_attr(e, "val").as_deref() != Some("0")
                        && get_attr(e, "val").as_deref() != Some("false");
                }
                "strike" | "dstrike" if in_r => {
                    r_strike = get_attr(e, "val").as_deref() != Some("0");
                }
                "blip" | "imagedata" if in_p && !in_tbl => {
                    if let Some(rid) = get_attr(e, "embed").or_else(|| get_attr(e, "id"))
                        && let Some(blob_id) =
                            load_rel_image(&mut zip, &rels, &rid, "word/", &mut doc)
                    {
                        p_images.push(blob_id);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                "pStyle" if in_p => {
                    if let Some(val) = get_attr(e, "val") {
                        p_heading = parse_heading_style(&val);
                    }
                }
                "ilvl" if in_p => {
                    p_list_depth = get_attr(e, "val")
                        .and_then(|v| v.parse::<u8>().ok())
                        .or(Some(0));
                }
                "b" if in_r => {
                    r_bold = get_attr(e, "val").as_deref() != Some("0")
                        && get_attr(e, "val").as_deref() != Some("false");
                }
                "i" if in_r => {
                    r_italic = get_attr(e, "val").as_deref() != Some("0")
                        && get_attr(e, "val").as_deref() != Some("false");
                }
                "strike" | "dstrike" if in_r => {
                    r_strike = get_attr(e, "val").as_deref() != Some("0");
                }
                "tab" if in_r => {
                    if in_tc {
                        cur_cell.push(' ');
                    } else {
                        push_styled_span(&mut p_spans, "    ".into(), false, false, false);
                    }
                }
                "br" if in_r => {
                    if in_tc {
                        cur_cell.push(' ');
                    } else {
                        push_styled_span(&mut p_spans, "\n".into(), false, false, false);
                    }
                }
                "blip" | "imagedata" if in_p && !in_tbl => {
                    if let Some(rid) = get_attr(e, "embed").or_else(|| get_attr(e, "id"))
                        && let Some(blob_id) =
                            load_rel_image(&mut zip, &rels, &rid, "word/", &mut doc)
                    {
                        p_images.push(blob_id);
                    }
                }
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_t => {
                let text = unescape_xml_text(t.as_ref());
                if in_tc {
                    cur_cell.push_str(&text);
                } else {
                    push_styled_span(&mut p_spans, text, r_bold, r_italic, r_strike);
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "r" => in_r = false,
                "p" => {
                    in_p = false;
                    if in_tc {
                        if !cur_cell.is_empty() && !cur_cell.ends_with('\n') {
                            cur_cell.push(' ');
                        }
                    } else {
                        let plain = spans_plain_text(&p_spans);
                        if !plain.trim().is_empty() {
                            if let Some(level) = p_heading {
                                doc.blocks.push(DocBlock::Heading {
                                    level,
                                    text: plain.trim().to_string(),
                                });
                            } else if let Some(depth) = p_list_depth {
                                doc.blocks.push(DocBlock::ListItem {
                                    depth: depth.min(5),
                                    bullet: "•".to_string(),
                                    spans: std::mem::take(&mut p_spans),
                                });
                            } else {
                                doc.blocks.push(DocBlock::Paragraph {
                                    spans: std::mem::take(&mut p_spans),
                                });
                            }
                        }
                        for blob_id in p_images.drain(..) {
                            doc.blocks.push(DocBlock::Image {
                                blob_id,
                                alt: String::new(),
                            });
                        }
                    }
                    p_spans.clear();
                }
                "tc" if in_tc => {
                    in_tc = false;
                    cur_row.push(cur_cell.trim().to_string());
                    cur_cell.clear();
                }
                "tr" if in_tr => {
                    in_tr = false;
                    if !cur_row.is_empty() {
                        tbl_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                "tbl" if in_tbl => {
                    in_tbl = false;
                    if !tbl_rows.is_empty() {
                        doc.blocks.push(DocBlock::Table {
                            rows: std::mem::take(&mut tbl_rows),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    Ok(doc)
}

fn parse_heading_style(style: &str) -> Option<u8> {
    let lower = style.to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if lower == "subtitle" {
        return Some(2);
    }
    for prefix in ["heading", "toc", "标题", "見出し"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let trimmed = rest.trim_start_matches([' ', '-', '_']);
            if let Some(d) = trimmed.chars().next().and_then(|c| c.to_digit(10))
                && (1..=6).contains(&d)
            {
                return Some(d as u8);
            }
        }
    }
    None
}

pub fn load_rel_image<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    rels: &std::collections::HashMap<String, String>,
    rid: &str,
    base_prefix: &str,
    doc: &mut OfficeDoc,
) -> Option<String> {
    if doc.blobs.len() >= MAX_EMBEDDED_IMAGES {
        return None;
    }
    let target = rels.get(rid)?;
    let normalized = resolve_zip_target(base_prefix, target);
    let blob_id = format!("office-img-{}", normalized.replace('/', "_"));
    if doc.blobs.contains_key(&blob_id) {
        return Some(blob_id);
    }
    let bytes = read_zip_entry_bounded(zip, &normalized, MAX_IMAGE_ENTRY_BYTES).ok()?;
    let fmt = detect_image_format(&bytes)?;
    doc.blobs.insert(blob_id.clone(), (bytes, fmt));
    Some(blob_id)
}

pub fn resolve_zip_target(base_prefix: &str, target: &str) -> String {
    let clean = target.trim_start_matches('/');
    if target.starts_with('/') {
        return clean.to_string();
    }
    let mut parts: Vec<&str> = base_prefix
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}
