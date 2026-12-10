use std::path::Path;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    html_util::extract_html_attr,
    richtext::{has_non_empty_spans, push_inline_span, trim_inline_spans},
};
use glimpse_plugin_sdk::{CancelToken, InlineSpan, TableAlignment, resolve_local_asset_path};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const MAX_BLOCKS: usize = 4_000;

#[derive(Debug, Clone)]
pub(crate) enum MarkdownBlock {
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
        language: Option<String>,
        code: String,
        rendered_svg: Option<String>,
        render_error: Option<String>,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        depth: u8,
        checked: Option<bool>,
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

pub(crate) fn looks_like_mermaid(content: &str) -> bool {
    for raw_line in content.lines().take(24) {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}');
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        return lower.starts_with("flowchart ")
            || lower == "flowchart"
            || lower.starts_with("graph ")
            || lower == "sequencediagram"
            || lower.starts_with("sequencediagram ")
            || lower == "classdiagram"
            || lower.starts_with("classdiagram ")
            || lower == "statediagram"
            || lower.starts_with("statediagram-v2")
            || lower == "erdiagram"
            || lower == "gantt"
            || lower == "pie"
            || lower.starts_with("pie ")
            || lower == "mindmap"
            || lower == "gitgraph"
            || lower == "timeline"
            || lower == "journey"
            || lower.starts_with("quadrantchart")
            || lower.starts_with("requirementdiagram")
            || lower.starts_with("c4context")
            || lower.starts_with("xychart-beta")
            || lower.starts_with("block-beta")
            || lower.starts_with("sankey-beta")
            || lower.starts_with("packet-beta");
    }
    false
}

fn resolve_asset(src: &str, base_dir: Option<&Path>) -> Option<String> {
    base_dir.and_then(|dir| resolve_local_asset_path(dir, src))
}

/// Merges adjacent `BlockQuote` blocks so multi-line / multi-paragraph quotes render as one
/// cohesive editorial callout with a single continuous left rule.
pub(crate) fn merge_adjacent_blockquotes(blocks: Vec<MarkdownBlock>) -> Vec<MarkdownBlock> {
    let mut merged: Vec<MarkdownBlock> = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let MarkdownBlock::BlockQuote { spans } = block {
            if let Some(MarkdownBlock::BlockQuote { spans: prev_spans }) = merged.last_mut() {
                prev_spans.push(InlineSpan::Plain {
                    text: "\n".to_string(),
                });
                prev_spans.extend(spans);
            } else {
                merged.push(MarkdownBlock::BlockQuote { spans });
            }
        } else {
            merged.push(block);
        }
    }
    merged
}

fn push_block(blocks: &mut Vec<MarkdownBlock>, block: MarkdownBlock, hit_limit: &mut bool) {
    if blocks.len() < MAX_BLOCKS {
        blocks.push(block);
    } else {
        *hit_limit = true;
    }
}

/// Extracts all HTML `<img ... src="..." alt="..." ...>` tags from raw HTML fragments
/// embedded in Markdown (widely used in GitHub READMEs).
fn extract_html_images(html: &str, base_dir: Option<&Path>) -> Vec<MarkdownBlock> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<img") {
        let tag_start = cursor + rel;
        let after_tag = tag_start + 4;
        if after_tag < lower.len()
            && !lower.as_bytes()[after_tag].is_ascii_whitespace()
            && lower.as_bytes()[after_tag] != b'/'
            && lower.as_bytes()[after_tag] != b'>'
        {
            cursor = after_tag;
            continue;
        }
        let Some(rel_end) = html[after_tag..].find('>') else {
            break;
        };
        let attrs = &html[after_tag..after_tag + rel_end];
        cursor = after_tag + rel_end + 1;

        if let Some(src) = extract_html_attr(attrs, "src") {
            let alt = extract_html_attr(attrs, "alt").unwrap_or_default();
            let resolved_path = resolve_asset(&src, base_dir);
            out.push(MarkdownBlock::Image {
                alt,
                src,
                resolved_path,
            });
        }
    }
    out
}

#[derive(Default)]
struct InlineStyleState {
    strong_depth: usize,
    emphasis_depth: usize,
    strike_depth: usize,
    html_code_depth: usize,
    active_link: Option<String>,
}

impl InlineStyleState {
    fn reset(&mut self) {
        self.strong_depth = 0;
        self.emphasis_depth = 0;
        self.strike_depth = 0;
        self.html_code_depth = 0;
        self.active_link = None;
    }

    fn make_text_span(&self, text: String) -> InlineSpan {
        if let Some(url) = &self.active_link {
            InlineSpan::Link {
                text,
                url: url.clone(),
            }
        } else if self.html_code_depth > 0 {
            InlineSpan::Code { text }
        } else if self.strike_depth > 0 {
            InlineSpan::Strike { text }
        } else if self.strong_depth > 0 && self.emphasis_depth > 0 {
            InlineSpan::BoldItalic { text }
        } else if self.strong_depth > 0 {
            InlineSpan::Bold { text }
        } else if self.emphasis_depth > 0 {
            InlineSpan::Italic { text }
        } else {
            InlineSpan::Plain { text }
        }
    }

    fn apply_inline_html_tag(&mut self, raw: &str, spans: &mut Vec<InlineSpan>) {
        let trimmed = raw.trim();
        if !trimmed.starts_with('<') || !trimmed.ends_with('>') || trimmed.len() < 3 {
            return;
        }
        let inner = trimmed[1..trimmed.len() - 1].trim();
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            return;
        }
        let is_closing = inner.starts_with('/');
        let is_self_closing = inner.ends_with('/');
        let clean = inner.trim_start_matches('/').trim_end_matches('/').trim();
        let name_end = clean
            .find(|c: char| c.is_whitespace())
            .unwrap_or(clean.len());
        let tag_name = clean[..name_end].to_ascii_lowercase();
        let attrs = &clean[name_end..];

        match tag_name.as_str() {
            "br" => {
                push_inline_span(spans, InlineSpan::Plain { text: "\n".into() });
            }
            "b" | "strong" => {
                if is_closing {
                    self.strong_depth = self.strong_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.strong_depth += 1;
                }
            }
            "i" | "em" => {
                if is_closing {
                    self.emphasis_depth = self.emphasis_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.emphasis_depth += 1;
                }
            }
            "code" | "kbd" => {
                if is_closing {
                    self.html_code_depth = self.html_code_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.html_code_depth += 1;
                }
            }
            "s" | "del" | "strike" => {
                if is_closing {
                    self.strike_depth = self.strike_depth.saturating_sub(1);
                } else if !is_self_closing {
                    self.strike_depth += 1;
                }
            }
            "a" => {
                if is_closing {
                    self.active_link = None;
                } else if !is_self_closing {
                    self.active_link = extract_html_attr(attrs, "href");
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn parse_markdown_blocks(
    input: &str,
    base_dir: Option<&Path>,
    dark_mode: bool,
    cancel: &CancelToken,
) -> Result<(Vec<MarkdownBlock>, bool)> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_MATH);

    let parser = Parser::new_ext(input, options);
    let mut blocks = Vec::new();
    let mut hit_block_limit = false;

    let mut heading_level: Option<u8> = None;
    let mut in_paragraph = false;
    let mut blockquote_depth = 0usize;
    let mut in_code_block: Option<Option<String>> = None;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut list_item_depth = 0usize;
    let mut list_item_checked: Option<bool> = None;

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_alignments: Vec<TableAlignment> = Vec::new();
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut current_row: Vec<Vec<InlineSpan>> = Vec::new();

    let mut inline = InlineStyleState::default();
    let mut active_image: Option<(String, String)> = None;

    let mut code_buf = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();

    let flush_pending_list_item = |blocks: &mut Vec<MarkdownBlock>,
                                   hit_limit: &mut bool,
                                   list_stack: &mut [Option<u64>],
                                   list_item_checked: &mut Option<bool>,
                                   spans: &mut Vec<InlineSpan>| {
        if has_non_empty_spans(spans) {
            let depth = list_stack.len().saturating_sub(1).min(u8::MAX as usize) as u8;
            let (ordered, index) = match list_stack.last_mut() {
                Some(Some(n)) => {
                    let cur = *n;
                    *n += 1;
                    (true, Some(cur))
                }
                _ => (false, None),
            };
            push_block(
                blocks,
                MarkdownBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    checked: list_item_checked.take(),
                    spans: trim_inline_spans(std::mem::take(spans)),
                },
                hit_limit,
            );
        }
        spans.clear();
    };

    for event in parser {
        if cancel.is_cancelled() {
            bail!("markdown parse cancelled");
        }
        if hit_block_limit {
            break;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    spans.clear();
                    inline.reset();
                    heading_level = Some(heading_to_u8(level));
                }
                Tag::Paragraph => {
                    if list_item_depth == 0 && blockquote_depth == 0 {
                        spans.clear();
                        inline.reset();
                        in_paragraph = true;
                    } else if has_non_empty_spans(&spans) {
                        push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                    }
                }
                Tag::BlockQuote(_) => {
                    if blockquote_depth == 0 {
                        if list_item_depth > 0 {
                            flush_pending_list_item(
                                &mut blocks,
                                &mut hit_block_limit,
                                &mut list_stack,
                                &mut list_item_checked,
                                &mut spans,
                            );
                        } else {
                            spans.clear();
                        }
                        inline.reset();
                    }
                    blockquote_depth += 1;
                }
                Tag::CodeBlock(kind) => {
                    // If a code block starts inside a list item or blockquote, flush any preceding text first.
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    } else if blockquote_depth > 0 && has_non_empty_spans(&spans) {
                        push_block(
                            &mut blocks,
                            MarkdownBlock::BlockQuote {
                                spans: trim_inline_spans(std::mem::take(&mut spans)),
                            },
                            &mut hit_block_limit,
                        );
                    }
                    code_buf.clear();
                    spans.clear();
                    inline.reset();
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let token = info
                                .trim()
                                .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
                                .next()
                                .unwrap_or("")
                                .trim_start_matches('.')
                                .to_string();
                            if token.is_empty() { None } else { Some(token) }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    in_code_block = Some(lang);
                }
                Tag::List(start) => {
                    // Flush parent list item BEFORE pushing nested list so parent text is never lost
                    // and receives the outer indentation depth.
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                        inline.reset();
                    }
                    list_stack.push(start);
                }
                Tag::Item => {
                    spans.clear();
                    inline.reset();
                    list_item_depth += 1;
                    list_item_checked = None;
                }
                Tag::Table(aligns) => {
                    if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    }
                    in_table = true;
                    table_alignments = aligns.into_iter().map(map_table_alignment).collect();
                    table_headers.clear();
                    table_rows.clear();
                    current_row.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    spans.clear();
                    inline.reset();
                }
                Tag::Strong => inline.strong_depth += 1,
                Tag::Emphasis => inline.emphasis_depth += 1,
                Tag::Strikethrough => inline.strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    inline.active_link = Some(dest_url.to_string());
                }
                Tag::Image { dest_url, .. } => {
                    active_image = Some((dest_url.to_string(), String::new()));
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_level.take() {
                        let heading_spans = trim_inline_spans(std::mem::take(&mut spans));
                        if has_non_empty_spans(&heading_spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Heading {
                                    level,
                                    spans: heading_spans,
                                },
                                &mut hit_block_limit,
                            );
                        }
                    }
                    spans.clear();
                    inline.reset();
                }
                TagEnd::Paragraph => {
                    if in_paragraph {
                        in_paragraph = false;
                        if has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Paragraph {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        spans.clear();
                        inline.reset();
                    }
                }
                TagEnd::BlockQuote(_) => {
                    blockquote_depth = blockquote_depth.saturating_sub(1);
                    if blockquote_depth == 0 {
                        if has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::BlockQuote {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        spans.clear();
                        inline.reset();
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(mut language) = in_code_block.take() {
                        let code = code_buf.trim_end_matches('\n').to_string();
                        let explicit_mermaid = language.as_deref().is_some_and(|l| {
                            l.eq_ignore_ascii_case("mermaid") || l.eq_ignore_ascii_case("mmd")
                        });
                        let explicit_math = language.as_deref().is_some_and(|l| {
                            l.eq_ignore_ascii_case("math")
                                || l.eq_ignore_ascii_case("latex")
                                || l.eq_ignore_ascii_case("tex")
                                || l.eq_ignore_ascii_case("katex")
                        });
                        let auto_mermaid = language.is_none() && looks_like_mermaid(&code);
                        let is_mermaid = explicit_mermaid || auto_mermaid;

                        if auto_mermaid {
                            language = Some("Mermaid (auto)".to_string());
                        }

                        let (rendered_svg, render_error) = if is_mermaid {
                            render_mermaid_safe(&code, dark_mode)
                        } else if explicit_math {
                            render_math_svg_safe(&code, dark_mode)
                        } else {
                            (None, None)
                        };

                        push_block(
                            &mut blocks,
                            MarkdownBlock::CodeBlock {
                                language,
                                code,
                                rendered_svg,
                                render_error,
                            },
                            &mut hit_block_limit,
                        );
                    }
                    code_buf.clear();
                    spans.clear();
                    inline.reset();
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::Item => {
                    flush_pending_list_item(
                        &mut blocks,
                        &mut hit_block_limit,
                        &mut list_stack,
                        &mut list_item_checked,
                        &mut spans,
                    );
                    list_item_depth = list_item_depth.saturating_sub(1);
                    inline.reset();
                }
                TagEnd::TableCell => {
                    current_row.push(trim_inline_spans(std::mem::take(&mut spans)));
                    inline.reset();
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut current_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    push_block(
                        &mut blocks,
                        MarkdownBlock::Table {
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                            alignments: std::mem::take(&mut table_alignments),
                        },
                        &mut hit_block_limit,
                    );
                }
                TagEnd::Strong => inline.strong_depth = inline.strong_depth.saturating_sub(1),
                TagEnd::Emphasis => {
                    inline.emphasis_depth = inline.emphasis_depth.saturating_sub(1);
                }
                TagEnd::Strikethrough => {
                    inline.strike_depth = inline.strike_depth.saturating_sub(1);
                }
                TagEnd::Link => inline.active_link = None,
                TagEnd::Image => {
                    if let Some((src, alt)) = active_image.take() {
                        if in_table {
                            // Keep inline table badges inside the cell instead of breaking the table.
                            let label = if alt.is_empty() { src } else { alt };
                            push_inline_span(&mut spans, inline.make_text_span(label));
                        } else {
                            let resolved_path = resolve_asset(&src, base_dir);
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Image {
                                    alt,
                                    src,
                                    resolved_path,
                                },
                                &mut hit_block_limit,
                            );
                        }
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&t);
                    continue;
                }
                if in_code_block.is_some() {
                    code_buf.push_str(&t);
                } else {
                    push_inline_span(&mut spans, inline.make_text_span(t.to_string()));
                }
            }
            Event::Code(c) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&c);
                    continue;
                }
                if in_code_block.is_some() {
                    code_buf.push_str(&c);
                } else {
                    let span = if let Some(url) = &inline.active_link {
                        InlineSpan::Link {
                            text: c.to_string(),
                            url: url.clone(),
                        }
                    } else {
                        InlineSpan::Code {
                            text: c.to_string(),
                        }
                    };
                    push_inline_span(&mut spans, span);
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&raw);
                } else {
                    let imgs = if in_table {
                        Vec::new()
                    } else {
                        extract_html_images(&raw, base_dir)
                    };
                    if !imgs.is_empty() {
                        if in_paragraph && has_non_empty_spans(&spans) {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Paragraph {
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                        for img in imgs {
                            push_block(&mut blocks, img, &mut hit_block_limit);
                        }
                    } else {
                        inline.apply_inline_html_tag(&raw, &mut spans);
                    }
                }
            }
            Event::SoftBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: " ".into() });
                }
            }
            Event::HardBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
            }
            Event::Rule => push_block(&mut blocks, MarkdownBlock::Rule, &mut hit_block_limit),
            Event::TaskListMarker(checked) => {
                list_item_checked = Some(checked);
            }
            Event::InlineMath(tex) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&tex);
                } else {
                    push_inline_span(&mut spans, render_inline_math(&tex));
                }
            }
            Event::DisplayMath(tex) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&tex);
                } else {
                    if in_paragraph && has_non_empty_spans(&spans) {
                        push_block(
                            &mut blocks,
                            MarkdownBlock::Paragraph {
                                spans: trim_inline_spans(std::mem::take(&mut spans)),
                            },
                            &mut hit_block_limit,
                        );
                    } else if list_item_depth > 0 && has_non_empty_spans(&spans) {
                        flush_pending_list_item(
                            &mut blocks,
                            &mut hit_block_limit,
                            &mut list_stack,
                            &mut list_item_checked,
                            &mut spans,
                        );
                    }
                    let code = tex.trim().to_string();
                    let (rendered_svg, render_error) = render_math_svg_safe(&code, dark_mode);
                    push_block(
                        &mut blocks,
                        MarkdownBlock::CodeBlock {
                            language: Some("LaTeX Math".to_string()),
                            code,
                            rendered_svg,
                            render_error,
                        },
                        &mut hit_block_limit,
                    );
                }
            }
            _ => {}
        }
    }

    Ok((blocks, hit_block_limit))
}

const fn map_table_alignment(align: Alignment) -> TableAlignment {
    match align {
        Alignment::None => TableAlignment::None,
        Alignment::Left => TableAlignment::Left,
        Alignment::Center => TableAlignment::Center,
        Alignment::Right => TableAlignment::Right,
    }
}

pub(crate) fn render_mermaid_safe(
    source: &str,
    dark_mode: bool,
) -> (Option<String>, Option<String>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let theme = if dark_mode {
        mermaid_svg::Theme::dark()
    } else {
        mermaid_svg::Theme::default_theme()
    };
    match std::panic::catch_unwind(|| mermaid_svg::render_with(trimmed, &theme)) {
        Ok(Ok(svg)) if svg.contains("<svg") => (Some(svg), None),
        Ok(Ok(_)) => (None, Some("empty SVG output".to_string())),
        Ok(Err(err)) => (None, Some(err.to_string())),
        Err(_) => (None, Some("diagram parser error".to_string())),
    }
}

fn render_inline_math(tex: &str) -> InlineSpan {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return InlineSpan::Plain {
            text: String::new(),
        };
    }
    let opts = mathra::Options {
        display: false,
        ..Default::default()
    };
    match std::panic::catch_unwind(|| mathra::convert(trimmed, &opts)) {
        Ok(Ok(out)) if !out.text.trim().is_empty() => InlineSpan::Italic { text: out.text },
        _ => InlineSpan::Code {
            text: trimmed.to_string(),
        },
    }
}

pub(crate) fn render_math_svg_safe(
    source: &str,
    dark_mode: bool,
) -> (Option<String>, Option<String>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let opts = mathra::Options {
        display: true,
        ..Default::default()
    };
    match std::panic::catch_unwind(|| mathra::convert(trimmed, &opts)) {
        Ok(Ok(out)) if out.svg.contains("<svg") => {
            let ink = if dark_mode { "#e4e4e7" } else { "#18181b" };
            let styled = adapt_math_svg(&out.svg, ink);
            (Some(styled), None)
        }
        Ok(Ok(_)) => (None, Some("empty math SVG output".to_string())),
        Ok(Err(err)) => (None, Some(err.to_string())),
        Err(_) => (None, Some("math renderer error".to_string())),
    }
}

/// Replaces `currentColor` with explicit theme ink and adds a concrete `font-size` so
/// standalone SVG rasterizers (`resvg`) scale `em`-based math dimensions crisply.
fn adapt_math_svg(svg: &str, ink: &str) -> String {
    let recolored = svg.replace("currentColor", ink);
    if let Some(pos) = recolored.find("<svg ") {
        let mut out = String::with_capacity(recolored.len() + 24);
        out.push_str(&recolored[..pos + 5]);
        out.push_str("font-size=\"22\" ");
        out.push_str(&recolored[pos + 5..]);
        out
    } else {
        recolored
    }
}

const fn heading_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}
