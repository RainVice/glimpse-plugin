use std::path::Path;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    html_util::{
        decode_entities as decode_html_entities, extract_html_attr_decoded as extract_attr,
    },
    richtext::{has_non_empty_spans, push_inline_span, trim_inline_spans},
};
use glimpse_plugin_sdk::{CancelToken, InlineSpan, TableAlignment, resolve_local_asset_path};

const MAX_BLOCKS: usize = 4_000;

#[derive(Debug, Clone)]
pub(crate) enum HtmlBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    BlockQuote {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        code: String,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        depth: u8,
        spans: Vec<InlineSpan>,
    },
    Rule,
    Table {
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        alignments: Vec<TableAlignment>,
    },
    Image {
        alt: String,
        src: String,
        resolved_path: Option<String>,
    },
}

fn resolve_asset(src: &str, base_dir: Option<&Path>) -> Option<String> {
    base_dir.and_then(|dir| resolve_local_asset_path(dir, src))
}

fn push_html_block(blocks: &mut Vec<HtmlBlock>, block: HtmlBlock, hit_limit: &mut bool) {
    if blocks.len() < MAX_BLOCKS {
        blocks.push(block);
    } else {
        *hit_limit = true;
    }
}

fn parse_html_align(attrs: &str) -> TableAlignment {
    match extract_attr(attrs, "align")
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("left") => TableAlignment::Left,
        Some("center") => TableAlignment::Center,
        Some("right") => TableAlignment::Right,
        _ => TableAlignment::None,
    }
}

/// Lightweight, resilient pure-Rust HTML-to-blocks parser supporting headings,
/// paragraphs with inline bold/italic/code/strike/links, nested lists, rich tables,
/// preformatted code blocks, blockquotes, horizontal rules, and local images.
pub(crate) fn parse_html_to_blocks(
    html: &str,
    base_dir: Option<&Path>,
    cancel: &CancelToken,
) -> Result<(Option<String>, Vec<HtmlBlock>, bool)> {
    let mut blocks = Vec::new();
    let mut hit_block_limit = false;
    let mut page_title: Option<String> = None;

    let mut skip_depth = 0usize; // <script>, <style>, <noscript>, <svg>
    let mut in_title = false;
    let mut title_buf = String::new();
    let mut in_pre = false;
    let mut pre_buf = String::new();

    let mut heading_level: Option<u8> = None;
    let mut in_blockquote = false;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut li_depth = 0usize;
    let mut in_table = false;
    let mut table_alignments: Vec<TableAlignment> = Vec::new();
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut cur_row: Vec<Vec<InlineSpan>> = Vec::new();
    let mut cur_row_alignments: Vec<TableAlignment> = Vec::new();
    let mut cur_row_is_header = false;

    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut active_href: Option<String> = None;

    let mut spans: Vec<InlineSpan> = Vec::new();

    let reset_inline = |bold: &mut usize,
                        italic: &mut usize,
                        code: &mut usize,
                        strike: &mut usize,
                        href: &mut Option<String>| {
        *bold = 0;
        *italic = 0;
        *code = 0;
        *strike = 0;
        *href = None;
    };

    let flush_paragraph =
        |blocks: &mut Vec<HtmlBlock>, hit_limit: &mut bool, sp: &mut Vec<InlineSpan>| {
            let trimmed = trim_inline_spans(std::mem::take(sp));
            if has_non_empty_spans(&trimmed) {
                push_html_block(blocks, HtmlBlock::Paragraph { spans: trimmed }, hit_limit);
            }
        };

    let flush_list_item = |blocks: &mut Vec<HtmlBlock>,
                           hit_limit: &mut bool,
                           list_stack: &mut [Option<u64>],
                           sp: &mut Vec<InlineSpan>| {
        let trimmed = trim_inline_spans(std::mem::take(sp));
        if has_non_empty_spans(&trimmed) {
            let depth = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
            let (ordered, index) = match list_stack.last_mut() {
                Some(Some(n)) => {
                    let cur = *n;
                    *n += 1;
                    (true, Some(cur))
                }
                _ => (false, None),
            };
            push_html_block(
                blocks,
                HtmlBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    spans: trimmed,
                },
                hit_limit,
            );
        }
    };

    let bytes = html.as_bytes();
    let mut i = 0;

    while i < bytes.len() && !hit_block_limit {
        if cancel.is_cancelled() {
            bail!("html parse cancelled");
        }

        if bytes[i] == b'<' {
            // HTML comment `<!-- ... -->`
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                    continue;
                }
                break;
            }

            let Some(rel_end) = html[i..].find('>') else {
                break;
            };
            let raw_tag = &html[i + 1..i + rel_end];
            i += rel_end + 1;

            let trimmed_tag = raw_tag.trim();
            if trimmed_tag.is_empty()
                || trimmed_tag.starts_with('!')
                || trimmed_tag.starts_with('?')
            {
                continue;
            }

            let is_closing = trimmed_tag.starts_with('/');
            let tag_inner = trimmed_tag
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let tag_name_end = tag_inner
                .find(|c: char| c.is_whitespace())
                .unwrap_or(tag_inner.len());
            let tag_name = tag_inner[..tag_name_end].to_ascii_lowercase();
            let attrs = &tag_inner[tag_name_end..];

            if matches!(tag_name.as_str(), "script" | "style" | "noscript" | "svg") {
                if is_closing {
                    skip_depth = skip_depth.saturating_sub(1);
                } else if !trimmed_tag.ends_with('/') {
                    skip_depth += 1;
                }
                continue;
            }
            if skip_depth > 0 {
                continue;
            }

            if tag_name == "title" {
                if is_closing {
                    in_title = false;
                    let t = collapse_ws(&title_buf);
                    if !t.is_empty() {
                        page_title = Some(t);
                    }
                    title_buf.clear();
                } else {
                    in_title = true;
                    title_buf.clear();
                }
                continue;
            }

            if tag_name == "pre" {
                if is_closing {
                    in_pre = false;
                    let code = decode_html_entities(&pre_buf)
                        .trim_matches('\n')
                        .to_string();
                    if !code.is_empty() {
                        push_html_block(
                            &mut blocks,
                            HtmlBlock::CodeBlock { code },
                            &mut hit_block_limit,
                        );
                    }
                    pre_buf.clear();
                } else {
                    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    reset_inline(
                        &mut bold_depth,
                        &mut italic_depth,
                        &mut code_depth,
                        &mut strike_depth,
                        &mut active_href,
                    );
                    in_pre = true;
                    pre_buf.clear();
                }
                continue;
            }
            if in_pre {
                continue;
            }

            match tag_name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let lvl = tag_name.as_bytes()[1] - b'0';
                    if is_closing {
                        let heading_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&heading_spans) {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::Heading {
                                    level: heading_level.take().unwrap_or(lvl),
                                    spans: heading_spans,
                                },
                                &mut hit_block_limit,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        heading_level = Some(lvl);
                    }
                }
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" => {
                    if li_depth == 0 && !in_table && !in_blockquote && heading_level.is_none() {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    }
                }
                "br" => {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
                "hr" => {
                    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                    push_html_block(&mut blocks, HtmlBlock::Rule, &mut hit_block_limit);
                }
                "blockquote" => {
                    if is_closing {
                        in_blockquote = false;
                        let quote_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&quote_spans) {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::BlockQuote { spans: quote_spans },
                                &mut hit_block_limit,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        in_blockquote = true;
                    }
                }
                "ul" | "ol" => {
                    if is_closing {
                        list_stack.pop();
                    } else {
                        if li_depth > 0 {
                            flush_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut spans,
                            );
                        } else {
                            flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        }
                        list_stack.push(if tag_name == "ol" { Some(1) } else { None });
                    }
                }
                "li" => {
                    if is_closing {
                        flush_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut spans,
                        );
                        li_depth = li_depth.saturating_sub(1);
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        if li_depth == 0 {
                            flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        } else {
                            flush_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut spans,
                            );
                        }
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                        li_depth += 1;
                    }
                }
                "table" => {
                    if is_closing {
                        in_table = false;
                        if !table_headers.is_empty() || !table_rows.is_empty() {
                            push_html_block(
                                &mut blocks,
                                HtmlBlock::Table {
                                    headers: std::mem::take(&mut table_headers),
                                    rows: std::mem::take(&mut table_rows),
                                    alignments: std::mem::take(&mut table_alignments),
                                },
                                &mut hit_block_limit,
                            );
                        }
                    } else {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        in_table = true;
                        table_alignments.clear();
                        table_headers.clear();
                        table_rows.clear();
                    }
                }
                "tr" => {
                    if is_closing {
                        if !cur_row.is_empty() {
                            if cur_row_is_header && table_headers.is_empty() {
                                table_headers = std::mem::take(&mut cur_row);
                                if cur_row_alignments
                                    .iter()
                                    .any(|a| *a != TableAlignment::None)
                                {
                                    table_alignments = std::mem::take(&mut cur_row_alignments);
                                } else {
                                    cur_row_alignments.clear();
                                }
                            } else {
                                table_rows.push(std::mem::take(&mut cur_row));
                                cur_row_alignments.clear();
                            }
                        }
                        cur_row_is_header = false;
                    } else {
                        cur_row.clear();
                        cur_row_alignments.clear();
                        cur_row_is_header = false;
                    }
                }
                "th" | "td" => {
                    if is_closing {
                        cur_row.push(trim_inline_spans(std::mem::take(&mut spans)));
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    } else {
                        if tag_name == "th" {
                            cur_row_is_header = true;
                        }
                        cur_row_alignments.push(parse_html_align(attrs));
                        spans.clear();
                        reset_inline(
                            &mut bold_depth,
                            &mut italic_depth,
                            &mut code_depth,
                            &mut strike_depth,
                            &mut active_href,
                        );
                    }
                }
                "img" => {
                    if !in_table && let Some(src) = extract_attr(attrs, "src") {
                        flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
                        let alt = extract_attr(attrs, "alt").unwrap_or_default();
                        let resolved_path = resolve_asset(&src, base_dir);
                        push_html_block(
                            &mut blocks,
                            HtmlBlock::Image {
                                alt,
                                src,
                                resolved_path,
                            },
                            &mut hit_block_limit,
                        );
                    }
                }
                "b" | "strong" => {
                    if is_closing {
                        bold_depth = bold_depth.saturating_sub(1);
                    } else {
                        bold_depth += 1;
                    }
                }
                "i" | "em" => {
                    if is_closing {
                        italic_depth = italic_depth.saturating_sub(1);
                    } else {
                        italic_depth += 1;
                    }
                }
                "code" | "kbd" => {
                    if is_closing {
                        code_depth = code_depth.saturating_sub(1);
                    } else {
                        code_depth += 1;
                    }
                }
                "s" | "del" | "strike" => {
                    if is_closing {
                        strike_depth = strike_depth.saturating_sub(1);
                    } else {
                        strike_depth += 1;
                    }
                }
                "a" => {
                    if is_closing {
                        active_href = None;
                    } else {
                        active_href = extract_attr(attrs, "href");
                    }
                }
                _ => {}
            }
        } else {
            let next_tag = html[i..].find('<').map(|o| i + o).unwrap_or(html.len());
            let raw_text = &html[i..next_tag];
            i = next_tag;

            if skip_depth > 0 {
                continue;
            }
            if in_title {
                title_buf.push_str(&decode_html_entities(raw_text));
                continue;
            }
            if in_pre {
                pre_buf.push_str(raw_text);
                continue;
            }

            let decoded = decode_html_entities(raw_text);
            let normalized = collapse_inline_ws(&decoded);
            if normalized.is_empty() {
                continue;
            }

            let span = if let Some(url) = &active_href {
                InlineSpan::Link {
                    text: normalized,
                    url: url.clone(),
                }
            } else if code_depth > 0 {
                InlineSpan::Code { text: normalized }
            } else if strike_depth > 0 {
                InlineSpan::Strike { text: normalized }
            } else if bold_depth > 0 && italic_depth > 0 {
                InlineSpan::BoldItalic { text: normalized }
            } else if bold_depth > 0 {
                InlineSpan::Bold { text: normalized }
            } else if italic_depth > 0 {
                InlineSpan::Italic { text: normalized }
            } else {
                InlineSpan::Plain { text: normalized }
            };
            push_inline_span(&mut spans, span);
        }
    }

    flush_paragraph(&mut blocks, &mut hit_block_limit, &mut spans);
    Ok((page_title, blocks, hit_block_limit))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_inline_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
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
    if out.trim().is_empty() {
        String::new()
    } else {
        out
    }
}
