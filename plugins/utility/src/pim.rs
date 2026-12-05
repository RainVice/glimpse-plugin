#[derive(Debug, Default)]
pub struct PimCard {
    pub title: String,
    pub fields: Vec<(String, String)>,
}

/// Unfolds RFC 5545 / RFC 6350 continuation lines (CRLF + space/tab).
fn unfold_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.replace("\r\n", "\n").lines() {
        if let Some(rest) = raw_line
            .strip_prefix(' ')
            .or_else(|| raw_line.strip_prefix('\t'))
        {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else if !raw_line.trim().is_empty() {
            lines.push(raw_line.to_string());
        }
    }
    lines
}

fn unescape_ics_text(s: &str) -> String {
    s.replace("\\n", "\n")
        .replace("\\N", "\n")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\")
}

fn format_ics_dt(raw: &str) -> String {
    let clean = raw.trim();
    if clean.len() >= 15 && clean.as_bytes()[8] == b'T' {
        let suffix = if clean.ends_with('Z') { " UTC" } else { "" };
        return format!(
            "{}-{}-{} {}:{}:{}{suffix}",
            &clean[0..4],
            &clean[4..6],
            &clean[6..8],
            &clean[9..11],
            &clean[11..13],
            &clean[13..15]
        );
    }
    if clean.len() == 8 && clean.chars().all(|c| c.is_ascii_digit()) {
        return format!("{}-{}-{}", &clean[0..4], &clean[4..6], &clean[6..8]);
    }
    clean.to_string()
}

pub fn parse_ics(raw: &str) -> Vec<PimCard> {
    let mut cards = Vec::new();
    let mut in_event = false;
    let mut summary = String::new();
    let mut start = String::new();
    let mut end = String::new();
    let mut fields: Vec<(String, String)> = Vec::new();

    for line in unfold_lines(raw) {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" || upper == "BEGIN:VTODO" {
            in_event = true;
            summary.clear();
            start.clear();
            end.clear();
            fields.clear();
            continue;
        }
        if upper == "END:VEVENT" || upper == "END:VTODO" {
            if in_event {
                let mut all_fields = Vec::new();
                if !start.is_empty() {
                    all_fields.push(("Start".to_string(), start.clone()));
                }
                if !end.is_empty() {
                    all_fields.push(("End".to_string(), end.clone()));
                }
                all_fields.append(&mut fields);
                cards.push(PimCard {
                    title: if summary.is_empty() {
                        format!("Event #{}", cards.len() + 1)
                    } else {
                        summary.clone()
                    },
                    fields: all_fields,
                });
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }
        let Some((lhs, val)) = line.split_once(':') else {
            continue;
        };
        let key = lhs.split(';').next().unwrap_or("").to_ascii_uppercase();
        let clean_val = unescape_ics_text(val.trim());
        match key.as_str() {
            "SUMMARY" => summary = clean_val,
            "DTSTART" => start = format_ics_dt(&clean_val),
            "DTEND" | "DUE" => end = format_ics_dt(&clean_val),
            "LOCATION" if !clean_val.is_empty() => fields.push(("Location".into(), clean_val)),
            "STATUS" if !clean_val.is_empty() => fields.push(("Status".into(), clean_val)),
            "ORGANIZER" => {
                let org = clean_val
                    .trim_start_matches("mailto:")
                    .trim_start_matches("MAILTO:");
                fields.push(("Organizer".into(), org.to_string()));
            }
            "ATTENDEE" => {
                let att = clean_val
                    .trim_start_matches("mailto:")
                    .trim_start_matches("MAILTO:");
                fields.push(("Attendee".into(), att.to_string()));
            }
            "DESCRIPTION" if !clean_val.is_empty() => {
                fields.push(("Description".into(), clean_val))
            }
            "URL" if !clean_val.is_empty() => fields.push(("URL".into(), clean_val)),
            _ => {}
        }
    }
    cards
}

pub fn parse_vcf(raw: &str) -> Vec<PimCard> {
    let mut cards = Vec::new();
    let mut in_card = false;
    let mut fn_name = String::new();
    let mut fields: Vec<(String, String)> = Vec::new();

    for line in unfold_lines(raw) {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VCARD" {
            in_card = true;
            fn_name.clear();
            fields.clear();
            continue;
        }
        if upper == "END:VCARD" {
            if in_card {
                cards.push(PimCard {
                    title: if fn_name.is_empty() {
                        format!("Contact #{}", cards.len() + 1)
                    } else {
                        fn_name.clone()
                    },
                    fields: std::mem::take(&mut fields),
                });
            }
            in_card = false;
            continue;
        }
        if !in_card {
            continue;
        }
        let Some((lhs, val)) = line.split_once(':') else {
            continue;
        };
        let key_part = lhs.split(';').next().unwrap_or("");
        let key = key_part
            .rsplit('.')
            .next()
            .unwrap_or(key_part)
            .to_ascii_uppercase();
        let clean_val = unescape_ics_text(val.trim());
        if clean_val.is_empty() {
            continue;
        }
        match key.as_str() {
            "FN" => fn_name = clean_val,
            "N" if fn_name.is_empty() => {
                let parts: Vec<&str> = clean_val.split(';').filter(|s| !s.is_empty()).collect();
                fn_name = parts.into_iter().rev().collect::<Vec<_>>().join(" ");
            }
            "ORG" => {
                let o = clean_val.replace(';', " · ");
                fields.push(("Organization".into(), o));
            }
            "TITLE" => fields.push(("Title".into(), clean_val)),
            "TEL" => fields.push(("Phone".into(), clean_val)),
            "EMAIL" => fields.push(("Email".into(), clean_val)),
            "ADR" => {
                let adr = clean_val
                    .split(';')
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                if !adr.is_empty() {
                    fields.push(("Address".into(), adr));
                }
            }
            "URL" => fields.push(("Website".into(), clean_val)),
            "BDAY" => fields.push(("Birthday".into(), clean_val)),
            "NOTE" => fields.push(("Note".into(), clean_val)),
            _ => {}
        }
    }
    cards
}
