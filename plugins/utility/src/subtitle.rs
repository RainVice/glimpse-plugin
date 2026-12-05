#[derive(Debug, Clone)]
pub struct SubtitleCue {
    pub index: usize,
    pub start: String,
    pub end: String,
    pub style: String,
    pub text: String,
}

pub fn parse_subtitles(raw: &str, ext: &str) -> (&'static str, Vec<SubtitleCue>) {
    match ext {
        "ass" | "ssa" => ("SubStation Alpha (ASS/SSA)", parse_ass(raw)),
        "vtt" => ("WebVTT Subtitles", parse_srt_or_vtt(raw)),
        _ => ("SubRip Subtitles (SRT)", parse_srt_or_vtt(raw)),
    }
}

fn parse_srt_or_vtt(raw: &str) -> Vec<SubtitleCue> {
    let cleaned = raw.trim_start_matches('\u{FEFF}').replace("\r\n", "\n");
    let mut cues = Vec::new();

    for block in cleaned.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() || lines[0].starts_with("WEBVTT") || lines[0].starts_with("NOTE") {
            continue;
        }
        let Some(ts_pos) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let ts_line = lines[ts_pos];
        let Some((lhs, rhs)) = ts_line.split_once("-->") else {
            continue;
        };
        let start = lhs.trim().to_string();
        let end = rhs.split_whitespace().next().unwrap_or("").to_string();
        let text = lines[ts_pos + 1..]
            .iter()
            .map(|l| strip_simple_tags(l))
            .collect::<Vec<_>>()
            .join(" ");
        if !text.trim().is_empty() {
            cues.push(SubtitleCue {
                index: cues.len() + 1,
                start,
                end,
                style: "Default".to_string(),
                text,
            });
        }
        if cues.len() >= 10_000 {
            break;
        }
    }
    cues
}

fn parse_ass(raw: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut fmt_cols: Vec<String> = Vec::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Format:") {
            fmt_cols = rest
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            continue;
        }
        if let Some(rest) = line.strip_prefix("Dialogue:") {
            let col_count = fmt_cols.len().max(10);
            let fields: Vec<&str> = rest.splitn(col_count, ',').collect();
            let get = |name: &str, fallback_idx: usize| -> String {
                let idx = fmt_cols
                    .iter()
                    .position(|c| c == name)
                    .unwrap_or(fallback_idx);
                fields.get(idx).map(|s| s.trim()).unwrap_or("").to_string()
            };
            let start = get("start", 1);
            let end = get("end", 2);
            let style = get("style", 3);
            let raw_text = get("text", col_count - 1);
            let text = strip_ass_overrides(&raw_text);
            if !text.is_empty() {
                cues.push(SubtitleCue {
                    index: cues.len() + 1,
                    start,
                    end,
                    style: if style.is_empty() {
                        "Default".into()
                    } else {
                        style
                    },
                    text,
                });
            }
            if cues.len() >= 10_000 {
                break;
            }
        }
    }
    cues
}

fn strip_ass_overrides(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.replace("\\N", " ")
        .replace("\\n", " ")
        .trim()
        .to_string()
}

fn strip_simple_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}
