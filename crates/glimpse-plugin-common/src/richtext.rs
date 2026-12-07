//! Shared rich-text inline span helpers used across document plugins (Markdown, HTML, etc.).

use glimpse_plugin_sdk::{InlineSpan, StyledSpan};

/// Converts syntax-highlighted line spans into a flat [`InlineSpan`] stream separated by newlines.
pub fn styled_lines_to_inline_spans(lines: &[Vec<StyledSpan>]) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push(InlineSpan::Plain {
                text: "\n".to_string(),
            });
        }
        for sp in line {
            out.push(InlineSpan::Colored {
                text: sp.text.clone(),
                rgb: sp.rgb,
            });
        }
    }
    out
}

/// Appends an [`InlineSpan`] while skipping empty spans and coalescing adjacent [`InlineSpan::Plain`] items.
pub fn push_inline_span(spans: &mut Vec<InlineSpan>, span: InlineSpan) {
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

/// Returns `true` when at least one span contains non-whitespace characters.
pub fn has_non_empty_spans(spans: &[InlineSpan]) -> bool {
    spans.iter().any(|s| !s.text().trim().is_empty())
}

/// Trims leading and trailing whitespace from boundary [`InlineSpan::Plain`] items.
pub fn trim_inline_spans(mut spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_and_trims_inline_spans() {
        let mut spans = Vec::new();
        push_inline_span(
            &mut spans,
            InlineSpan::Plain {
                text: "  hi ".into(),
            },
        );
        push_inline_span(
            &mut spans,
            InlineSpan::Plain {
                text: "there".into(),
            },
        );
        push_inline_span(
            &mut spans,
            InlineSpan::Plain {
                text: String::new(),
            },
        );
        push_inline_span(&mut spans, InlineSpan::Bold { text: "!".into() });
        push_inline_span(&mut spans, InlineSpan::Plain { text: "   ".into() });

        let trimmed = trim_inline_spans(spans);
        assert_eq!(trimmed.len(), 2);
        assert_eq!(trimmed[0].text(), "hi there");
        assert_eq!(trimmed[1].text(), "!");
        assert!(has_non_empty_spans(&trimmed));
    }
}
