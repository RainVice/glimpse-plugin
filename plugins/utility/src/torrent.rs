use std::collections::BTreeMap;

use anyhow::{Result, bail};
use sha1::{Digest, Sha1};

#[derive(Debug)]
pub struct TorrentInfo {
    pub name: String,
    pub info_hash: String,
    pub magnet_uri: String,
    pub total_size: u64,
    pub piece_length: u64,
    pub piece_count: usize,
    pub is_private: bool,
    pub comment: Option<String>,
    pub created_by: Option<String>,
    pub trackers: Vec<String>,
    pub files: Vec<(String, u64)>,
}

type BDict<'a> = BTreeMap<&'a [u8], (BVal<'a>, &'a [u8])>;

enum BVal<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<BVal<'a>>),
    Dict(BDict<'a>),
}

impl<'a> BVal<'a> {
    fn as_str(&self) -> Option<String> {
        match self {
            BVal::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            BVal::Int(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        }
    }

    fn as_dict(&self) -> Option<&BDict<'a>> {
        match self {
            BVal::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[BVal<'a>]> {
        match self {
            BVal::List(l) => Some(l),
            _ => None,
        }
    }
}

pub fn parse_torrent(bytes: &[u8]) -> Result<TorrentInfo> {
    let mut pos = 0usize;
    let (root, _) = decode_bencode(bytes, &mut pos, 0)?;
    let dict = root
        .as_dict()
        .ok_or_else(|| anyhow::anyhow!("torrent root is not a Bencode dictionary"))?;

    let (info_val, info_raw) = dict
        .get(b"info".as_slice())
        .ok_or_else(|| anyhow::anyhow!("missing `info` dictionary in torrent"))?;
    let info = info_val
        .as_dict()
        .ok_or_else(|| anyhow::anyhow!("`info` entry is not a dictionary"))?;

    let hash_bytes = Sha1::digest(info_raw);
    let info_hash: String = hash_bytes.iter().map(|b| format!("{b:02x}")).collect();

    let name = info
        .get(b"name.utf-8".as_slice())
        .or_else(|| info.get(b"name".as_slice()))
        .and_then(|(v, _)| v.as_str())
        .unwrap_or_else(|| "unnamed".to_string());

    let piece_length = info
        .get(b"piece length".as_slice())
        .and_then(|(v, _)| v.as_u64())
        .unwrap_or(0);
    let piece_count = info
        .get(b"pieces".as_slice())
        .and_then(|(v, _)| match v {
            BVal::Bytes(b) => Some(b.len() / 20),
            _ => None,
        })
        .unwrap_or(0);
    let is_private = info
        .get(b"private".as_slice())
        .and_then(|(v, _)| v.as_u64())
        .is_some_and(|n| n != 0);

    let mut files = Vec::new();
    let mut total_size = 0u64;
    if let Some((files_val, _)) = info.get(b"files".as_slice())
        && let Some(list) = files_val.as_list()
    {
        for entry in list.iter().take(5_000) {
            let Some(fd) = entry.as_dict() else {
                continue;
            };
            let len = fd
                .get(b"length".as_slice())
                .and_then(|(v, _)| v.as_u64())
                .unwrap_or(0);
            let path_segs: Vec<String> = fd
                .get(b"path.utf-8".as_slice())
                .or_else(|| fd.get(b"path".as_slice()))
                .and_then(|(v, _)| v.as_list())
                .map(|segs| segs.iter().filter_map(BVal::as_str).collect())
                .unwrap_or_default();
            let path_str = if path_segs.is_empty() {
                "file".to_string()
            } else {
                path_segs.join("/")
            };
            total_size = total_size.saturating_add(len);
            files.push((path_str, len));
        }
    } else if let Some((len_val, _)) = info.get(b"length".as_slice()) {
        let len = len_val.as_u64().unwrap_or(0);
        total_size = len;
        files.push((name.clone(), len));
    }

    let mut trackers = Vec::new();
    if let Some((ann, _)) = dict.get(b"announce".as_slice())
        && let Some(s) = ann.as_str()
        && !s.is_empty()
    {
        trackers.push(s);
    }
    if let Some((ann_list, _)) = dict.get(b"announce-list".as_slice())
        && let Some(tiers) = ann_list.as_list()
    {
        for tier in tiers {
            if let Some(urls) = tier.as_list() {
                for u in urls {
                    if let Some(s) = u.as_str()
                        && !s.is_empty()
                        && !trackers.contains(&s)
                    {
                        trackers.push(s);
                    }
                }
            }
        }
    }

    let comment = dict
        .get(b"comment".as_slice())
        .and_then(|(v, _)| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let created_by = dict
        .get(b"created by".as_slice())
        .and_then(|(v, _)| v.as_str())
        .filter(|s| !s.trim().is_empty());

    let mut magnet_uri = format!(
        "magnet:?xt=urn:btih:{info_hash}&dn={}",
        percent_encode(&name)
    );
    for tr in trackers.iter().take(5) {
        magnet_uri.push_str("&tr=");
        magnet_uri.push_str(&percent_encode(tr));
    }

    Ok(TorrentInfo {
        name,
        info_hash,
        magnet_uri,
        total_size,
        piece_length,
        piece_count,
        is_private,
        comment,
        created_by,
        trackers,
        files,
    })
}

fn decode_bencode<'a>(
    buf: &'a [u8],
    pos: &mut usize,
    depth: usize,
) -> Result<(BVal<'a>, &'a [u8])> {
    if depth > 32 {
        bail!("Bencode nesting limit exceeded");
    }
    let start = *pos;
    let &tag = buf
        .get(*pos)
        .ok_or_else(|| anyhow::anyhow!("unexpected EOF in Bencode"))?;
    match tag {
        b'i' => {
            *pos += 1;
            let end = buf[*pos..]
                .iter()
                .position(|&b| b == b'e')
                .ok_or_else(|| anyhow::anyhow!("unterminated Bencode int"))?;
            let num: i64 = std::str::from_utf8(&buf[*pos..*pos + end])?.parse()?;
            *pos += end + 1;
            Ok((BVal::Int(num), &buf[start..*pos]))
        }
        b'l' => {
            *pos += 1;
            let mut list = Vec::new();
            while buf.get(*pos) != Some(&b'e') {
                let (v, _) = decode_bencode(buf, pos, depth + 1)?;
                list.push(v);
            }
            *pos += 1;
            Ok((BVal::List(list), &buf[start..*pos]))
        }
        b'd' => {
            *pos += 1;
            let mut map = BTreeMap::new();
            while buf.get(*pos) != Some(&b'e') {
                let (k_val, _) = decode_bencode(buf, pos, depth + 1)?;
                let BVal::Bytes(key) = k_val else {
                    bail!("Bencode dict key must be byte string");
                };
                let (val, val_raw) = decode_bencode(buf, pos, depth + 1)?;
                map.insert(key, (val, val_raw));
            }
            *pos += 1;
            Ok((BVal::Dict(map), &buf[start..*pos]))
        }
        b'0'..=b'9' => {
            let colon = buf[*pos..]
                .iter()
                .position(|&b| b == b':')
                .ok_or_else(|| anyhow::anyhow!("missing colon in Bencode string"))?;
            let len: usize = std::str::from_utf8(&buf[*pos..*pos + colon])?.parse()?;
            *pos += colon + 1;
            let end = pos
                .checked_add(len)
                .ok_or_else(|| anyhow::anyhow!("Bencode string overflow"))?;
            let slice = buf
                .get(*pos..end)
                .ok_or_else(|| anyhow::anyhow!("Bencode string out of bounds"))?;
            *pos = end;
            Ok((BVal::Bytes(slice), &buf[start..*pos]))
        }
        _ => bail!("invalid Bencode byte 0x{tag:02x}"),
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
