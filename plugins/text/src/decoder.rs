use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, common_str,
    io::{decode_text_auto, trim_incomplete_utf8_tail},
    locale_of, tr,
    ui::kv_section,
};
use glimpse_plugin_sdk::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, HeaderItem, HighlightRequest,
    HighlightResponse, HostBridge, HostEffect, IconToken, Locale, PluginView, RenderContext,
    StatusItem, StyledSpan, UiNode, UiTone, cap, format_bytes,
};
use memmap2::Mmap;

fn format_line_count(locale: Locale, lines: usize) -> String {
    match locale {
        Locale::ZhCn | Locale::ZhTw | Locale::Ja => format!("{lines} 行"),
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
        let locale = locale_of(ctx);
        let (raw, truncated) = read_bounded_bytes(probe, self.max_bytes, cancel)?;
        let (content, encoding) = decode_text_auto(&raw);

        let is_diff = matches!(probe.extension.as_deref(), Some("diff" | "patch"));
        let (detected_language, highlighted_lines) = if is_diff && !content.is_empty() {
            (
                Some("Diff / Patch".to_string()),
                Some(highlight_diff_lines(&content, ctx.dark_mode)),
            )
        } else {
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
            let lang = hl_resp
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
            let lines = hl_resp.and_then(|r| (!r.lines.is_empty()).then_some(r.lines));
            (lang, lines)
        };

        let syntax_label = detected_language.clone().unwrap_or_else(|| {
            tr(locale, "纯文本", "純文字", "プレーンテキスト", "Plain Text").to_string()
        });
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
            highlight_capability: if is_diff {
                None
            } else {
                Some(cap::TEXT_HIGHLIGHT.to_string())
            },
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
            custom_svg: None,
            label: None,
            tooltip: Some(
                tr(
                    locale,
                    "切换自动换行 (Alt+Z)",
                    "切換自動換行 (Alt+Z)",
                    "折り返し切替 (Alt+Z)",
                    "Toggle Word Wrap (Alt+Z)",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::ToggleWordWrap),
        });
        view.header_items.push(HeaderItem::Button {
            id: "minimap".to_string(),
            icon: Some(IconToken::Map),
            custom_svg: None,
            label: None,
            tooltip: Some(
                tr(
                    locale,
                    "切换迷你地图",
                    "切換迷你地圖",
                    "ミニマップ切替",
                    "Toggle Minimap",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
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

        view.inspector_sections.push(kv_section(
            "text-details",
            tr(
                locale,
                "文本与代码",
                "文字與程式碼",
                "テキスト / コード",
                "Text & Code",
            ),
            20,
            vec![
                (tr(locale, "语言", "語言", "言語", "Language"), syntax_label),
                (common_str(locale, CommonKey::Encoding), encoding),
                (
                    tr(
                        locale,
                        "已加载行数",
                        "已載入行數",
                        "読み込み行数",
                        "Lines (loaded)",
                    ),
                    line_count.to_string(),
                ),
                (
                    common_str(locale, CommonKey::FileSize),
                    format_bytes(probe.file_size),
                ),
            ],
        ));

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

fn highlight_diff_lines(content: &str, dark_mode: bool) -> Vec<Vec<StyledSpan>> {
    let (add_rgb, del_rgb, hunk_rgb, meta_rgb, plain_rgb) = if dark_mode {
        (
            0x6EE7B7u32,
            0xFCA5A5u32,
            0x93C5FDu32,
            0xA1A1AAu32,
            0xE4E4E7u32,
        )
    } else {
        (
            0x15803Du32,
            0xB91C1Cu32,
            0x1D4ED8u32,
            0x64748Bu32,
            0x1F2329u32,
        )
    };
    content
        .lines()
        .take(20_000)
        .map(|line| {
            let rgb = if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff ")
                || line.starts_with("index ")
            {
                meta_rgb
            } else if line.starts_with("@@") {
                hunk_rgb
            } else if line.starts_with('+') {
                add_rgb
            } else if line.starts_with('-') {
                del_rgb
            } else {
                plain_rgb
            };
            vec![StyledSpan {
                text: line.to_string(),
                rgb,
            }]
        })
        .collect()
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

    if probe.file_size >= 64 * 1024
        && let Ok(mmap) = unsafe { Mmap::map(&file) }
    {
        let end = mmap.len().min(to_read);
        let slice = if truncated {
            trim_incomplete_utf8_tail(&mmap[..end])
        } else {
            &mmap[..end]
        };
        return Ok((slice.to_vec(), truncated));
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
        let keep = trim_incomplete_utf8_tail(&raw).len();
        raw.truncate(keep);
    }
    Ok((raw, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn highlights_unified_diff_lines_with_semantic_colors() {
        let dir = std::env::temp_dir().join(format!("glimpse-diff-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("change.diff");
        fs::write(&path, "@@ -1,2 +1,2 @@\n-old line\n+new line\n context\n").unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = TextDecoder::default()
            .open(
                &probe,
                &RenderContext::default(),
                &HostBridge::noop(),
                &CancelToken::new(),
            )
            .unwrap();
        match &view.body {
            UiNode::VirtualText {
                highlighted_lines: Some(lines),
                ..
            } => {
                assert_eq!(lines.len(), 4);
                assert_eq!(lines[0][0].rgb, 0x1D4ED8);
                assert_eq!(lines[1][0].rgb, 0xB91C1C);
                assert_eq!(lines[2][0].rgb, 0x15803D);
            }
            other => panic!("expected highlighted VirtualText, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
