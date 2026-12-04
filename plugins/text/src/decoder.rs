use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes, priority,
};
use memmap2::Mmap;

const KNOWN_TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "mdx",
    "rs",
    "toml",
    "lock",
    "json",
    "jsonc",
    "jsonl",
    "ndjson",
    "jsonlines",
    "yaml",
    "yml",
    "xml",
    "svg",
    "plist",
    "xaml",
    "csproj",
    "html",
    "htm",
    "vue",
    "svelte",
    "astro",
    "css",
    "scss",
    "sass",
    "less",
    "js",
    "jsx",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "mts",
    "cts",
    "py",
    "pyi",
    "go",
    "c",
    "h",
    "cpp",
    "cc",
    "cxx",
    "hpp",
    "hxx",
    "cs",
    "java",
    "kt",
    "kts",
    "gradle",
    "swift",
    "zig",
    "lua",
    "rb",
    "php",
    "pl",
    "pm",
    "r",
    "dart",
    "scala",
    "groovy",
    "ex",
    "exs",
    "erl",
    "hs",
    "nix",
    "tf",
    "hcl",
    "proto",
    "graphql",
    "gql",
    "prisma",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "psm1",
    "psd1",
    "bat",
    "cmd",
    "vbs",
    "sql",
    "ini",
    "cfg",
    "conf",
    "cnf",
    "inf",
    "iss",
    "env",
    "properties",
    "editorconfig",
    "reg",
    "desktop",
    "service",
    "log",
    "csv",
    "tsv",
    "diff",
    "patch",
    "cmake",
    "gitignore",
    "dockerignore",
    "gitconfig",
    "npmrc",
    "dockerfile",
    "makefile",
    "mmd",
    "mermaid",
];

pub struct TextDecoder {
    max_bytes: usize,
}

impl TextDecoder {
    pub const fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }
}

impl Default for TextDecoder {
    fn default() -> Self {
        Self::new(2 * 1024 * 1024)
    }
}

impl Decoder for TextDecoder {
    fn id(&self) -> &'static str {
        "dev.glimpse.text"
    }

    fn priority(&self) -> i32 {
        priority::TEXT
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        if let Some(ext) = probe.extension.as_deref()
            && KNOWN_TEXT_EXTENSIONS.contains(&ext)
        {
            return !probe.looks_binary();
        }
        if probe
            .mime
            .as_deref()
            .is_some_and(|m| m.starts_with("text/"))
        {
            return true;
        }
        // Handle extensionless text files (README, LICENSE, Makefile, Dockerfile, .env, scripts)
        probe.mime.is_none() && !probe.looks_binary()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let (raw, truncated) = read_bounded_bytes(probe, self.max_bytes, cancel)?;
        let (encoding, content) = decode_with_charset(&raw);

        let language_hint = probe.extension.clone();
        let syntax_label = language_hint
            .clone()
            .unwrap_or_else(|| "Plain Text".to_string());

        let subtitle = Some(format!(
            "{syntax_label} · {} · {encoding}",
            format_bytes(probe.file_size)
        ));

        let properties = vec![
            PropertyItem::new("Type", syntax_label),
            PropertyItem::new("Encoding", encoding.clone()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Lines (loaded)", content.lines().count().to_string()),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Text {
                content,
                encoding,
                language_hint,
                // Syntax highlighting is enriched centrally once in disposable `glimpse-worker`.
                highlighted_lines: None,
                truncated,
                total_bytes: probe.file_size,
            },
            properties,
            actions: vec![PreviewAction::new("copy_text", "Copy").with_shortcut("Ctrl+C")],
        })
    }
}

/// Drops up to 3 incomplete trailing UTF-8 bytes when a file was truncated at a byte boundary so
/// valid UTF-8 documents are never misclassified as legacy encodings by `chardetng`.
fn trim_incomplete_utf8_tail(raw: &mut Vec<u8>) {
    if std::str::from_utf8(raw).is_ok() {
        return;
    }
    let len = raw.len();
    let max_trim = len.min(3);
    for trim in 1..=max_trim {
        if std::str::from_utf8(&raw[..len - trim]).is_ok() {
            raw.truncate(len - trim);
            return;
        }
    }
}

fn read_bounded_bytes(
    probe: &FileProbe,
    max_bytes: usize,
    cancel: &CancelToken,
) -> Result<(Vec<u8>, bool)> {
    if probe.file_size == 0 {
        return Ok((Vec::new(), false));
    }
    if cancel.is_cancelled() {
        bail!("decode cancelled");
    }

    let to_read = usize::try_from(probe.file_size.min(max_bytes as u64)).unwrap_or(max_bytes);
    let truncated = probe.file_size > to_read as u64;
    let file = File::open(&probe.path)?;

    if probe.file_size >= 64 * 1024 {
        // SAFETY: We immediately copy the bounded prefix into an owned `Vec<u8>`
        // and drop the mapping right away; no references outlive the mapping.
        if let Ok(mmap) = unsafe { Mmap::map(&file) } {
            let end = mmap.len().min(to_read);
            let mut out = mmap[..end].to_vec();
            if truncated {
                trim_incomplete_utf8_tail(&mut out);
            }
            return Ok((out, truncated));
        }
    }

    let mut raw = vec![0u8; to_read];
    let mut reader = file;
    let mut offset = 0;
    while offset < to_read {
        if cancel.is_cancelled() {
            bail!("decode cancelled");
        }
        let n = reader.read(&mut raw[offset..])?;
        if n == 0 {
            break;
        }
        offset += n;
    }
    raw.truncate(offset);
    if truncated {
        trim_incomplete_utf8_tail(&mut raw);
    }
    Ok((raw, truncated))
}

fn decode_with_charset(bytes: &[u8]) -> (String, String) {
    if let Some((bom_enc, bom_len)) = Encoding::for_bom(bytes) {
        let (cow, _, _) = bom_enc.decode(&bytes[bom_len..]);
        return (bom_enc.name().to_string(), cow.into_owned());
    }

    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return ("UTF-8".to_string(), utf8.to_string());
    }

    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = detector.guess(None, true);
    let (cow, _, _) = encoding.decode(bytes);
    (encoding.name().to_string(), cow.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn decodes_gbk_chinese_text_automatically() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-gbk-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chinese.txt");

        let original = "你好，Glimpse！中文 GBK 自动编码识别测试。";
        let (encoded, _, _) = encoding_rs::GBK.encode(original);
        fs::write(&path, encoded).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = TextDecoder::default();
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Text { content, .. } => assert_eq!(content, original),
            other => panic!("expected Text body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_utf8_and_records_extension_hints_for_host_highlighting() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-2f-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let cases: &[(&str, &str, Option<&str>)] = &[
            (
                "demo.rs",
                "pub fn answer() -> u32 {\n    42\n}\n",
                Some("rs"),
            ),
            (
                "deploy.sh",
                "export APP=glimpse\necho \"deploying $APP\"\n",
                Some("sh"),
            ),
            (
                "Cargo.toml",
                "[package]\nname = \"glimpse\"\n",
                Some("toml"),
            ),
            ("README", "Extensionless readme text\n", None),
        ];

        for &(name, body, expected_ext) in cases {
            let path = dir.join(name);
            fs::write(&path, body).unwrap();
            let probe = FileProbe::from_path(&path).unwrap();
            let doc = TextDecoder::default()
                .decode(&probe, &CancelToken::new())
                .unwrap();
            match doc.body {
                PreviewBody::Text {
                    content,
                    highlighted_lines,
                    language_hint,
                    ..
                } => {
                    assert_eq!(content, body);
                    assert_eq!(language_hint.as_deref(), expected_ext);
                    assert!(
                        highlighted_lines.is_none(),
                        "text plugin should defer syntax highlighting to shared glimpse-worker"
                    );
                }
                other => panic!("expected Text body for {name}, got {other:?}"),
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_utf8_when_bounded_truncation_splits_multibyte_char() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-utf8-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cjk.json");
        // 10 Chinese chars = 30 UTF-8 bytes; cap at 10 bytes splits the 4th char.
        fs::write(&path, "你好世界测试中文内容").unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let doc = TextDecoder::new(10)
            .decode(&probe, &CancelToken::new())
            .unwrap();
        match doc.body {
            PreviewBody::Text {
                content,
                encoding,
                truncated,
                ..
            } => {
                assert!(truncated);
                assert_eq!(encoding, "UTF-8");
                assert_eq!(content, "你好世");
            }
            other => panic!("expected Text body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
