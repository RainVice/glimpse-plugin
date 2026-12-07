//! Shared HTML/XML attribute parsing and entity decoding helpers across document plugins.

/// Extracts the raw value of HTML attribute `name` (case-insensitive) from a tag's attribute string.
pub fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let needle = name.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i + needle.len() < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let prev_ok = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\r' | b'\n');
        if prev_ok && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let mut k = i + needle.len();
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'=' {
                k += 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if let Some(&q) = bytes.get(k)
                    && (q == b'"' || q == b'\'')
                {
                    let start = k + 1;
                    if let Some(rel_end) = bytes[start..].iter().position(|&c| c == q) {
                        return Some(attrs[start..start + rel_end].to_string());
                    }
                } else {
                    let start = k;
                    while k < bytes.len()
                        && !bytes[k].is_ascii_whitespace()
                        && !matches!(bytes[k], b'>' | b'/')
                    {
                        k += 1;
                    }
                    if k > start {
                        return Some(attrs[start..k].to_string());
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Extracts HTML attribute `name` and decodes standard HTML entities in its value.
pub fn extract_html_attr_decoded(attrs: &str, name: &str) -> Option<String> {
    extract_html_attr(attrs, name).map(|v| decode_entities(&v))
}

/// Decodes common named and numeric HTML/XML entities in a single pass without double-unescaping.
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&idx| idx > 0 && idx <= 12) {
            let entity = &after[..semi];
            if let Some(decoded) = decode_single_entity(entity) {
                out.push_str(decoded);
                rest = &after[semi + 1..];
                continue;
            }
            if let Some(ch) = decode_numeric_entity(entity) {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<&'static str> {
    match entity {
        "nbsp" => Some(" "),
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "mdash" => Some("—"),
        "ndash" => Some("–"),
        "ldquo" => Some("“"),
        "rdquo" => Some("”"),
        "lsquo" => Some("‘"),
        "rsquo" => Some("’"),
        "hellip" => Some("…"),
        _ => None,
    }
}

fn decode_numeric_entity(entity: &str) -> Option<char> {
    let digits = entity.strip_prefix('#')?;
    let code = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse::<u32>().ok()?
    };
    char::from_u32(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_attrs_and_decodes_entities_single_pass() {
        let tag = r#"href="https://example.com/?a=1&amp;b=2" ALT='A &quot;B&quot;' align=center"#;
        assert_eq!(
            extract_html_attr_decoded(tag, "href").as_deref(),
            Some("https://example.com/?a=1&b=2")
        );
        assert_eq!(
            extract_html_attr_decoded(tag, "alt").as_deref(),
            Some("A \"B\"")
        );
        assert_eq!(extract_html_attr(tag, "align").as_deref(), Some("center"));
        assert_eq!(decode_entities("&amp;lt;&#39;&#x21;&mdash;"), "&lt;'!—");
    }
}
