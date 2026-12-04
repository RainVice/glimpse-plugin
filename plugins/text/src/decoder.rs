use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_plugin_sdk::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, HeaderItem, HighlightRequest,
    HighlightResponse, HostBridge, HostEffect, IconToken, InspectorField, InspectorSection, Locale,
    PluginView, RenderContext, StatusItem, UiNode, UiTone, cap, format_bytes,
};
use memmap2::Mmap;

struct TextStrings {
    plain_text: &'static str,
    wrap_tip: &'static str,
    minimap_tip: &'static str,
    inspector_title: &'static str,
    prop_language: &'static str,
    prop_encoding: &'static str,
    prop_lines: &'static str,
    prop_size: &'static str,
}

fn text_strings(locale: Locale) -> TextStrings {
    match locale {
        Locale::ZhCn => TextStrings {
            plain_text: "纯文本",
            wrap_tip: "切换自动换行 (Alt+Z)",
            minimap_tip: "切换迷你地图",
            inspector_title: "文本与代码",
            prop_language: "语言",
            prop_encoding: "编码",
            prop_lines: "已加载行数",
            prop_size: "文件大小",
        },
        Locale::ZhTw => TextStrings {
            plain_text: "純文字",
            wrap_tip: "切換自動換行 (Alt+Z)",
            minimap_tip: "切換迷你地圖",
            inspector_title: "文字與程式碼",
            prop_language: "語言",
            prop_encoding: "編碼",
            prop_lines: "已載入行數",
            prop_size: "檔案大小",
        },
        Locale::Ja => TextStrings {
            plain_text: "プレーンテキスト",
            wrap_tip: "折り返し切替 (Alt+Z)",
            minimap_tip: "ミニマップ切替",
            inspector_title: "テキスト / コード",
            prop_language: "言語",
            prop_encoding: "エンコーディング",
            prop_lines: "読み込み行数",
            prop_size: "ファイルサイズ",
        },
        Locale::En => TextStrings {
            plain_text: "Plain Text",
            wrap_tip: "Toggle Word Wrap (Alt+Z)",
            minimap_tip: "Toggle Minimap",
            inspector_title: "Text & Code",
            prop_language: "Language",
            prop_encoding: "Encoding",
            prop_lines: "Lines (loaded)",
            prop_size: "File Size",
        },
    }
}

fn format_line_count(locale: Locale, lines: usize) -> String {
    match locale {
        Locale::ZhCn => format!("{lines} 行"),
        Locale::ZhTw => format!("{lines} 行"),
        Locale::Ja => format!("{lines} 行"),
        Locale::En => format!("{lines} lines"),
    }
}

fn format_truncated_limit(locale: Locale, max_bytes: u64) -> String {
    let limit = format_bytes(max_bytes);
    match locale {
        Locale::ZhCn => format!("已截断（上限 {limit}）"),
        Locale::ZhTw => format!("已截斷（上限 {limit}）"),
        Locale::Ja => format!("切り詰め済み（上限 {limit}）"),
        Locale::En => format!("Truncated ({limit})"),
    }
}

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

    pub fn can_handle(&self, probe: &FileProbe) -> bool {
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
        probe.mime.is_none() && !probe.looks_binary()
    }

    pub fn open(
        &self,
        probe: &FileProbe,
        ctx: &RenderContext,
        host: &HostBridge<'_>,
        cancel: &CancelToken,
    ) -> Result<PluginView> {
        let locale = Locale::from_tag(&ctx.locale).unwrap_or(Locale::En);
        let s = text_strings(locale);
        let (raw, truncated) = read_bounded_bytes(probe, self.max_bytes, cancel)?;
        let (encoding, content) = decode_with_charset(&raw);

        // Request syntax highlighting over the Capability Bus (gracefully degrades to plain text
        // if no `text.highlight` capability plugin is installed).
        let hl_resp: Option<HighlightResponse> = if !content.is_empty() {
            host.call_capability(
                cap::TEXT_HIGHLIGHT,
                &HighlightRequest {
                    content: content.clone(),
                    language_hint: probe.extension.clone(),
                    file_name: probe.file_name.clone(),
                    left_context: None,
                    max_lines: None,
                    dark_mode: ctx.dark_mode,
                },
            )
            .ok()
            .flatten()
        } else {
            None
        };

        let detected_language = hl_resp
            .as_ref()
            .and_then(|r| r.detected_language.clone())
            .or_else(|| {
                probe.extension.as_deref().and_then(|ext| {
                    if matches!(ext, "txt" | "text" | "plain" | "plaintext") {
                        None
                    } else {
                        Some(ext.to_string())
                    }
                })
            });
        let highlighted_lines = hl_resp.and_then(|r| (!r.lines.is_empty()).then_some(r.lines));

        let syntax_label = detected_language
            .clone()
            .unwrap_or_else(|| s.plain_text.to_string());
        let line_count = content.lines().count();

        let body = UiNode::VirtualText {
            id: "text-main".to_string(),
            content: content.clone(),
            language: detected_language.clone(),
            file_name: probe.file_name.clone(),
            highlighted_lines,
            show_line_numbers: true,
            allow_word_wrap: true,
            allow_minimap: true,
            highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
        };

        let mut view = PluginView::new("dev.glimpse.text", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Code);
        view.subtitle = Some(format!(
            "{syntax_label} · {} · {encoding}",
            format_bytes(probe.file_size)
        ));

        view.header_items.push(HeaderItem::Button {
            id: "wrap".to_string(),
            icon: Some(IconToken::TextWrap),
            label: None,
            tooltip: Some(s.wrap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::host(HostEffect::ToggleWordWrap),
        });
        view.header_items.push(HeaderItem::Button {
            id: "minimap".to_string(),
            icon: Some(IconToken::Map),
            label: None,
            tooltip: Some(s.minimap_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::host(HostEffect::ToggleMinimap),
        });

        let mut lang_item = StatusItem::left("text-lang", syntax_label.clone());
        lang_item.priority = 10;
        let mut enc_item = StatusItem::left("text-enc", encoding.clone());
        enc_item.priority = 20;
        let mut lines_item = StatusItem::left("text-lines", format_line_count(locale, line_count));
        lines_item.priority = 30;
        view.status_items.push(lang_item);
        view.status_items.push(enc_item);
        view.status_items.push(lines_item);

        if truncated {
            let mut trunc_item = StatusItem::left(
                "text-trunc",
                format_truncated_limit(locale, self.max_bytes as u64),
            );
            trunc_item.tone = UiTone::Warning;
            trunc_item.priority = 40;
            view.status_items.push(trunc_item);
        }

        view.inspector_sections.push(InspectorSection {
            id: "text-details".to_string(),
            title: s.inspector_title.to_string(),
            priority: 20,
            fields: vec![
                InspectorField::kv(s.prop_language, syntax_label),
                InspectorField::kv(s.prop_encoding, encoding),
                InspectorField::kv(s.prop_lines, line_count.to_string()),
                InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
            ],
        });

        view.default_copy = Some(DefaultCopy::Text {
            text: content,
            toast: None,
        });

        Ok(view)
    }
}

impl Default for TextDecoder {
    fn default() -> Self {
        Self::new(2 * 1024 * 1024)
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

        let view = decoder
            .open(
                &probe,
                &RenderContext::default(),
                &HostBridge::noop(),
                &CancelToken::new(),
            )
            .unwrap();
        match view.body {
            UiNode::VirtualText { content, .. } => assert_eq!(content, original),
            other => panic!("expected VirtualText body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_utf8_when_bounded_truncation_splits_multibyte_char() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-utf8-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cjk.json");
        fs::write(&path, "你好世界测试中文内容").unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = TextDecoder::new(10)
            .open(
                &probe,
                &RenderContext::default(),
                &HostBridge::noop(),
                &CancelToken::new(),
            )
            .unwrap();
        match view.body {
            UiNode::VirtualText { content, .. } => {
                assert_eq!(content, "你好世");
            }
            other => panic!("expected VirtualText body, got {other:?}"),
        }
        assert!(view.subtitle.as_deref().unwrap_or("").contains("UTF-8"));
        assert!(view.status_items.iter().any(|s| s.id == "text-trunc"));

        let _ = fs::remove_dir_all(&dir);
    }
}
