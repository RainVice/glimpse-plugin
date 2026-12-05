use std::{collections::HashMap, path::Path};

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    io::{decode_text_auto, read_bounded},
    ui::base64_decode,
};
use glimpse_plugin_sdk::{CancelToken, InlineSpan};
use quick_xml::{Reader, events::Event};

use crate::html_blocks::{
    BookBlock, BookChapterMeta, BookRenderData, detect_image_format, get_attr, parse_xhtml_blocks,
    unescape_html,
};

const MAX_FB2_BYTES: usize = 16 * 1024 * 1024;
const MAX_MOBI_CHUNK_BYTES: usize = 16 * 1024;

pub fn parse_fb2(path: &Path, chapter_idx: usize, cancel: &CancelToken) -> Result<BookRenderData> {
    let (bytes, _) = read_bounded(path, MAX_FB2_BYTES, cancel)?;
    let (xml, _) = decode_text_auto(&bytes);

    let mut data = BookRenderData {
        format_label: "FictionBook 2 (FB2)",
        ..Default::default()
    };

    let mut sections: Vec<(String, Vec<BookBlock>)> = Vec::new();
    let mut binaries: HashMap<String, Vec<u8>> = HashMap::new();
    let mut cover_href: Option<String> = None;

    let mut reader = Reader::from_str(&xml);
    let mut in_title_info = false;
    let mut in_author = false;
    let mut author_parts: Vec<String> = Vec::new();
    let mut in_body = false;
    let mut in_section = false;
    let mut in_sec_title = false;
    let mut active_tag = String::new();
    let mut active_binary_id: Option<String> = None;
    let mut binary_b64 = String::new();

    let mut cur_sec_title = String::new();
    let mut cur_sec_blocks: Vec<BookBlock> = Vec::new();
    let mut cur_para = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = e.local_name().as_ref().to_ascii_lowercase();
                match tag.as_str() {
                    "title-info" => in_title_info = true,
                    "author" if in_title_info => {
                        in_author = true;
                        author_parts.clear();
                    }
                    "body" => in_body = true,
                    "section" if in_body => {
                        if in_section && (!cur_sec_title.is_empty() || !cur_sec_blocks.is_empty()) {
                            let t = if cur_sec_title.trim().is_empty() {
                                format!("Section {}", sections.len() + 1)
                            } else {
                                cur_sec_title.trim().to_string()
                            };
                            sections.push((t, std::mem::take(&mut cur_sec_blocks)));
                            cur_sec_title.clear();
                        }
                        in_section = true;
                    }
                    "title" if in_section => in_sec_title = true,
                    "p" | "v" | "subtitle" if in_section => cur_para.clear(),
                    "binary" => {
                        active_binary_id = get_attr(e, "id");
                        binary_b64.clear();
                    }
                    "image" => {
                        if let Some(href) = get_attr(e, "href") {
                            let clean = href.trim_start_matches('#').to_string();
                            if in_title_info && cover_href.is_none() {
                                cover_href = Some(clean);
                            } else if in_section {
                                cur_sec_blocks.push(BookBlock::Image {
                                    blob_id: format!("fb2-bin-{clean}"),
                                    alt: String::new(),
                                });
                            }
                        }
                    }
                    _ => {}
                }
                active_tag = tag;
            }
            Ok(Event::Empty(ref e)) => {
                if e.local_name().as_ref().eq_ignore_ascii_case("image")
                    && let Some(href) = get_attr(e, "href")
                {
                    let clean = href.trim_start_matches('#').to_string();
                    if in_title_info && cover_href.is_none() {
                        cover_href = Some(clean);
                    } else if in_section {
                        cur_sec_blocks.push(BookBlock::Image {
                            blob_id: format!("fb2-bin-{clean}"),
                            alt: String::new(),
                        });
                    }
                }
            }
            Ok(Event::Text(ref t)) => {
                if active_binary_id.is_some() {
                    if binary_b64.len() < 4 * 1024 * 1024 {
                        binary_b64.push_str(t.as_ref());
                    }
                    continue;
                }
                let txt = unescape_html(t.as_ref());
                if in_title_info {
                    let trimmed = txt.trim();
                    if !trimmed.is_empty() {
                        if active_tag == "book-title" && data.title.is_none() {
                            data.title = Some(trimmed.to_string());
                        } else if active_tag == "lang" && data.language.is_none() {
                            data.language = Some(trimmed.to_string());
                        } else if in_author
                            && matches!(
                                active_tag.as_str(),
                                "first-name" | "middle-name" | "last-name"
                            )
                        {
                            author_parts.push(trimmed.to_string());
                        }
                    }
                } else if in_section {
                    if in_sec_title {
                        cur_sec_title.push_str(&txt);
                    } else if matches!(
                        active_tag.as_str(),
                        "p" | "v" | "subtitle" | "strong" | "emphasis"
                    ) {
                        cur_para.push_str(&txt);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.local_name().as_ref().to_ascii_lowercase();
                match tag.as_str() {
                    "title-info" => in_title_info = false,
                    "author" if in_author => {
                        in_author = false;
                        if data.author.is_none() && !author_parts.is_empty() {
                            data.author = Some(author_parts.join(" "));
                        }
                    }
                    "title" if in_sec_title => in_sec_title = false,
                    "p" | "v" | "subtitle" if in_section && !in_sec_title => {
                        let s = cur_para.trim().to_string();
                        if !s.is_empty() {
                            if tag == "subtitle" {
                                cur_sec_blocks.push(BookBlock::Heading { level: 3, text: s });
                            } else {
                                cur_sec_blocks.push(BookBlock::Paragraph {
                                    spans: vec![InlineSpan::Plain { text: s }],
                                });
                            }
                        }
                        cur_para.clear();
                    }
                    "section" if in_section => {
                        if !cur_sec_title.is_empty() || !cur_sec_blocks.is_empty() {
                            let t = if cur_sec_title.trim().is_empty() {
                                format!("Section {}", sections.len() + 1)
                            } else {
                                cur_sec_title.trim().to_string()
                            };
                            sections.push((t, std::mem::take(&mut cur_sec_blocks)));
                            cur_sec_title.clear();
                        }
                        in_section = false;
                    }
                    "body" => in_body = false,
                    "binary" => {
                        if let Some(id) = active_binary_id.take()
                            && binaries.len() < 16
                            && let Some(raw) = base64_decode(&binary_b64, 4 * 1024 * 1024)
                        {
                            binaries.insert(id, raw);
                        }
                        binary_b64.clear();
                    }
                    _ => {}
                }
                active_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    for (id, raw) in binaries {
        if let Some(fmt) = detect_image_format(&raw) {
            let key = format!("fb2-bin-{id}");
            if cover_href.as_deref() == Some(id.as_str()) {
                data.cover_blob = Some(key.clone());
            }
            data.blobs.insert(key, (raw, fmt));
        }
    }

    let active = chapter_idx.min(sections.len().saturating_sub(1));
    data.active_chapter = active;
    for (title, _) in &sections {
        data.chapters.push(BookChapterMeta {
            title: title.clone(),
            depth: 0,
        });
    }
    if let Some((title, mut blks)) = sections.into_iter().nth(active) {
        let mut all = vec![BookBlock::Heading {
            level: 1,
            text: title,
        }];
        all.append(&mut blks);
        data.blocks = all;
    }

    Ok(data)
}

pub fn parse_mobi(path: &Path, chapter_idx: usize) -> Result<BookRenderData> {
    let book = mobi::Mobi::from_path(path).map_err(|e| anyhow::anyhow!("MOBI parse error: {e}"))?;
    if !matches!(book.encryption(), mobi::headers::Encryption::No) {
        bail!("DRM-encrypted MOBI/AZW3 file cannot be decrypted");
    }

    let mut data = BookRenderData {
        format_label: "Kindle eBook (MOBI/AZW3)",
        title: {
            let t = book.title();
            (!t.trim().is_empty()).then_some(t)
        },
        author: book.author(),
        publisher: book.publisher(),
        language: Some(format!("{:?}", book.language())),
        description: book.description(),
        ..Default::default()
    };

    // Load cover / first image record if available
    let img_records = book.image_records();
    if let Some(first) = img_records.first()
        && let Some(fmt) = detect_image_format(first.content)
    {
        data.blobs
            .insert("mobi-cover".to_string(), (first.content.to_vec(), fmt));
        data.cover_blob = Some("mobi-cover".to_string());
    }

    let html = book.content_as_string_lossy();
    let chunks = split_html_into_chapters(&html, MAX_MOBI_CHUNK_BYTES);
    let total = chunks.len().max(1);
    let active = chapter_idx.min(total.saturating_sub(1));
    data.active_chapter = active;
    for i in 0..total {
        data.chapters.push(BookChapterMeta {
            title: format!("Part {}", i + 1),
            depth: 0,
        });
    }

    if let Some(chunk) = chunks.get(active) {
        data.blocks = parse_xhtml_blocks(chunk, |_| None);
    }

    Ok(data)
}

fn split_html_into_chapters(html: &str, approx_chunk: usize) -> Vec<String> {
    if html.len() <= approx_chunk {
        return vec![html.to_string()];
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < html.len() && parts.len() < 200 {
        let mut end = (start + approx_chunk).min(html.len());
        while end < html.len() && !html.is_char_boundary(end) {
            end += 1;
        }
        // Try to end cleanly at a closing paragraph/div tag
        if end < html.len() {
            let window_start = end.saturating_sub(1024).max(start);
            let mut ws = window_start;
            while ws < end && !html.is_char_boundary(ws) {
                ws += 1;
            }
            if let Some(rel) = html[ws..end]
                .rfind("</p>")
                .or_else(|| html[ws..end].rfind("</div>"))
            {
                end = ws + rel + 4;
                if end > html.len() {
                    end = html.len();
                }
            }
        }
        parts.push(html[start..end].to_string());
        start = end;
    }
    parts
}
