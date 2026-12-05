use std::path::Path;

use anyhow::Result;
use glimpse_plugin_common::io::read_bounded;
use glimpse_plugin_sdk::{CancelToken, InlineSpan};

use crate::doc_ir::{DocBlock, MAX_BLOCKS, OfficeDoc, push_styled_span};

const MAX_RTF_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Default)]
struct RtfState {
    bold: bool,
    italic: bool,
    strike: bool,
    uc: usize,
    skip_group: bool,
}

const SKIP_DESTINATIONS: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "header",
    "footer",
    "headerl",
    "headerr",
    "headerf",
    "footerl",
    "footerr",
    "footerf",
    "listtable",
    "listoverridetable",
    "revtbl",
    "rsidtbl",
    "generator",
    "xmlnstbl",
    "themedata",
    "colorschememapping",
    "latentstyles",
    "datastore",
    "mmathPr",
];

pub fn parse_rtf(path: &Path, cancel: &CancelToken) -> Result<OfficeDoc> {
    let (bytes, _) = read_bounded(path, MAX_RTF_BYTES, cancel)?;
    let mut doc = OfficeDoc {
        format_label: "Rich Text Format",
        ..Default::default()
    };

    let mut stack: Vec<RtfState> = Vec::with_capacity(16);
    let mut state = RtfState {
        uc: 1,
        ..Default::default()
    };
    let mut cur_spans: Vec<InlineSpan> = Vec::new();
    let mut hex_pending: Vec<u8> = Vec::new();
    let mut skip_chars = 0usize;

    let flush_hex = |hex_pending: &mut Vec<u8>, spans: &mut Vec<InlineSpan>, st: RtfState| {
        if !hex_pending.is_empty() {
            let decoded = String::from_utf8_lossy(hex_pending).into_owned();
            hex_pending.clear();
            if !st.skip_group {
                push_styled_span(spans, decoded, st.bold, st.italic, st.strike);
            }
        }
    };

    let flush_para = |doc: &mut OfficeDoc, spans: &mut Vec<InlineSpan>| {
        if !spans.is_empty() && doc.blocks.len() < MAX_BLOCKS {
            let has_text = spans.iter().any(|s| !s.text().trim().is_empty());
            if has_text {
                doc.blocks.push(DocBlock::Paragraph {
                    spans: std::mem::take(spans),
                });
            } else {
                spans.clear();
            }
        }
    };

    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                flush_hex(&mut hex_pending, &mut cur_spans, state);
                stack.push(state);
                i += 1;
            }
            b'}' => {
                flush_hex(&mut hex_pending, &mut cur_spans, state);
                state = stack.pop().unwrap_or(RtfState {
                    uc: 1,
                    ..Default::default()
                });
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                if next == b'\'' {
                    // Hex byte \'hh
                    if i + 2 < bytes.len()
                        && let (Some(hi), Some(lo)) =
                            (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
                    {
                        if skip_chars > 0 {
                            skip_chars -= 1;
                        } else if !state.skip_group {
                            hex_pending.push((hi << 4) | lo);
                        }
                        i += 3;
                        continue;
                    }
                    i += 1;
                    continue;
                }

                flush_hex(&mut hex_pending, &mut cur_spans, state);

                if next == b'*' {
                    state.skip_group = true;
                    i += 1;
                    continue;
                }
                if matches!(next, b'\\' | b'{' | b'}') {
                    if skip_chars > 0 {
                        skip_chars -= 1;
                    } else if !state.skip_group {
                        push_styled_span(
                            &mut cur_spans,
                            (next as char).to_string(),
                            state.bold,
                            state.italic,
                            state.strike,
                        );
                    }
                    i += 1;
                    continue;
                }
                if next == b'~' {
                    if !state.skip_group {
                        push_styled_span(
                            &mut cur_spans,
                            " ".to_string(),
                            state.bold,
                            state.italic,
                            state.strike,
                        );
                    }
                    i += 1;
                    continue;
                }
                if next == b'-' || next == b'_' {
                    if !state.skip_group {
                        push_styled_span(
                            &mut cur_spans,
                            "-".to_string(),
                            state.bold,
                            state.italic,
                            state.strike,
                        );
                    }
                    i += 1;
                    continue;
                }
                if next == b'\r' || next == b'\n' {
                    if !state.skip_group {
                        flush_para(&mut doc, &mut cur_spans);
                    }
                    i += 1;
                    continue;
                }

                // Read control word ASCII letters
                let word_start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");

                // Optional signed numeric parameter
                let num_start = i;
                if i < bytes.len() && (bytes[i] == b'-' || bytes[i].is_ascii_digit()) {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let param: Option<i32> = if i > num_start {
                    std::str::from_utf8(&bytes[num_start..i])
                        .ok()
                        .and_then(|s| s.parse().ok())
                } else {
                    None
                };

                // Optional single space delimiter after control word
                if i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }

                if SKIP_DESTINATIONS.contains(&word) {
                    state.skip_group = true;
                    continue;
                }
                if state.skip_group {
                    continue;
                }

                match word {
                    "par" | "line" => flush_para(&mut doc, &mut cur_spans),
                    "tab" => push_styled_span(
                        &mut cur_spans,
                        "    ".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "b" => state.bold = param != Some(0),
                    "i" => state.italic = param != Some(0),
                    "strike" => state.strike = param != Some(0),
                    "plain" => {
                        state.bold = false;
                        state.italic = false;
                        state.strike = false;
                    }
                    "uc" => {
                        if let Some(n) = param {
                            state.uc = n.clamp(0, 8) as usize;
                        }
                    }
                    "u" => {
                        if let Some(code) = param {
                            let code_u32 = if code < 0 {
                                (code + 65536) as u32
                            } else {
                                code as u32
                            };
                            if let Some(ch) = char::from_u32(code_u32) {
                                push_styled_span(
                                    &mut cur_spans,
                                    ch.to_string(),
                                    state.bold,
                                    state.italic,
                                    state.strike,
                                );
                            }
                            skip_chars = state.uc;
                        }
                    }
                    "emdash" => push_styled_span(
                        &mut cur_spans,
                        "—".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "endash" => push_styled_span(
                        &mut cur_spans,
                        "–".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "lquote" => push_styled_span(
                        &mut cur_spans,
                        "‘".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "rquote" => push_styled_span(
                        &mut cur_spans,
                        "’".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "ldblquote" => push_styled_span(
                        &mut cur_spans,
                        "“".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    "rdblquote" => push_styled_span(
                        &mut cur_spans,
                        "”".to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    ),
                    _ => {}
                }
            }
            _ => {
                flush_hex(&mut hex_pending, &mut cur_spans, state);
                if skip_chars > 0 {
                    skip_chars -= 1;
                } else if !state.skip_group && (b >= 0x20 || b == b'\t') {
                    push_styled_span(
                        &mut cur_spans,
                        (b as char).to_string(),
                        state.bold,
                        state.italic,
                        state.strike,
                    );
                }
                i += 1;
            }
        }
    }

    flush_hex(&mut hex_pending, &mut cur_spans, state);
    flush_para(&mut doc, &mut cur_spans);
    Ok(doc)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
