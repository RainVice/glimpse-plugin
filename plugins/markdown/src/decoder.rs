use std::{fs::File, io::Read, path::Path};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, InlineSpan, MarkdownBlock, PreviewAction, PreviewBody,
    PreviewDocument, PropertyItem, TableAlignment, extract_html_attr, format_bytes,
    looks_like_mermaid, resolve_local_asset_path,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const MAX_MARKDOWN_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 4_000;

pub struct MarkdownDecoder;

impl Decoder for MarkdownDecoder {
    fn id(&self) -> &'static str {
        "dev.glimpse.markdown"
    }

    fn priority(&self) -> i32 {
        55
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        matches!(
            probe.extension.as_deref(),
            Some("md" | "markdown" | "mdown" | "mkd" | "mdx")
        )
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("markdown decode cancelled");
        }
        let mut raw_bytes = Vec::new();
        let mut file_truncated = false;
        if probe.file_size > 0 {
            let mut file = File::open(&probe.path)?;
            let to_read = usize::try_from(probe.file_size.min(MAX_MARKDOWN_BYTES as u64))
                .unwrap_or(MAX_MARKDOWN_BYTES);
            file_truncated = probe.file_size > to_read as u64;
            raw_bytes.resize(to_read, 0);
            let n = file.read(&mut raw_bytes)?;
            raw_bytes.truncate(n);
        }

        let raw_markdown = String::from_utf8_lossy(&raw_bytes).into_owned();
        let base_dir = probe.path.parent();
        let (blocks, hit_block_limit) = parse_markdown_blocks(&raw_markdown, base_dir, cancel)?;
        let truncated = file_truncated || hit_block_limit;
        let headings = blocks
            .iter()
            .filter(|b| matches!(b, MarkdownBlock::Heading { .. }))
            .count();

        let subtitle = Some(format!(
            "Markdown · {} · {} blocks",
            format_bytes(probe.file_size),
            blocks.len()
        ));

        let properties = vec![
            PropertyItem::new("Type", "Markdown"),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Headings", headings.to_string()),
            PropertyItem::new("Blocks", blocks.len().to_string()),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Markdown {
                blocks,
                raw_markdown,
                // Source and fenced code highlights are enriched once centrally in `glimpse-worker`.
                source_highlighted_lines: None,
                truncated,
            },
            properties,
            actions: vec![PreviewAction::new("copy_text", "Copy Markdown").with_shortcut("Ctrl+C")],
        })
    }
}

fn push_inline_span(spans: &mut Vec<InlineSpan>, span: InlineSpan) {
    if span.text().is_empty() {
        return;
    }
    if let (Some(InlineSpan::Plain { text: prev }), InlineSpan::Plain { text: next }) =
        (spans.last_mut(), &span)
    {
        prev.push_str(next);
        return;
    }
    spans.push(span);
}

fn has_non_empty_spans(spans: &[InlineSpan]) -> bool {
    spans.iter().any(|s| !s.text().trim().is_empty())
}

fn trim_inline_spans(mut spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    while let Some(first) = spans.first_mut() {
        if let InlineSpan::Plain { text } = first {
            let trimmed = text.trim_start();
            if trimmed.is_empty() {
                spans.remove(0);
                continue;
            }
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
        break;
    }
    while let Some(last) = spans.last_mut() {
        if let InlineSpan::Plain { text } = last {
            let trimmed = text.trim_end();
            if trimmed.is_empty() {
                spans.pop();
                continue;
            }
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
        break;
    }
    spans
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
            let resolved_path = resolve_local_asset_path(&src, base_dir);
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

    fn apply_inline_html_tag(&mut self, raw: &str, buf: &mut String, spans: &mut Vec<InlineSpan>) {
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
                buf.push('\n');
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

fn parse_markdown_blocks(
    input: &str,
    base_dir: Option<&Path>,
    cancel: &CancelToken,
) -> Result<(Vec<MarkdownBlock>, bool)> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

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
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_header_spans: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut table_row_spans: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_row_spans: Vec<Vec<InlineSpan>> = Vec::new();

    let mut inline = InlineStyleState::default();
    let mut active_image: Option<(String, String)> = None;

    let mut buf = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();

    let flush_pending_list_item = |blocks: &mut Vec<MarkdownBlock>,
                                   hit_limit: &mut bool,
                                   list_stack: &mut [Option<u64>],
                                   list_item_checked: &mut Option<bool>,
                                   spans: &mut Vec<InlineSpan>,
                                   buf: &mut String| {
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
        buf.clear();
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
                    buf.clear();
                    spans.clear();
                    inline.reset();
                    heading_level = Some(heading_to_u8(level));
                }
                Tag::Paragraph => {
                    if list_item_depth == 0 && blockquote_depth == 0 {
                        buf.clear();
                        spans.clear();
                        inline.reset();
                        in_paragraph = true;
                    } else if has_non_empty_spans(&spans) {
                        buf.push('\n');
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
                                &mut buf,
                            );
                        } else {
                            buf.clear();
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
                            &mut buf,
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
                    buf.clear();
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
                            &mut buf,
                        );
                        inline.reset();
                    }
                    list_stack.push(start);
                }
                Tag::Item => {
                    buf.clear();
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
                            &mut buf,
                        );
                    }
                    in_table = true;
                    table_alignments = aligns.into_iter().map(map_table_alignment).collect();
                    table_headers.clear();
                    table_header_spans.clear();
                    table_rows.clear();
                    table_row_spans.clear();
                    current_row.clear();
                    current_row_spans.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                    current_row_spans.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                    current_row_spans.clear();
                }
                Tag::TableCell => {
                    buf.clear();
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
                        let text = buf.trim().to_string();
                        if !text.is_empty() {
                            push_block(
                                &mut blocks,
                                MarkdownBlock::Heading {
                                    level,
                                    text,
                                    spans: trim_inline_spans(std::mem::take(&mut spans)),
                                },
                                &mut hit_block_limit,
                            );
                        }
                    }
                    buf.clear();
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
                        buf.clear();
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
                        buf.clear();
                        spans.clear();
                        inline.reset();
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(mut language) = in_code_block.take() {
                        let code = buf.trim_end_matches('\n').to_string();
                        let explicit_mermaid = language.as_deref().is_some_and(|l| {
                            l.eq_ignore_ascii_case("mermaid") || l.eq_ignore_ascii_case("mmd")
                        });
                        let auto_mermaid = language.is_none() && looks_like_mermaid(&code);
                        let is_mermaid = explicit_mermaid || auto_mermaid;

                        if auto_mermaid {
                            language = Some("Mermaid (auto)".to_string());
                        }

                        let (rendered_svg, render_error) = if is_mermaid {
                            render_mermaid_safe(&code)
                        } else {
                            (None, None)
                        };

                        push_block(
                            &mut blocks,
                            MarkdownBlock::CodeBlock {
                                language,
                                code,
                                // Highlighted centrally once in disposable `glimpse-worker`.
                                highlighted_lines: None,
                                rendered_svg,
                                render_error,
                            },
                            &mut hit_block_limit,
                        );
                    }
                    buf.clear();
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
                        &mut buf,
                    );
                    list_item_depth = list_item_depth.saturating_sub(1);
                    inline.reset();
                }
                TagEnd::TableCell => {
                    current_row.push(buf.trim().to_string());
                    current_row_spans.push(trim_inline_spans(std::mem::take(&mut spans)));
                    buf.clear();
                    inline.reset();
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                    table_header_spans = std::mem::take(&mut current_row_spans);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut current_row));
                        table_row_spans.push(std::mem::take(&mut current_row_spans));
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
                            header_spans: std::mem::take(&mut table_header_spans),
                            row_spans: std::mem::take(&mut table_row_spans),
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
                            let label = if alt.is_empty() { src.clone() } else { alt };
                            buf.push_str(&label);
                            push_inline_span(&mut spans, inline.make_text_span(label));
                        } else {
                            let resolved_path = resolve_local_asset_path(&src, base_dir);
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
                buf.push_str(&t);
                if in_code_block.is_none() {
                    push_inline_span(&mut spans, inline.make_text_span(t.to_string()));
                }
            }
            Event::Code(c) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&c);
                    continue;
                }
                buf.push_str(&c);
                if in_code_block.is_none() {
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
                    buf.push_str(&raw);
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
                            buf.clear();
                        }
                        for img in imgs {
                            push_block(&mut blocks, img, &mut hit_block_limit);
                        }
                    } else {
                        inline.apply_inline_html_tag(&raw, &mut buf, &mut spans);
                    }
                }
            }
            Event::SoftBreak => {
                buf.push(' ');
                if in_code_block.is_none() {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: " ".into() });
                }
            }
            Event::HardBreak => {
                buf.push('\n');
                if in_code_block.is_none() {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
            }
            Event::Rule => push_block(&mut blocks, MarkdownBlock::Rule, &mut hit_block_limit),
            Event::TaskListMarker(checked) => {
                list_item_checked = Some(checked);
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

fn render_mermaid_safe(source: &str) -> (Option<String>, Option<String>) {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    match std::panic::catch_unwind(|| mermaid_svg::render(trimmed)) {
        Ok(Ok(svg)) if svg.contains("<svg") => (Some(svg), None),
        Ok(Ok(_)) => (None, Some("empty SVG output".to_string())),
        Ok(Err(err)) => (None, Some(err.to_string())),
        Err(_) => (None, Some("diagram parser error".to_string())),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_inline_spans_code_mermaid_lists_images_and_gfm_tables() {
        let md = r#"
# Glimpse Architecture

Fast **GPUI** previewer with `inline code` and [GitHub](https://github.com/RainVice/glimpse).

![Diagram](diagram.png)

<p align="center"><img src="https://example.com/banner.png" alt="Hero Banner" width="600"/></p>

- [x] Instant preview
- [ ] Plugin marketplace

```rust,no_run
fn main() {}
```

```powershell
Get-ChildItem -Path C:\Temp
```

```typescript
const count: number = 42;
```

```bash
export APP="glimpse"
echo "Running $APP"
```

```
flowchart LR
    X[Auto] --> Y[Mermaid]
```

```mermaid
flowchart LR
    A[User] --> B[Glimpse]
    B --> C[Plugins]
```

| Crate | Role |
| --- | --- |
| glimpse-core | IR & cache |
"#;
        let (blocks, truncated) = parse_markdown_blocks(md, None, &CancelToken::new()).unwrap();
        assert!(!truncated);
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Heading { level: 1, text, .. } if text == "Glimpse Architecture"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Paragraph { spans }
                if spans.iter().any(|s| matches!(s, InlineSpan::Bold { .. }))
                    && spans.iter().any(|s| matches!(s, InlineSpan::Link { .. }))
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. } if src == "diagram.png" && alt == "Diagram"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. }
                if src == "https://example.com/banner.png" && alt == "Hero Banner"
        )));

        // All 6 code blocks parsed cleanly (syntax highlighting deferred to shared glimpse-worker).
        let code_block_count = blocks
            .iter()
            .filter(|b| matches!(b, MarkdownBlock::CodeBlock { .. }))
            .count();
        assert_eq!(code_block_count, 6);

        // Both explicit ```mermaid and unlabeled Mermaid blocks must produce rendered SVGs!
        let rendered_mermaid_count = blocks
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    MarkdownBlock::CodeBlock {
                        rendered_svg: Some(svg),
                        render_error: None,
                        ..
                    } if svg.contains("<svg")
                )
            })
            .count();
        assert_eq!(rendered_mermaid_count, 2);

        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Table { headers, rows, .. }
                if headers == &["Crate", "Role"] && rows.len() == 1
        )));
    }

    #[test]
    fn parses_rich_inline_syntax_and_html_inside_tables_and_headings() {
        let md = r#"
## Module `Payment/WeChatSdk` **Audit**

| 编号 | 模块 `Path` | 证据与状态 |
| :---: | :--- | ---: |
| **1** | `Payment/WeChatSdk` | 详见 [文档](https://example.com) 与 ~~旧接口~~<br><code>PayApi.java</code> |
"#;
        let (blocks, truncated) = parse_markdown_blocks(md, None, &CancelToken::new()).unwrap();
        assert!(!truncated);

        // Heading preserves clean plain text (no literal backticks) AND rich inline spans.
        let heading = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::Heading { level, text, spans } => Some((*level, text, spans)),
                _ => None,
            })
            .expect("expected heading");
        assert_eq!(heading.0, 2);
        assert_eq!(heading.1, "Module Payment/WeChatSdk Audit");
        assert!(
            heading
                .2
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Payment/WeChatSdk"))
        );
        assert!(
            heading
                .2
                .iter()
                .any(|s| matches!(s, InlineSpan::Bold { text } if text == "Audit"))
        );

        // Table preserves alignments, clean plain text, and full inline Markdown + HTML spans.
        let table = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::Table {
                    headers,
                    rows,
                    alignments,
                    header_spans,
                    row_spans,
                } => Some((headers, rows, alignments, header_spans, row_spans)),
                _ => None,
            })
            .expect("expected table");
        assert_eq!(
            table.2,
            &vec![
                TableAlignment::Center,
                TableAlignment::Left,
                TableAlignment::Right
            ]
        );
        assert_eq!(table.0[1], "模块 Path");
        assert!(
            table.3[1]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Path"))
        );
        assert_eq!(table.1[0][1], "Payment/WeChatSdk");
        assert!(
            table.4[0][0]
                .iter()
                .any(|s| matches!(s, InlineSpan::Bold { text } if text == "1"))
        );
        assert!(
            table.4[0][1]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "Payment/WeChatSdk"))
        );
        assert!(table.4[0][2].iter().any(|s| matches!(
            s,
            InlineSpan::Link { text, url } if text == "文档" && url == "https://example.com"
        )));
        assert!(
            table.4[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Strike { text } if text == "旧接口"))
        );
        assert!(
            table.4[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Plain { text } if text.contains('\n')))
        );
        assert!(
            table.4[0][2]
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "PayApi.java"))
        );
    }

    #[test]
    fn preserves_nested_list_parent_text_depth_and_multi_paragraph_blockquotes() {
        let md = r#"
1. Parent **one**
   - Child `alpha`
   - Child beta
2. Parent two

> First paragraph
>
> Second paragraph
"#;
        let (blocks, _) = parse_markdown_blocks(md, None, &CancelToken::new()).unwrap();
        let items: Vec<(bool, Option<u64>, u8, String)> = blocks
            .iter()
            .filter_map(|b| match b {
                MarkdownBlock::ListItem {
                    ordered,
                    index,
                    depth,
                    spans,
                    ..
                } => Some((
                    *ordered,
                    *index,
                    *depth,
                    spans.iter().map(InlineSpan::text).collect::<String>(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            vec![
                (true, Some(1), 0, "Parent one".to_string()),
                (false, None, 1, "Child alpha".to_string()),
                (false, None, 1, "Child beta".to_string()),
                (true, Some(2), 0, "Parent two".to_string()),
            ]
        );

        let quote = blocks
            .iter()
            .find_map(|b| match b {
                MarkdownBlock::BlockQuote { spans } => {
                    Some(spans.iter().map(InlineSpan::text).collect::<String>())
                }
                _ => None,
            })
            .expect("expected blockquote");
        assert_eq!(quote, "First paragraph\nSecond paragraph");
    }
}
