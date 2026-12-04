use anyhow::{Result, bail};
use glimpse_core::{CancelToken, StyledSpan};

use crate::{SpecialSyntax, push_span};

#[derive(Debug, Clone, Copy)]
pub(crate) struct SpecialPalette {
    pub text: u32,
    pub comment: u32,
    pub section: u32,
    pub key: u32,
    pub keyword: u32,
    pub string: u32,
    pub number: u32,
    pub var: u32,
    pub punct: u32,
    pub warn: u32,
}

// GitHub-Light-harmonized semantic palette for specialized fallbacks (PowerShell, Inno Setup, Log, Mermaid).
pub(crate) const LIGHT_PALETTE: SpecialPalette = SpecialPalette {
    text: 0x24292F,
    comment: 0x6A737D,
    section: 0x6F42C1,
    key: 0x005CC5,
    keyword: 0xCF222E,
    string: 0x116329,
    number: 0x953800,
    var: 0x8250DF,
    punct: 0x57606A,
    warn: 0x9A6700,
};

// OneHalfDark-harmonized semantic palette for dark mode specialized fallbacks.
pub(crate) const DARK_PALETTE: SpecialPalette = SpecialPalette {
    text: 0xDCDFE4,
    comment: 0x7F848E,
    section: 0xC678DD,
    key: 0x61AFEF,
    keyword: 0xE06C75,
    string: 0x98C379,
    number: 0xD19A66,
    var: 0x56B6C2,
    punct: 0xABB2BF,
    warn: 0xE5C07B,
};

pub(crate) fn highlight_special(
    content: &str,
    kind: SpecialSyntax,
    max_lines: usize,
    dark_mode: bool,
    cancel: &CancelToken,
) -> Result<Vec<Vec<StyledSpan>>> {
    let pal = if dark_mode {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    };
    let mut out = Vec::new();
    for line in content.lines().take(max_lines) {
        if cancel.is_cancelled() {
            bail!("special syntax highlight cancelled");
        }
        if line.len() > crate::MAX_HIGHLIGHT_LINE_BYTES {
            out.push(Vec::new());
            continue;
        }
        let spans = match kind {
            SpecialSyntax::PowerShell => highlight_powershell_line(line, pal),
            SpecialSyntax::InnoSetup => highlight_inno_setup_line(line, pal),
            SpecialSyntax::Log => highlight_log_line(line, pal),
            SpecialSyntax::Mermaid => highlight_mermaid_line(line, pal),
        };
        out.push(spans);
    }
    Ok(out)
}

fn find_unquoted(s: &str, needle: char) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            c if c == needle => return Some(idx),
            _ => {}
        }
    }
    None
}

fn split_comment<'a>(line: &'a str, markers: &[&str]) -> (&'a str, &'a str) {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if ch == '"' {
            in_double = true;
            continue;
        }
        if ch == '\'' {
            in_single = true;
            continue;
        }
        let rest = &line[idx..];
        for &m in markers {
            if rest.starts_with(m) {
                return (&line[..idx], rest);
            }
        }
    }
    (line, "")
}

fn looks_like_number_or_date(tok: &str) -> bool {
    let s = tok.trim_start_matches(['+', '-']);
    if s.is_empty() || !s.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    s.bytes().all(|b| {
        b.is_ascii_hexdigit()
            || matches!(
                b,
                b'.' | b'_' | b'-' | b':' | b'T' | b'Z' | b'x' | b'o' | b'b' | b'e' | b'E' | b'%'
            )
    })
}

fn highlight_string_with_braces(quoted: &str, spans: &mut Vec<StyledSpan>, pal: &SpecialPalette) {
    let mut pos = 0;
    while pos < quoted.len() {
        if let Some(rel_open) = quoted[pos..].find('{') {
            let open = pos + rel_open;
            if open > pos {
                push_span(spans, &quoted[pos..open], pal.string);
            }
            if let Some(rel_close) = quoted[open..].find('}') {
                let close = open + rel_close + 1;
                push_span(spans, &quoted[open..close], pal.var);
                pos = close;
            } else {
                push_span(spans, &quoted[open..], pal.string);
                break;
            }
        } else {
            push_span(spans, &quoted[pos..], pal.string);
            break;
        }
    }
}

fn highlight_value_tokens(
    s: &str,
    spans: &mut Vec<StyledSpan>,
    highlight_braces_as_var: bool,
    pal: &SpecialPalette,
) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = s[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(spans, &s[start..i], pal.text);
            continue;
        }
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = s[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' && quote == '"' {
                    esc = true;
                } else if c == quote {
                    break;
                }
            }
            let quoted = &s[start..i];
            if highlight_braces_as_var && quoted.contains('{') {
                highlight_string_with_braces(quoted, spans, pal);
            } else {
                push_span(spans, quoted, pal.string);
            }
            continue;
        }
        if highlight_braces_as_var && ch == '{' {
            let start = i;
            if let Some(rel_end) = s[i..].find('}') {
                i += rel_end + 1;
                push_span(spans, &s[start..i], pal.var);
                continue;
            }
        }
        if matches!(
            ch,
            '[' | ']' | '{' | '}' | ',' | ':' | '=' | ';' | '(' | ')'
        ) {
            push_span(spans, &s[i..i + 1], pal.punct);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = s[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '[' | ']' | '{' | '}' | ',' | ';' | '(' | ')' | '='
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &s[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(lower.as_str(), "true" | "false" | "yes" | "no" | "null") {
            pal.keyword
        } else if looks_like_number_or_date(tok) {
            pal.number
        } else {
            pal.text
        };
        push_span(spans, tok, color);
    }
}

fn highlight_inno_setup_line(line: &str, pal: &SpecialPalette) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let trimmed_start = line.trim_start();
    let lead_len = line.len() - trimmed_start.len();

    if let Some(after_hash) = trimmed_start.strip_prefix('#') {
        let directive_end = after_hash
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after_hash.len());
        let directive = &after_hash[..directive_end];
        if matches!(
            directive.to_ascii_lowercase().as_str(),
            "define" | "include" | "if" | "ifdef" | "ifndef" | "else" | "elif" | "endif" | "pragma"
        ) {
            push_span(&mut spans, &line[..lead_len], pal.text);
            push_span(&mut spans, &trimmed_start[..1 + directive_end], pal.keyword);
            highlight_value_tokens(&trimmed_start[1 + directive_end..], &mut spans, true, pal);
            return spans;
        }
    }

    if trimmed_start.starts_with(';') || trimmed_start.starts_with("//") {
        push_span(&mut spans, line, pal.comment);
        return spans;
    }

    let trimmed = trimmed_start.trim_end();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        push_span(&mut spans, &line[..lead_len], pal.text);
        push_span(&mut spans, &line[lead_len..], pal.section);
        return spans;
    }

    if let Some(colon) = find_unquoted(trimmed_start, ':')
        && find_unquoted(trimmed_start, '=').is_none_or(|eq| colon < eq)
        && trimmed_start[..colon]
            .trim()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !trimmed_start[..colon].trim().is_empty()
    {
        push_span(&mut spans, &line[..lead_len], pal.text);
        for (idx, seg) in trimmed_start.split(';').enumerate() {
            if idx > 0 {
                push_span(&mut spans, ";", pal.punct);
            }
            if let Some(c) = find_unquoted(seg, ':') {
                push_span(&mut spans, &seg[..c], pal.key);
                push_span(&mut spans, ":", pal.punct);
                highlight_value_tokens(&seg[c + 1..], &mut spans, true, pal);
            } else {
                highlight_value_tokens(seg, &mut spans, true, pal);
            }
        }
        return spans;
    }

    if let Some(eq) = find_unquoted(line, '=') {
        push_span(&mut spans, &line[..eq], pal.key);
        push_span(&mut spans, "=", pal.punct);
        highlight_value_tokens(&line[eq + 1..], &mut spans, true, pal);
        return spans;
    }

    highlight_value_tokens(line, &mut spans, true, pal);
    spans
}

fn highlight_powershell_line(line: &str, pal: &SpecialPalette) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["#"]);
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = code[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], pal.text);
            continue;
        }
        if ch == '"' || ch == '\'' {
            let q = ch;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '`' && q == '"' {
                    esc = true;
                } else if c == q {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], pal.string);
            continue;
        }
        if ch == '$' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_ascii_alphanumeric() || matches!(c, '_' | ':') {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], pal.var);
            continue;
        }
        if matches!(
            ch,
            '{' | '}' | '(' | ')' | '[' | ']' | '|' | ',' | ';' | '='
        ) {
            push_span(&mut spans, &code[i..i + 1], pal.punct);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = code[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '$' | '{' | '}' | '(' | ')' | '[' | ']' | '|' | ',' | ';' | '='
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &code[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(
            lower.as_str(),
            "function"
                | "param"
                | "if"
                | "else"
                | "elseif"
                | "foreach"
                | "for"
                | "while"
                | "switch"
                | "try"
                | "catch"
                | "finally"
                | "return"
                | "throw"
                | "class"
                | "using"
                | "begin"
                | "process"
                | "end"
        ) {
            pal.keyword
        } else if tok.starts_with('-') && tok.len() > 1 {
            pal.key
        } else if tok.contains('-')
            && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && tok.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        {
            pal.section
        } else if looks_like_number_or_date(tok) {
            pal.number
        } else {
            pal.text
        };
        push_span(&mut spans, tok, color);
    }

    push_span(&mut spans, comment, pal.comment);
    spans
}

fn highlight_log_line(line: &str, pal: &SpecialPalette) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let mut i = 0;
    let bytes = line.as_bytes();
    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &line[start..i], pal.text);
            continue;
        }
        if ch == '['
            && let Some(rel_end) = line[i..].find(']')
        {
            let tag = &line[i..i + rel_end + 1];
            let upper = tag.to_ascii_uppercase();
            let color = if upper.contains("ERROR") || upper.contains("FATAL") {
                pal.keyword
            } else if upper.contains("WARN") {
                pal.warn
            } else if upper.contains("INFO") {
                pal.key
            } else if upper.contains("DEBUG") || upper.contains("TRACE") {
                pal.comment
            } else {
                pal.section
            };
            push_span(&mut spans, tag, color);
            i += rel_end + 1;
            continue;
        }
        if ch == '"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    break;
                }
            }
            push_span(&mut spans, &line[start..i], pal.string);
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c.is_whitespace() || c == '[' || c == '"' {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &line[start..i];
        let upper = tok.trim_end_matches(':').to_ascii_uppercase();
        let color = match upper.as_str() {
            "ERROR" | "FATAL" | "PANIC" | "FAIL" | "FAILED" => pal.keyword,
            "WARN" | "WARNING" => pal.warn,
            "INFO" | "OK" => pal.key,
            "DEBUG" | "TRACE" => pal.comment,
            _ if looks_like_number_or_date(tok) => pal.number,
            _ => pal.text,
        };
        push_span(&mut spans, tok, color);
    }
    spans
}

fn highlight_mermaid_line(line: &str, pal: &SpecialPalette) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["%%"]);
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = code[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], pal.text);
            continue;
        }
        if ch == '"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], pal.string);
            continue;
        }
        // Arrows & connectors (`-->`, `-.->`, `==>`, `-->>`, `->>`, `---`, `<-->`)
        let rest = &code[i..];
        let arrow = [
            "-.->", "<-->", "-->>", "==>", "-->", "->>", "---", "-.-", "==", ":::",
        ]
        .iter()
        .copied()
        .find(|a| rest.starts_with(a));
        if let Some(a) = arrow {
            push_span(&mut spans, a, pal.var);
            i += a.len();
            continue;
        }
        if matches!(ch, '[' | ']' | '(' | ')' | '{' | '}' | '|' | ':' | ';') {
            push_span(&mut spans, &code[i..i + 1], pal.punct);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = code[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '['
                        | ']'
                        | '('
                        | ')'
                        | '{'
                        | '}'
                        | '|'
                        | ':'
                        | ';'
                        | '-'
                        | '='
                        | '<'
                        | '>'
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        if start == i {
            push_span(&mut spans, &code[i..i + ch.len_utf8()], pal.punct);
            i += ch.len_utf8();
            continue;
        }
        let tok = &code[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(
            lower.as_str(),
            "flowchart"
                | "graph"
                | "sequencediagram"
                | "classdiagram"
                | "statediagram"
                | "statediagram-v2"
                | "erdiagram"
                | "gantt"
                | "pie"
                | "mindmap"
                | "gitgraph"
                | "timeline"
                | "journey"
                | "subgraph"
                | "end"
                | "participant"
                | "actor"
                | "loop"
                | "alt"
                | "else"
                | "opt"
                | "note"
                | "over"
                | "activate"
                | "deactivate"
                | "class"
                | "classdef"
                | "style"
                | "linkstyle"
                | "click"
                | "direction"
                | "section"
                | "title"
                | "state"
        ) {
            pal.keyword
        } else if matches!(tok, "TD" | "TB" | "BT" | "RL" | "LR") {
            pal.section
        } else if looks_like_number_or_date(tok) {
            pal.number
        } else {
            pal.key
        };
        push_span(&mut spans, tok, color);
    }

    push_span(&mut spans, comment, pal.comment);
    spans
}
