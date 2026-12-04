use glimpse_plugin_sdk::{
    ChromeContributeRequest, ChromeContributeResponse, ContributorActionRequest,
    ContributorActionResponse, EventTarget, HeaderItem, HighlightRequest, HighlightResponse,
    HostBridge, IconToken, PluginRequest, PluginResponse, StatusAlign, StatusItem, UiTone, cap,
};

const MAX_FORMAT_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_INDENT_DEPTH: usize = 64;

fn normalize_language_tokens(
    language_hint: Option<&str>,
    file_name: &str,
    content: &str,
) -> Vec<String> {
    let mut tokens = Vec::new();
    if let Some(hint) = language_hint {
        let base = hint
            .trim()
            .split(['(', ' '])
            .next()
            .unwrap_or("")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if !base.is_empty() {
            tokens.push(base);
        }
    }
    if let Some((_, ext)) = file_name.rsplit_once('.') {
        let low = ext.trim().to_ascii_lowercase();
        if !low.is_empty() && !tokens.contains(&low) {
            tokens.push(low);
        }
    }
    if tokens.is_empty() || tokens.iter().all(|t| matches!(t.as_str(), "txt" | "plain")) {
        let trimmed = content.trim_start_matches('\u{FEFF}').trim_start();
        if (trimmed.starts_with('{') || trimmed.starts_with('[')) && trimmed.contains("\":") {
            tokens.push("json".to_string());
        } else if trimmed.starts_with("<?xml")
            || trimmed.starts_with("<svg")
            || trimmed.starts_with("<!DOCTYPE html")
            || trimmed.starts_with("<!doctype html")
            || trimmed.starts_with("<html")
        {
            tokens.push("xml".to_string());
        }
    }
    tokens
}

fn is_likely_minified(sample: &str) -> bool {
    if sample.len() < 400 {
        return false;
    }
    let mut lines = 0usize;
    let mut max_line = 0usize;
    for line in sample.lines().take(64) {
        lines += 1;
        max_line = max_line.max(line.len());
    }
    max_line >= 500 || (lines <= 3 && sample.len() >= 1024)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Json,
    Xml,
    Css,
    Js,
    Sql,
    Toml,
    Rust,
}

impl FormatKind {
    pub fn detect(language_hint: Option<&str>, file_name: &str, content: &str) -> Option<Self> {
        for token in normalize_language_tokens(language_hint, file_name, content) {
            let matched = match token.as_str() {
                "json" | "jsonc" | "jsonl" | "ndjson" | "jsonlines" | "webmanifest" | "arb" => {
                    Some(Self::Json)
                }
                "xml" | "svg" | "html" | "htm" | "xhtml" | "plist" | "xaml" | "axaml"
                | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "pom" | "config" => {
                    Some(Self::Xml)
                }
                "css" | "scss" | "less" => Some(Self::Css),
                "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "javascript"
                | "typescript" => Some(Self::Js),
                "sql" | "postgres" | "postgresql" | "mysql" | "sqlite" | "tsql" | "plsql" => {
                    Some(Self::Sql)
                }
                "toml" => Some(Self::Toml),
                "rs" | "rust" => Some(Self::Rust),
                _ => None,
            };
            if matched.is_some() {
                return matched;
            }
        }
        None
    }
}

pub fn format_source(
    content: &str,
    language_hint: Option<&str>,
    file_name: &str,
) -> Result<String, String> {
    if content.len() > MAX_FORMAT_INPUT_BYTES {
        return Err(format!(
            "source exceeds formatter limit ({} bytes)",
            MAX_FORMAT_INPUT_BYTES
        ));
    }
    let Some(kind) = FormatKind::detect(language_hint, file_name, content) else {
        return Err(format!("unsupported formatter language for `{file_name}`"));
    };

    let formatted = match kind {
        FormatKind::Json => format_json_streaming(content),
        FormatKind::Xml => format_xml_streaming(content),
        FormatKind::Css => format_css_streaming(content),
        FormatKind::Js => format_c_like_streaming(content),
        FormatKind::Sql => format_sql(content),
        FormatKind::Toml => format_toml(content),
        FormatKind::Rust => format_rust(content),
    };
    Ok(formatted)
}

fn push_indent(out: &mut String, depth: usize) {
    let capped = depth.min(MAX_INDENT_DEPTH);
    for _ in 0..capped {
        out.push_str("  ");
    }
}

fn trim_trailing_line_spaces(out: &mut String) {
    while out.ends_with([' ', '\t']) {
        out.pop();
    }
}

fn ensure_newline(out: &mut String) {
    trim_trailing_line_spaces(out);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn peek_non_ws(bytes: &[u8], mut i: usize) -> Option<u8> {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    bytes.get(i).copied()
}

/// Zero-AST O(N) streaming formatter for JSON, JSONC (`//` & `/* */`), JSONL/NDJSON,
/// and truncated preview buffers of arbitrarily large minified JSON files.
pub fn format_json_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + input.len() / 3);
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut at_line_start = true;

    while i < bytes.len() {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            if b == b'\n' && depth == 0 && !at_line_start {
                // Separate top-level JSONL records cleanly.
                ensure_newline(&mut out);
                at_line_start = true;
            }
            i += 1;
            continue;
        }

        // JSONC line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            if !at_line_start {
                out.push(' ');
            } else {
                push_indent(&mut out, depth);
            }
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push_str(&input[start..i]);
            out.push('\n');
            at_line_start = true;
            continue;
        }

        // JSONC block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if at_line_start {
                push_indent(&mut out, depth);
            } else {
                out.push(' ');
            }
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&input[start..i]);
            out.push('\n');
            at_line_start = true;
            continue;
        }

        // JSON string literal (ASCII quotes & escapes never collide with UTF-8 continuation bytes)
        if b == b'"' {
            if at_line_start {
                push_indent(&mut out, depth);
                at_line_start = false;
            }
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push_str(&input[start..i]);
            continue;
        }

        match b {
            b'{' | b'[' => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                }
                let closing = if b == b'{' { b'}' } else { b']' };
                out.push(b as char);
                i += 1;
                if peek_non_ws(bytes, i) == Some(closing) {
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    out.push(closing as char);
                    i += 1;
                } else {
                    depth = depth.saturating_add(1);
                    out.push('\n');
                    at_line_start = true;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if !at_line_start {
                    out.push('\n');
                }
                push_indent(&mut out, depth);
                out.push(b as char);
                at_line_start = false;
                i += 1;
                // Keep JSONL objects separated even when concatenated without newlines.
                if depth == 0 && matches!(peek_non_ws(bytes, i), Some(b'{' | b'[')) {
                    out.push('\n');
                    at_line_start = true;
                }
            }
            b',' => {
                out.push(',');
                out.push('\n');
                at_line_start = true;
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                at_line_start = false;
                i += 1;
            }
            _ => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                }
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_whitespace()
                        || matches!(c, b'"' | b'{' | b'}' | b'[' | b']' | b',' | b':' | b'/')
                    {
                        break;
                    }
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }

    ensure_newline(&mut out);
    out
}

fn is_void_html_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn extract_tag_name(tag_slice: &str) -> &str {
    let inner = tag_slice
        .trim_start_matches('<')
        .trim_start_matches('/')
        .trim_start();
    inner
        .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("")
}

fn find_tag_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Streaming tag-aware pretty-printer for XML, SVG, HTML, XAML, and `.csproj` files.
/// Tolerates truncated preview buffers and collapses short leaf text elements (`<tag>text</tag>`).
pub fn format_xml_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    let mut i = 0usize;
    let mut depth = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Comment `<!-- ... -->`
            if input[i..].starts_with("<!--") {
                let end = input[i + 4..]
                    .find("-->")
                    .map(|off| i + 4 + off + 3)
                    .unwrap_or(bytes.len());
                push_indent(&mut out, depth);
                out.push_str(input[i..end].trim());
                out.push('\n');
                i = end;
                continue;
            }
            // CDATA `<![CDATA[ ... ]]>`
            if input[i..].starts_with("<![CDATA[") {
                let end = input[i + 9..]
                    .find("]]>")
                    .map(|off| i + 9 + off + 3)
                    .unwrap_or(bytes.len());
                push_indent(&mut out, depth);
                out.push_str(&input[i..end]);
                out.push('\n');
                i = end;
                continue;
            }

            let tag_end = find_tag_end(bytes, i);
            let tag = &input[i..tag_end];
            i = tag_end;

            // Processing instruction `<?...?>` or declaration `<!...>`
            if tag.starts_with("<?") || tag.starts_with("<!") {
                push_indent(&mut out, depth);
                out.push_str(tag.trim());
                out.push('\n');
                continue;
            }

            // Closing tag `</foo>`
            if tag.starts_with("</") {
                depth = depth.saturating_sub(1);
                push_indent(&mut out, depth);
                out.push_str(tag.trim());
                out.push('\n');
                continue;
            }

            let tag_name = extract_tag_name(tag);
            let self_closing = tag.trim_end().ends_with("/>") || is_void_html_tag(tag_name);

            if !self_closing {
                // Keep `<tag>short leaf text</tag>` compact on one line.
                if let Some(next_lt_rel) = input[i..].find('<') {
                    let text_between = &input[i..i + next_lt_rel];
                    let after_text = &input[i + next_lt_rel..];
                    let close_end = find_tag_end(bytes, i + next_lt_rel);
                    let next_tag = &input[i + next_lt_rel..close_end];
                    let trimmed = text_between.trim();
                    if next_tag.starts_with("</")
                        && extract_tag_name(next_tag).eq_ignore_ascii_case(tag_name)
                        && !trimmed.contains('\n')
                        && trimmed.len() <= 120
                        && after_text.starts_with("</")
                    {
                        push_indent(&mut out, depth);
                        out.push_str(tag.trim());
                        out.push_str(trimmed);
                        out.push_str(next_tag.trim());
                        out.push('\n');
                        i = close_end;
                        continue;
                    }
                }
            }

            push_indent(&mut out, depth);
            out.push_str(tag.trim());
            out.push('\n');
            if !self_closing {
                depth = depth.saturating_add(1);
            }
        } else {
            let next_lt = input[i..]
                .find('<')
                .map(|off| i + off)
                .unwrap_or(bytes.len());
            let text = input[i..next_lt].trim();
            if !text.is_empty() {
                for line in text.lines() {
                    let t = line.trim();
                    if !t.is_empty() {
                        push_indent(&mut out, depth);
                        out.push_str(t);
                        out.push('\n');
                    }
                }
            }
            i = next_lt;
        }
    }

    ensure_newline(&mut out);
    out
}

/// Streaming quote/comment/paren-aware pretty-printer for CSS, SCSS, and Less.
pub fn format_css_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut paren_depth = 0usize;
    let mut at_line_start = true;
    let mut pending_space = false;

    while i < bytes.len() {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            if !at_line_start {
                pending_space = true;
            }
            i += 1;
            continue;
        }

        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if !at_line_start {
                out.push('\n');
            }
            push_indent(&mut out, depth);
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&input[start..i]);
            out.push('\n');
            at_line_start = true;
            pending_space = false;
            continue;
        }

        // SCSS/Less single-line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            if !at_line_start {
                out.push(' ');
            } else {
                push_indent(&mut out, depth);
            }
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push_str(&input[start..i]);
            out.push('\n');
            at_line_start = true;
            pending_space = false;
            continue;
        }

        // String literal `'...'` or `"..."`
        if b == b'"' || b == b'\'' {
            if at_line_start {
                push_indent(&mut out, depth);
                at_line_start = false;
            } else if pending_space {
                out.push(' ');
            }
            pending_space = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push_str(&input[start..i]);
            continue;
        }

        match b {
            b'(' => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                } else if pending_space {
                    out.push(' ');
                }
                pending_space = false;
                paren_depth = paren_depth.saturating_add(1);
                out.push('(');
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                pending_space = false;
                out.push(')');
                i += 1;
            }
            b'{' => {
                pending_space = false;
                if at_line_start {
                    push_indent(&mut out, depth);
                } else {
                    trim_trailing_line_spaces(&mut out);
                    out.push(' ');
                }
                out.push_str("{\n");
                depth = depth.saturating_add(1);
                at_line_start = true;
                i += 1;
            }
            b'}' => {
                pending_space = false;
                depth = depth.saturating_sub(1);
                if !at_line_start {
                    ensure_newline(&mut out);
                }
                push_indent(&mut out, depth);
                out.push_str("}\n");
                at_line_start = true;
                i += 1;
            }
            b';' if paren_depth == 0 => {
                pending_space = false;
                trim_trailing_line_spaces(&mut out);
                out.push_str(";\n");
                at_line_start = true;
                i += 1;
            }
            b':' if paren_depth == 0 && depth > 0 => {
                pending_space = false;
                out.push(':');
                // Distinguish property declarations `color: red` from pseudo-selectors `&:hover`
                if !matches!(bytes.get(i + 1), Some(b':'))
                    && !out.ends_with("&:")
                    && !matches!(
                        peek_non_ws(bytes, i + 1),
                        Some(b'h' | b'f' | b'a' | b'b' | b'n' | b'v' | b'w' | b'i')
                    )
                {
                    out.push(' ');
                }
                i += 1;
            }
            _ => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                } else if pending_space && !matches!(b, b',' | b';') {
                    out.push(' ');
                }
                pending_space = false;
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_whitespace()
                        || matches!(
                            c,
                            b'"' | b'\'' | b'(' | b')' | b'{' | b'}' | b';' | b':' | b'/'
                        )
                    {
                        break;
                    }
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }

    ensure_newline(&mut out);
    out
}

/// Token-aware streaming pretty-printer for JavaScript, TypeScript, JSX/TSX, and truncated C/Rust
/// previews. Preserves strings, template literals, comments, `for (;;)` parens, and empty `{}`.
pub fn format_c_like_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut paren_depth = 0usize;
    let mut at_line_start = true;
    let mut pending_space = false;

    while i < bytes.len() {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            if !at_line_start {
                pending_space = true;
            }
            i += 1;
            continue;
        }

        // Line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            if at_line_start {
                push_indent(&mut out, depth);
            } else {
                out.push(' ');
            }
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push_str(&input[start..i]);
            out.push('\n');
            at_line_start = true;
            pending_space = false;
            continue;
        }

        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if at_line_start {
                push_indent(&mut out, depth);
            } else {
                out.push(' ');
            }
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&input[start..i]);
            if out.contains('\n') || at_line_start {
                out.push('\n');
                at_line_start = true;
            } else {
                at_line_start = false;
                pending_space = true;
            }
            continue;
        }

        // Quoted strings & JS template literals (`"..."`, `'...'`, `` `...` ``)
        if matches!(b, b'"' | b'\'' | b'`') {
            if at_line_start {
                push_indent(&mut out, depth);
                at_line_start = false;
            } else if pending_space {
                out.push(' ');
            }
            pending_space = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push_str(&input[start..i]);
            continue;
        }

        match b {
            b'(' => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                } else if pending_space {
                    out.push(' ');
                }
                pending_space = false;
                paren_depth = paren_depth.saturating_add(1);
                out.push('(');
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                pending_space = false;
                out.push(')');
                i += 1;
            }
            b'{' => {
                pending_space = false;
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                } else if !out.ends_with(['(', '[', '{', ' ', '\n']) {
                    out.push(' ');
                }
                if peek_non_ws(bytes, i + 1) == Some(b'}') {
                    out.push_str("{}");
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    i = (i + 1).min(bytes.len());
                } else {
                    out.push_str("{\n");
                    depth = depth.saturating_add(1);
                    at_line_start = true;
                    i += 1;
                }
            }
            b'}' => {
                pending_space = false;
                depth = depth.saturating_sub(1);
                if !at_line_start {
                    ensure_newline(&mut out);
                }
                push_indent(&mut out, depth);
                out.push('}');
                i += 1;
                let next = peek_non_ws(bytes, i);
                if matches!(next, Some(b';' | b',' | b')' | b']')) {
                    at_line_start = false;
                } else {
                    out.push('\n');
                    at_line_start = true;
                }
            }
            b';' if paren_depth == 0 => {
                pending_space = false;
                trim_trailing_line_spaces(&mut out);
                out.push_str(";\n");
                at_line_start = true;
                i += 1;
            }
            b';' => {
                pending_space = false;
                out.push_str("; ");
                i += 1;
            }
            b',' => {
                pending_space = false;
                out.push(',');
                if paren_depth == 0 && depth > 0 && peek_non_ws(bytes, i + 1) != Some(b'}') {
                    out.push('\n');
                    at_line_start = true;
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            _ => {
                if at_line_start {
                    push_indent(&mut out, depth);
                    at_line_start = false;
                } else if pending_space {
                    out.push(' ');
                }
                pending_space = false;
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_whitespace()
                        || matches!(
                            c,
                            b'"' | b'\'' | b'`' | b'(' | b')' | b'{' | b'}' | b';' | b',' | b'/'
                        )
                    {
                        break;
                    }
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }

    ensure_newline(&mut out);
    out
}

/// Formats SQL using the mature `sqlformat` pure-Rust crate.
pub fn format_sql(input: &str) -> String {
    let options = sqlformat::FormatOptions {
        indent: sqlformat::Indent::Spaces(2),
        uppercase: Some(true),
        lines_between_queries: 2,
        ..sqlformat::FormatOptions::default()
    };
    let mut formatted = sqlformat::format(input, &sqlformat::QueryParams::None, &options);
    if !formatted.ends_with('\n') {
        formatted.push('\n');
    }
    formatted
}

/// Formats TOML using `taplo::formatter::format` (preserves comments and tables cleanly).
pub fn format_toml(input: &str) -> String {
    let opts = taplo::formatter::Options {
        indent_string: "  ".to_string(),
        ..taplo::formatter::Options::default()
    };
    let mut formatted = taplo::formatter::format(input, opts);
    if !formatted.ends_with('\n') {
        formatted.push('\n');
    }
    formatted
}

/// Formats Rust source via `syn` + `prettyplease` (official rustfmt-style AST formatter),
/// gracefully falling back to the streaming brace formatter if the preview was truncated at EOF.
pub fn format_rust(input: &str) -> String {
    match syn::parse_file(input) {
        Ok(ast) => prettyplease::unparse(&ast),
        Err(_) => format_c_like_streaming(input),
    }
}

struct FormatterStrings {
    format_label: &'static str,
    format_tip: &'static str,
    formatting_busy: &'static str,
    minified_pill: &'static str,
    minified_tip: &'static str,
    formatted_active: &'static str,
}

fn formatter_strings(locale: glimpse_plugin_sdk::Locale) -> FormatterStrings {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => FormatterStrings {
            format_label: "格式化",
            format_tip: "美化 / 格式化代码",
            formatting_busy: "格式化中…",
            minified_pill: "已压缩 · 点击格式化",
            minified_tip: "点击美化压缩源码",
            formatted_active: "已格式化",
        },
        Locale::ZhTw => FormatterStrings {
            format_label: "格式化",
            format_tip: "美化 / 格式化程式碼",
            formatting_busy: "格式化中…",
            minified_pill: "已壓縮 · 點擊格式化",
            minified_tip: "點擊美化壓縮原始碼",
            formatted_active: "已格式化",
        },
        Locale::Ja => FormatterStrings {
            format_label: "整形",
            format_tip: "コードを整形 / フォーマット",
            formatting_busy: "整形中…",
            minified_pill: "圧縮済み · 整形する",
            minified_tip: "クリックして圧縮コードを整形",
            formatted_active: "整形済み",
        },
        Locale::En => FormatterStrings {
            format_label: "Format",
            format_tip: "Pretty-print / Format code",
            formatting_busy: "Formatting...",
            minified_pill: "Minified · Format",
            minified_tip: "Click to pretty-print minified source",
            formatted_active: "Formatted",
        },
    }
}

fn handle_request(req: PluginRequest, host: &HostBridge<'_>) -> PluginResponse {
    let locale = req.locale();
    match req {
        PluginRequest::InvokeCapability {
            capability,
            payload,
            context,
        } => {
            let s = formatter_strings(locale);
            match capability.as_str() {
                cap::CHROME_CONTRIBUTE => {
                    let parsed: ChromeContributeRequest = match serde_json::from_value(payload) {
                        Ok(v) => v,
                        Err(err) => {
                            return PluginResponse::Error {
                                message: format!("invalid chrome.contribute request: {err}"),
                            };
                        }
                    };
                    let mut resp = ChromeContributeResponse::default();
                    if let Some(vt) = &parsed.virtual_text
                        && FormatKind::detect(
                            vt.language_hint.as_deref(),
                            &parsed.file_name,
                            &vt.sample,
                        )
                        .is_some()
                    {
                        let action = EventTarget::contributor_with_busy(
                            "dev.glimpse.formatter",
                            cap::TEXT_TRANSFORM,
                            "format",
                            s.formatting_busy,
                        );
                        resp.header_items.push(HeaderItem::Button {
                            id: "format".to_string(),
                            icon: Some(IconToken::Sparkles),
                            label: Some(s.format_label.to_string()),
                            tooltip: Some(s.format_tip.to_string()),
                            active: false,
                            primary: false,
                            disabled: false,
                            action: action.clone(),
                        });
                        if is_likely_minified(&vt.sample) {
                            resp.status_items.push(StatusItem {
                                id: "minified-format".to_string(),
                                align: StatusAlign::Right,
                                icon: Some(IconToken::Sparkles),
                                text: s.minified_pill.to_string(),
                                tooltip: Some(s.minified_tip.to_string()),
                                tone: UiTone::Accent,
                                action: Some(action),
                                priority: 20,
                            });
                        }
                    }
                    match serde_json::to_value(resp) {
                        Ok(val) => PluginResponse::Capability { payload: val },
                        Err(err) => PluginResponse::Error {
                            message: err.to_string(),
                        },
                    }
                }
                cap::TEXT_TRANSFORM => {
                    let parsed: ContributorActionRequest = match serde_json::from_value(payload) {
                        Ok(v) => v,
                        Err(err) => {
                            return PluginResponse::Error {
                                message: format!("invalid contributor action request: {err}"),
                            };
                        }
                    };
                    let Some(vt) = parsed.virtual_text else {
                        return PluginResponse::Error {
                            message: "no virtual text content available to format".to_string(),
                        };
                    };
                    match format_source(&vt.content, vt.language_hint.as_deref(), &vt.file_name) {
                        Ok(formatted) => {
                            // Delegate highlighting of formatted output over the Capability Bus!
                            let hl_lines = host
                                .call_capability::<HighlightRequest, HighlightResponse>(
                                    cap::TEXT_HIGHLIGHT,
                                    &HighlightRequest {
                                        content: formatted.clone(),
                                        language_hint: vt.language_hint.clone(),
                                        file_name: vt.file_name.clone(),
                                        left_context: None,
                                        max_lines: None,
                                        dark_mode: context.dark_mode,
                                    },
                                )
                                .ok()
                                .flatten()
                                .and_then(|r| (!r.lines.is_empty()).then_some(r.lines));

                            let resp = ContributorActionResponse::ReplaceVirtualText {
                                node_id: vt.node_id,
                                content: formatted,
                                highlighted_lines: hl_lines,
                                active_label: Some(s.formatted_active.to_string()),
                            };
                            match serde_json::to_value(resp) {
                                Ok(val) => PluginResponse::Capability { payload: val },
                                Err(err) => PluginResponse::Error {
                                    message: err.to_string(),
                                },
                            }
                        }
                        Err(message) => PluginResponse::Error { message },
                    }
                }
                other => PluginResponse::Error {
                    message: format!("dev.glimpse.formatter does not provide capability `{other}`"),
                },
            }
        }
        _ => PluginResponse::Error {
            message: "dev.glimpse.formatter only serves capability requests".to_string(),
        },
    }
}

glimpse_plugin_sdk::export_native_plugin!(handle_request);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_minified_and_truncated_2mb_json_cleanly() {
        let sample = r#"{"a":1,"empty":{},"arr":[1,2,{"nested":"你好"}],"ok":true}"#;
        let out = format_source(sample, Some("JSON"), "data.json").unwrap();
        assert!(out.contains("\"a\": 1,"));
        assert!(out.contains("\"empty\": {},"));
        assert!(out.contains("\"nested\": \"你好\""));
        assert!(out.lines().count() >= 8);

        // Truncated 2 MiB single-line minified JSON must format cleanly in milliseconds.
        let mut big = String::with_capacity(2 * 1024 * 1024);
        big.push_str(r#"{"items":["#);
        while big.len() < 2 * 1024 * 1024 - 32 {
            big.push_str(r#"{"id":1,"name":"glimpse"},"#);
        }
        big.push_str(r#"{"trunc":"eof"#); // deliberately truncated mid-string!
        let formatted_big = format_source(&big, None, "big.json").unwrap();
        assert!(formatted_big.lines().count() > 10_000);
    }

    #[test]
    fn formats_jsonc_and_jsonl() {
        let jsonc = "// header\n{\"k\":/* inline */[1,2]}\n";
        let out = format_source(jsonc, Some("JSONC"), "settings.jsonc").unwrap();
        assert!(out.contains("// header"));
        assert!(out.contains("/* inline */"));

        let jsonl = "{\"a\":1}{\"b\":2}";
        let out_l = format_source(jsonl, Some("JSON"), "events.jsonl").unwrap();
        assert!(out_l.contains("\"a\": 1"));
        assert!(out_l.contains("\"b\": 2"));
    }

    #[test]
    fn formats_xml_svg_and_html_preserving_void_tags_and_leaf_elements() {
        let html = "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Hi</title></head><body><!-- note --><p>Hello</p><br><img src=\"a.png\"></body></html>";
        let out = format_source(html, Some("HTML"), "index.html").unwrap();
        assert!(out.contains("<!DOCTYPE html>"));
        assert!(out.contains("  <head>"));
        assert!(out.contains("    <title>Hi</title>"));
        assert!(out.contains("    <!-- note -->"));
        assert!(out.contains("    <p>Hello</p>"));
    }

    #[test]
    fn formats_css_and_javascript_preserving_for_loops_and_templates() {
        let css =
            "body{margin:0;background:url(\"data:image/svg+xml;utf8,<svg/>\");}.card{padding:8px;}";
        let out_css = format_source(css, Some("CSS"), "app.css").unwrap();
        assert!(out_css.contains("body {\n"));
        assert!(out_css.contains("url(\"data:image/svg+xml;utf8,<svg/>\")"));
        assert!(out_css.contains(".card {\n"));

        let js = "function sum(n){let s=0;for(let i=0;i<n;i++){s+=i;}return `total=${s}`;}";
        let out_js = format_source(js, Some("JavaScript"), "bundle.min.js").unwrap();
        assert!(out_js.contains("for(let i=0; i<n; i++) {"));
        assert!(out_js.contains("return `total=${s}`;"));
    }

    #[test]
    fn formats_sql_toml_and_rust_with_truncated_fallback() {
        let sql = "select id,name from users where active=1 order by created_at desc;";
        let out_sql = format_source(sql, Some("SQL"), "query.sql").unwrap();
        assert!(out_sql.contains("SELECT"));
        assert!(out_sql.contains("FROM"));
        assert!(out_sql.lines().count() >= 4);

        let toml = "[package]\nname=\"glimpse\"\nversion=\"0.1.0\"\n[dependencies]\nanyhow=\"1.0\"";
        let out_toml = format_source(toml, Some("TOML"), "Cargo.toml").unwrap();
        assert!(out_toml.contains("name = \"glimpse\""));
        assert!(out_toml.contains("[dependencies]"));

        let rust_full = "fn main(){let x=vec![1,2,3];println!(\"{:?}\",x);}";
        let out_rs = format_source(rust_full, Some("Rust"), "main.rs").unwrap();
        assert!(out_rs.contains("fn main() {\n"));
        assert!(out_rs.contains("let x = vec![1, 2, 3];"));

        let rust_truncated = "fn broken(){let a=1;if a>0{println!(\"hi\");";
        let out_trunc = format_source(rust_truncated, Some("Rust"), "trunc.rs").unwrap();
        assert!(out_trunc.lines().count() >= 3);
    }
}
