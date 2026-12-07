use std::{fs::File, path::Path};

use anyhow::{Context, Result};
use glimpse_plugin_common::{
    io::natural_cmp,
    zip_util::{read_zip_entry_bounded, zip_entry_name},
};
use quick_xml::{Reader, events::Event};
use zip::ZipArchive;

use crate::{
    doc_ir::{
        DocBlock, MAX_XML_ENTRY_BYTES, OfficeDoc, get_attr, parse_core_metadata, parse_rels,
        unescape_xml_text,
    },
    ooxml_word::{load_rel_image, resolve_zip_target},
};

const MAX_SLIDES: usize = 300;

pub fn parse_pptx(path: &Path) -> Result<OfficeDoc> {
    let file = File::open(path).context("failed to open PPTX archive")?;
    let mut zip = ZipArchive::new(file).context("invalid PPTX ZIP container")?;

    let mut doc = OfficeDoc {
        format_label: "PowerPoint Presentation",
        is_presentation: true,
        ..Default::default()
    };

    if let Ok(core_bytes) = read_zip_entry_bounded(&mut zip, "docProps/core.xml", 512 * 1024) {
        parse_core_metadata(&String::from_utf8_lossy(&core_bytes), &mut doc);
    }

    let slide_paths = ordered_slide_paths(&mut zip)?;
    for (idx, slide_path) in slide_paths.into_iter().take(MAX_SLIDES).enumerate() {
        let Ok(slide_bytes) = read_zip_entry_bounded(&mut zip, &slide_path, MAX_XML_ENTRY_BYTES)
        else {
            continue;
        };
        let slide_xml = String::from_utf8_lossy(&slide_bytes);

        let rels_path = slide_rels_path(&slide_path);
        let rels = read_zip_entry_bounded(&mut zip, &rels_path, 512 * 1024)
            .ok()
            .map(|b| parse_rels(&String::from_utf8_lossy(&b)))
            .unwrap_or_default();

        let ParsedSlideXml {
            title,
            bullets,
            tables,
            image_rids,
        } = parse_slide_xml(&slide_xml);

        let slide_dir = slide_path
            .rsplit_once('/')
            .map(|(d, _)| format!("{d}/"))
            .unwrap_or_else(|| "ppt/slides/".to_string());

        let mut images = Vec::new();
        for rid in image_rids {
            if let Some(blob_id) = load_rel_image(&mut zip, &rels, &rid, &slide_dir, &mut doc) {
                images.push(blob_id);
            }
        }

        // Speaker notes linked via slide .rels (`../notesSlides/notesSlideN.xml`)
        let notes = rels
            .values()
            .find(|t| t.to_ascii_lowercase().contains("notesslide"))
            .map(|target| resolve_zip_target(&slide_dir, target))
            .and_then(|np| read_zip_entry_bounded(&mut zip, &np, 512 * 1024).ok())
            .and_then(|b| extract_notes_text(&String::from_utf8_lossy(&b)));

        doc.blocks.push(DocBlock::SlideCard {
            number: idx + 1,
            title,
            bullets,
            tables,
            images,
            notes,
        });
    }

    Ok(doc)
}

fn slide_rels_path(slide_path: &str) -> String {
    if let Some((dir, name)) = slide_path.rsplit_once('/') {
        format!("{dir}/_rels/{name}.rels")
    } else {
        format!("_rels/{slide_path}.rels")
    }
}

fn ordered_slide_paths(zip: &mut ZipArchive<File>) -> Result<Vec<String>> {
    // Prefer exact slide order from ppt/presentation.xml + ppt/_rels/presentation.xml.rels.
    if let (Ok(pres_bytes), Ok(rels_bytes)) = (
        read_zip_entry_bounded(zip, "ppt/presentation.xml", 1024 * 1024),
        read_zip_entry_bounded(zip, "ppt/_rels/presentation.xml.rels", 1024 * 1024),
    ) {
        let rels = parse_rels(&String::from_utf8_lossy(&rels_bytes));
        let xml = String::from_utf8_lossy(&pres_bytes);
        let mut reader = Reader::from_str(&xml);
        let mut ordered = Vec::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e) | Event::Empty(ref e))
                    if e.local_name().as_ref() == "sldId" =>
                {
                    if let Some(rid) = get_attr(e, "id")
                        && let Some(target) = rels.get(&rid)
                    {
                        ordered.push(resolve_zip_target("ppt/", target));
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if !ordered.is_empty() {
            return Ok(ordered);
        }
    }

    // Fallback: collect ppt/slides/slide*.xml in natural order.
    let mut paths = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index_raw(i) {
            let name = zip_entry_name(&entry);
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                paths.push(name);
            }
        }
    }
    paths.sort_by(|a, b| natural_cmp(a, b));
    Ok(paths)
}

struct ParsedSlideXml {
    title: Option<String>,
    bullets: Vec<String>,
    tables: Vec<Vec<Vec<String>>>,
    image_rids: Vec<String>,
}

fn parse_slide_xml(xml: &str) -> ParsedSlideXml {
    let mut reader = Reader::from_str(xml);
    let mut in_sp = false;
    let mut is_title_shape = false;
    let mut in_p = false;
    let mut in_t = false;
    let mut in_tbl = false;
    let mut in_tr = false;
    let mut in_tc = false;

    let mut title: Option<String> = None;
    let mut bullets: Vec<String> = Vec::new();
    let mut tables: Vec<Vec<Vec<String>>> = Vec::new();
    let mut image_rids: Vec<String> = Vec::new();

    let mut cur_p = String::new();
    let mut cur_tbl: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "sp" => {
                    in_sp = true;
                    is_title_shape = false;
                }
                "ph" if in_sp => {
                    if let Some(ty) = get_attr(e, "type")
                        && matches!(ty.as_str(), "title" | "ctrTitle")
                    {
                        is_title_shape = true;
                    }
                }
                "tbl" => {
                    in_tbl = true;
                    cur_tbl.clear();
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
                    cur_p.clear();
                }
                "t" if in_p => in_t = true,
                "blip" => {
                    if let Some(rid) = get_attr(e, "embed") {
                        image_rids.push(rid);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.local_name().as_ref() {
                "ph" if in_sp => {
                    if let Some(ty) = get_attr(e, "type")
                        && matches!(ty.as_str(), "title" | "ctrTitle")
                    {
                        is_title_shape = true;
                    }
                }
                "blip" => {
                    if let Some(rid) = get_attr(e, "embed") {
                        image_rids.push(rid);
                    }
                }
                "br" if in_p => cur_p.push(' '),
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_t => {
                let text = unescape_xml_text(t.as_ref());
                if in_tc {
                    cur_cell.push_str(&text);
                } else {
                    cur_p.push_str(&text);
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "p" => {
                    in_p = false;
                    let text = cur_p.trim().to_string();
                    if !text.is_empty() && !in_tc {
                        if title.is_none() && (is_title_shape || bullets.is_empty()) {
                            title = Some(text);
                        } else {
                            bullets.push(text);
                        }
                    } else if in_tc && !cur_cell.is_empty() {
                        cur_cell.push(' ');
                    }
                    cur_p.clear();
                }
                "tc" if in_tc => {
                    in_tc = false;
                    cur_row.push(cur_cell.trim().to_string());
                    cur_cell.clear();
                }
                "tr" if in_tr => {
                    in_tr = false;
                    if !cur_row.is_empty() {
                        cur_tbl.push(std::mem::take(&mut cur_row));
                    }
                }
                "tbl" if in_tbl => {
                    in_tbl = false;
                    if !cur_tbl.is_empty() {
                        tables.push(std::mem::take(&mut cur_tbl));
                    }
                }
                "sp" => {
                    in_sp = false;
                    is_title_shape = false;
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    ParsedSlideXml {
        title,
        bullets,
        tables,
        image_rids,
    }
}

fn extract_notes_text(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut in_t = false;
    let mut lines = Vec::new();
    let mut cur = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "p" => cur.clear(),
                "t" => in_t = true,
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_t => {
                cur.push_str(&unescape_xml_text(t.as_ref()));
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "p" => {
                    let s = cur.trim();
                    if !s.is_empty() && !s.chars().all(|c| c.is_ascii_digit()) {
                        lines.push(s.to_string());
                    }
                    cur.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    (!lines.is_empty()).then(|| lines.join("\n"))
}
