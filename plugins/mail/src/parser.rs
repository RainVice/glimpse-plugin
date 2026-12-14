use std::{collections::BTreeSet, io::Read, path::Path};

use anyhow::{Context, Result, bail};
use glimpse_plugin_common::io::read_bounded;
use glimpse_plugin_sdk::CancelToken;
use mail_parser::{AddressList, MessageParser};

const MAX_EMAIL_BYTES: usize = 32 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct EmailAttachment {
    pub name: String,
    pub content_type: String,
    pub size: usize,
    pub bytes: Option<Vec<u8>>,
}

#[derive(Debug, Default)]
pub struct ParsedEmail {
    pub format_label: &'static str,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
    pub attachments: Vec<EmailAttachment>,
}

pub fn parse_email(
    path: &Path,
    ext: &str,
    load_attachment: Option<usize>,
    cancel: &CancelToken,
) -> Result<ParsedEmail> {
    if ext == "msg" {
        parse_msg(path, load_attachment)
    } else {
        parse_eml(path, load_attachment, cancel)
    }
}

fn format_addr(addr: Option<AddressList<'_>>) -> String {
    let Some(a) = addr else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in a.mailboxes() {
        let name = item.name().unwrap_or("").trim();
        let email = item.address().unwrap_or("").trim();
        match (name.is_empty(), email.is_empty()) {
            (false, false) => parts.push(format!("{name} <{email}>")),
            (true, false) => parts.push(email.to_string()),
            (false, true) => parts.push(name.to_string()),
            (true, true) => {}
        }
    }
    parts.join(", ")
}

fn parse_eml(
    path: &Path,
    load_attachment: Option<usize>,
    cancel: &CancelToken,
) -> Result<ParsedEmail> {
    let (bytes, _) = read_bounded(path, MAX_EMAIL_BYTES, cancel)?;
    let msg = MessageParser::default()
        .parse(&bytes)
        .context("invalid RFC 5322 EML message")?;

    let date = msg.date().map(|d| d.to_rfc3339()).unwrap_or_default();

    let body_text = msg
        .body_text(0)
        .map(|s| s.into_owned())
        .filter(|s| !s.trim().is_empty());
    let body_html = msg
        .body_html(0)
        .map(|s| s.into_owned())
        .filter(|s| !s.trim().is_empty());

    let mut attachments = Vec::new();
    for part in msg.attachments() {
        if attachments.len() >= 50 {
            break;
        }
        let decoded_len = part.decoded_len();
        if decoded_len > MAX_ATTACHMENT_BYTES {
            continue;
        }
        let att_idx = attachments.len();
        // Only copy/materialize decoded attachment bytes for the explicitly selected attachment
        // (avoids allocating up to 50 × 16 MiB on initial email open).
        let bytes = (load_attachment == Some(att_idx)).then(|| part.decoded().into_owned());
        let name = part
            .attachment_name()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("attachment_{}.bin", att_idx + 1));
        let content_type = part
            .content_type()
            .map(|ct| {
                ct.subtype()
                    .map(|sub| format!("{}/{sub}", ct.ctype()))
                    .unwrap_or_else(|| ct.ctype().to_string())
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());
        attachments.push(EmailAttachment {
            name,
            content_type,
            size: bytes.as_ref().map_or(decoded_len, Vec::len),
            bytes,
        });
    }

    Ok(ParsedEmail {
        format_label: "EML Email",
        subject: msg.subject().unwrap_or("").to_string(),
        from: format_addr(msg.from()),
        to: format_addr(msg.to()),
        cc: format_addr(msg.cc()),
        date,
        body_text,
        body_html,
        attachments,
    })
}

fn parse_msg(path: &Path, load_attachment: Option<usize>) -> Result<ParsedEmail> {
    let mut comp = cfb::open(path).context("invalid Outlook MSG OLE2 compound file")?;

    let read_prop_str =
        |c: &mut cfb::CompoundFile<std::fs::File>, prefix: &str, tag: &str| -> Option<String> {
            let utf16_path = format!("{prefix}__substg1.0_{tag}001F");
            if let Ok(bytes) = read_cfb_stream(c, &utf16_path, 4 * 1024 * 1024) {
                return Some(decode_utf16le(&bytes));
            }
            let ansi_path = format!("{prefix}__substg1.0_{tag}001E");
            if let Ok(bytes) = read_cfb_stream(c, &ansi_path, 4 * 1024 * 1024) {
                let s = String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .to_string();
                return Some(s);
            }
            None
        };

    let subject = read_prop_str(&mut comp, "/", "0037").unwrap_or_default();
    let sender_name = read_prop_str(&mut comp, "/", "0C1A").unwrap_or_default();
    let sender_email = read_prop_str(&mut comp, "/", "0C1F")
        .or_else(|| read_prop_str(&mut comp, "/", "5D01"))
        .unwrap_or_default();
    let from = match (sender_name.is_empty(), sender_email.is_empty()) {
        (false, false) if sender_name != sender_email => format!("{sender_name} <{sender_email}>"),
        (false, _) => sender_name,
        (true, false) => sender_email,
        (true, true) => String::new(),
    };
    let to = read_prop_str(&mut comp, "/", "0E04").unwrap_or_default();
    let cc = read_prop_str(&mut comp, "/", "0E03").unwrap_or_default();
    let body_text = read_prop_str(&mut comp, "/", "1000").filter(|s| !s.trim().is_empty());
    let body_html = read_cfb_stream(&mut comp, "/__substg1.0_10130102", 4 * 1024 * 1024)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .or_else(|| read_prop_str(&mut comp, "/", "1013"))
        .filter(|s| !s.trim().is_empty());

    // Discover attachment storages: /__attach_version1.0_#XXXXXXXX
    let mut attach_dirs = BTreeSet::new();
    for entry in comp.walk() {
        let p = entry.path().to_string_lossy().replace('\\', "/");
        if let Some(rest) = p.strip_prefix("/__attach_version1.0_#")
            && let Some(dir_seg) = rest.split('/').next()
            && !dir_seg.is_empty()
        {
            attach_dirs.insert(format!("/__attach_version1.0_#{dir_seg}/"));
        }
    }

    let mut attachments = Vec::new();
    for prefix in attach_dirs.into_iter().take(50) {
        let stream_path = format!("{prefix}__substg1.0_37010102");
        let Ok(entry) = comp.entry(&stream_path) else {
            continue;
        };
        let stream_len = entry.len() as usize;
        if stream_len > MAX_ATTACHMENT_BYTES {
            continue;
        }
        let att_idx = attachments.len();
        let data = if load_attachment == Some(att_idx) {
            match read_cfb_stream(&mut comp, &stream_path, MAX_ATTACHMENT_BYTES) {
                Ok(b) => Some(b),
                Err(_) => continue,
            }
        } else {
            None
        };
        let name = read_prop_str(&mut comp, &prefix, "3707")
            .or_else(|| read_prop_str(&mut comp, &prefix, "3704"))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("attachment_{}.bin", att_idx + 1));
        let content_type = read_prop_str(&mut comp, &prefix, "370E")
            .unwrap_or_else(|| "application/octet-stream".to_string());
        attachments.push(EmailAttachment {
            name,
            content_type,
            size: data.as_ref().map_or(stream_len, Vec::len),
            bytes: data,
        });
    }

    Ok(ParsedEmail {
        format_label: "Outlook MSG",
        subject,
        from,
        to,
        cc,
        date: String::new(),
        body_text,
        body_html,
        attachments,
    })
}

fn read_cfb_stream(
    comp: &mut cfb::CompoundFile<std::fs::File>,
    stream_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let mut stream = comp.open_stream(stream_path)?;
    let mut out = Vec::new();
    stream
        .by_ref()
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut out)?;
    if out.len() > max_bytes {
        bail!("MSG stream exceeds safety limit");
    }
    Ok(out)
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_string()
}
