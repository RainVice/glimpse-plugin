use std::{collections::HashMap, fs::File, path::Path};

use anyhow::{Context, Result};
use glimpse_plugin_common::zip_util::read_zip_entry_bounded;
use quick_xml::{Reader, events::Event};
use zip::ZipArchive;

use crate::html_blocks::{
    BookChapterMeta, BookRenderData, detect_image_format, get_attr, parse_xhtml_blocks,
    unescape_html,
};

const MAX_OPF_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHAPTER_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;

pub fn parse_epub(path: &Path, chapter_idx: usize) -> Result<BookRenderData> {
    let file = File::open(path).context("failed to open EPUB archive")?;
    let mut zip = ZipArchive::new(file).context("invalid EPUB ZIP container")?;

    let opf_path = find_opf_path(&mut zip)?;
    let opf_dir = opf_path
        .rsplit_once('/')
        .map(|(d, _)| format!("{d}/"))
        .unwrap_or_default();

    let opf_bytes = read_zip_entry_bounded(&mut zip, &opf_path, MAX_OPF_BYTES)
        .context("missing OPF package file")?;
    let opf_xml = String::from_utf8_lossy(&opf_bytes);

    let mut data = BookRenderData {
        format_label: "EPUB eBook",
        ..Default::default()
    };

    let mut manifest: HashMap<String, (String, String)> = HashMap::new(); // id -> (href, media_type)
    let mut spine_ids: Vec<String> = Vec::new();
    let mut cover_id: Option<String> = None;
    let mut toc_ncx_id: Option<String> = None;
    let mut nav_href: Option<String> = None;
    let mut active_dc: Option<String> = None;

    let mut reader = Reader::from_str(&opf_xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                match name.as_str() {
                    "title" | "creator" | "publisher" | "language" | "description" => {
                        active_dc = Some(name);
                    }
                    "spine" => {
                        toc_ncx_id = get_attr(e, "toc");
                    }
                    "item" => {
                        register_manifest_item(e, &mut manifest, &mut cover_id, &mut nav_href)
                    }
                    "itemref" => {
                        if let Some(idref) = get_attr(e, "idref") {
                            spine_ids.push(idref);
                        }
                    }
                    "meta" => {
                        if get_attr(e, "name").as_deref() == Some("cover")
                            && let Some(content) = get_attr(e, "content")
                        {
                            cover_id = Some(content);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                match e.local_name().as_ref().to_ascii_lowercase().as_str() {
                    "item" => {
                        register_manifest_item(e, &mut manifest, &mut cover_id, &mut nav_href)
                    }
                    "itemref" => {
                        if let Some(idref) = get_attr(e, "idref") {
                            spine_ids.push(idref);
                        }
                    }
                    "meta" => {
                        if get_attr(e, "name").as_deref() == Some("cover")
                            && let Some(content) = get_attr(e, "content")
                        {
                            cover_id = Some(content);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref t)) => {
                let Some(tag) = active_dc.as_deref() else {
                    continue;
                };
                let val = unescape_html(t.as_ref()).trim().to_string();
                if val.is_empty() {
                    continue;
                }
                match tag {
                    "title" if data.title.is_none() => data.title = Some(val),
                    "creator" if data.author.is_none() => data.author = Some(val),
                    "publisher" if data.publisher.is_none() => data.publisher = Some(val),
                    "language" if data.language.is_none() => data.language = Some(val),
                    "description" if data.description.is_none() => data.description = Some(val),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => active_dc = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    // Build TOC title map (href -> title) from EPUB3 nav.xhtml or EPUB2 toc.ncx
    let mut href_titles: HashMap<String, String> = HashMap::new();
    if let Some(nav) = nav_href.as_deref() {
        let full = join_rel(&opf_dir, nav);
        if let Ok(b) = read_zip_entry_bounded(&mut zip, &full, MAX_OPF_BYTES) {
            parse_nav_titles(&String::from_utf8_lossy(&b), &full, &mut href_titles);
        }
    }
    if href_titles.is_empty()
        && let Some(ncx_id) = toc_ncx_id.as_deref()
        && let Some((ncx_href, _)) = manifest.get(ncx_id)
    {
        let full = join_rel(&opf_dir, ncx_href);
        if let Ok(b) = read_zip_entry_bounded(&mut zip, &full, MAX_OPF_BYTES) {
            parse_ncx_titles(&String::from_utf8_lossy(&b), &full, &mut href_titles);
        }
    }

    // Resolve spine hrefs & chapter labels
    let spine_paths: Vec<String> = spine_ids
        .iter()
        .filter_map(|id| manifest.get(id).map(|(href, _)| join_rel(&opf_dir, href)))
        .collect();

    for (i, sp) in spine_paths.iter().enumerate() {
        let title = href_titles
            .get(sp)
            .cloned()
            .unwrap_or_else(|| format!("Chapter {}", i + 1));
        data.chapters.push(BookChapterMeta { title, depth: 0 });
    }

    // Cover image on first chapter
    let active = chapter_idx.min(spine_paths.len().saturating_sub(1));
    data.active_chapter = active;

    if active == 0
        && let Some(cid) = cover_id.as_deref()
        && let Some((href, _)) = manifest.get(cid)
    {
        let cover_path = join_rel(&opf_dir, href);
        if let Ok(bytes) = read_zip_entry_bounded(&mut zip, &cover_path, MAX_IMAGE_BYTES)
            && let Some(fmt) = detect_image_format(&bytes)
        {
            data.blobs.insert("epub-cover".to_string(), (bytes, fmt));
            data.cover_blob = Some("epub-cover".to_string());
        }
    }

    // Decode active chapter XHTML + embedded images
    if let Some(chapter_path) = spine_paths.get(active)
        && let Ok(ch_bytes) = read_zip_entry_bounded(&mut zip, chapter_path, MAX_CHAPTER_BYTES)
    {
        let ch_dir = chapter_path
            .rsplit_once('/')
            .map(|(d, _)| format!("{d}/"))
            .unwrap_or_default();
        let html = String::from_utf8_lossy(&ch_bytes);
        let mut img_idx = 0usize;
        data.blocks = parse_xhtml_blocks(&html, |src| {
            if img_idx >= 24 {
                return None;
            }
            let target = join_rel(&ch_dir, src.split('#').next().unwrap_or(src));
            let bytes = read_zip_entry_bounded(&mut zip, &target, MAX_IMAGE_BYTES).ok()?;
            let fmt = detect_image_format(&bytes)?;
            img_idx += 1;
            let key = format!("epub-img-{img_idx}");
            data.blobs.insert(key.clone(), (bytes, fmt));
            Some(key)
        });
    }

    Ok(data)
}

fn register_manifest_item(
    e: &quick_xml::events::BytesStart<'_>,
    manifest: &mut HashMap<String, (String, String)>,
    cover_id: &mut Option<String>,
    nav_href: &mut Option<String>,
) {
    let Some(id) = get_attr(e, "id") else {
        return;
    };
    let Some(href) = get_attr(e, "href") else {
        return;
    };
    let media = get_attr(e, "media-type").unwrap_or_default();
    if let Some(props) = get_attr(e, "properties") {
        if props.split_whitespace().any(|p| p == "cover-image") {
            *cover_id = Some(id.clone());
        }
        if props.split_whitespace().any(|p| p == "nav") {
            *nav_href = Some(href.clone());
        }
    }
    manifest.insert(id, (href, media));
}

fn find_opf_path(zip: &mut ZipArchive<File>) -> Result<String> {
    if let Ok(bytes) = read_zip_entry_bounded(zip, "META-INF/container.xml", 256 * 1024) {
        let xml = String::from_utf8_lossy(&bytes);
        let mut reader = Reader::from_str(&xml);
        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e) | Event::Empty(ref e))
                    if e.local_name().as_ref().eq_ignore_ascii_case("rootfile") =>
                {
                    if let Some(full_path) = get_attr(e, "full-path") {
                        return Ok(full_path);
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }
    // Fallback: scan for first *.opf entry
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index_raw(i) {
            let name = glimpse_plugin_common::zip_util::zip_entry_name(&entry);
            if name.to_ascii_lowercase().ends_with(".opf") {
                return Ok(name);
            }
        }
    }
    anyhow::bail!("missing EPUB OPF package file")
}

fn parse_nav_titles(html: &str, nav_path: &str, out: &mut HashMap<String, String>) {
    let base = nav_path
        .rsplit_once('/')
        .map(|(d, _)| format!("{d}/"))
        .unwrap_or_default();
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    let mut cur_href: Option<String> = None;
    let mut cur_text = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.local_name().as_ref().eq_ignore_ascii_case("a") => {
                cur_href = get_attr(e, "href");
                cur_text.clear();
            }
            Ok(Event::Text(ref t)) if cur_href.is_some() => {
                cur_text.push_str(&unescape_html(t.as_ref()));
            }
            Ok(Event::End(ref e)) if e.local_name().as_ref().eq_ignore_ascii_case("a") => {
                if let Some(href) = cur_href.take() {
                    let clean_href = href.split('#').next().unwrap_or(&href);
                    let resolved = join_rel(&base, clean_href);
                    let title = cur_text.trim().to_string();
                    if !title.is_empty() {
                        out.entry(resolved).or_insert(title);
                    }
                }
                cur_text.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn parse_ncx_titles(xml: &str, ncx_path: &str, out: &mut HashMap<String, String>) {
    let base = ncx_path
        .rsplit_once('/')
        .map(|(d, _)| format!("{d}/"))
        .unwrap_or_default();
    let mut reader = Reader::from_str(xml);
    let mut in_text = false;
    let mut label = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "navPoint" => label.clear(),
                "text" => in_text = true,
                "content" => {
                    if let Some(src) = get_attr(e, "src") {
                        let clean = src.split('#').next().unwrap_or(&src);
                        let resolved = join_rel(&base, clean);
                        if !label.trim().is_empty() {
                            out.entry(resolved)
                                .or_insert_with(|| label.trim().to_string());
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) if e.local_name().as_ref() == "content" => {
                if let Some(src) = get_attr(e, "src") {
                    let clean = src.split('#').next().unwrap_or(&src);
                    let resolved = join_rel(&base, clean);
                    if !label.trim().is_empty() {
                        out.entry(resolved)
                            .or_insert_with(|| label.trim().to_string());
                    }
                }
            }
            Ok(Event::Text(ref t)) if in_text => {
                label.push_str(&unescape_html(t.as_ref()));
            }
            Ok(Event::End(ref e)) if e.local_name().as_ref() == "text" => {
                in_text = false;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

fn join_rel(base_dir: &str, rel: &str) -> String {
    let decoded = rel.replace("%20", " ");
    let mut parts: Vec<&str> = base_dir
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    for seg in decoded.trim_start_matches('/').split('/') {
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
