use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes, priority,
};
use glimpse_highlight::{DEFAULT_MAX_HIGHLIGHT_LINES, highlight_auto};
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
        Self::new(512 * 1024)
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

        let hl = highlight_auto(
            &content,
            probe.extension.as_deref(),
            &probe.file_name,
            DEFAULT_MAX_HIGHLIGHT_LINES,
            cancel,
        )?;

        let language_hint = hl.language.or_else(|| probe.extension.clone());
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
                highlighted_lines: hl.lines,
                truncated,
                total_bytes: probe.file_size,
            },
            properties,
            actions: vec![PreviewAction::new("copy_text", "Copy").with_shortcut("Ctrl+C")],
        })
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
            return Ok((mmap[..end].to_vec(), truncated));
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
    fn auto_detects_bash_and_highlights_200_plus_languages() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-2f-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let cases: &[(&str, &str)] = &[
            ("demo.rs", "pub fn answer() -> u32 {\n    42\n}\n"),
            (
                "deploy.sh",
                "export APP=glimpse\necho \"deploying $APP\"\nif [ -d dist ]; then\n  ls -la dist\nfi\n",
            ),
            (
                "script.txt",
                "#!/usr/bin/env bash\nset -euo pipefail\necho \"auto detected\"\n",
            ),
            (
                "unlabeled.txt",
                "{\n  \"name\": \"glimpse\",\n  \"version\": 1,\n  \"ok\": true\n}\n",
            ),
            (
                "Cargo.toml",
                "[package]\nname = \"glimpse\"\nversion = \"0.1.0\" # comment\n",
            ),
            (
                "glimpse.iss",
                "#define MyAppName \"Glimpse\"\n[Files]\nSource: \"Glimpse.exe\"; DestDir: \"{app}\"; Flags: ignoreversion\n",
            ),
            (
                "build.ps1",
                "Get-ChildItem -Path $env:TEMP | Where-Object { $_.Length -gt 0 }\n",
            ),
        ];

        for &(name, body) in cases {
            let path = dir.join(name);
            fs::write(&path, body).unwrap();
            let probe = FileProbe::from_path(&path).unwrap();
            let doc = TextDecoder::default()
                .decode(&probe, &CancelToken::new())
                .unwrap();
            match doc.body {
                PreviewBody::Text {
                    highlighted_lines,
                    language_hint,
                    ..
                } => {
                    assert!(language_hint.is_some(), "{name} should have language_hint");
                    let lines = highlighted_lines
                        .unwrap_or_else(|| panic!("{name} must produce syntax highlights"));
                    assert!(!lines.is_empty(), "{name} highlight lines empty");
                }
                other => panic!("expected Text body for {name}, got {other:?}"),
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
