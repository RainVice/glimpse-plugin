mod detect;
mod lexers;

use detect::{resolve_tier1_explicit, resolve_tier2_first_line, resolve_tier3_heuristic};
use lexers::highlight_special;

use std::sync::OnceLock;

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    CancelToken, DetectLanguageRequest, DetectLanguageResponse, HighlightRequest,
    HighlightResponse, HostBridge, PluginRequest, PluginResponse, StyledSpan, cap,
};
use two_face::{
    re_exports::syntect::{
        easy::HighlightLines,
        highlighting::{Style, Theme},
        parsing::{SyntaxReference, SyntaxSet},
        util::LinesWithEndings,
    },
    theme::EmbeddedThemeName,
};

pub const DEFAULT_MAX_HIGHLIGHT_LINES: usize = 2000;
/// Maximum byte length of a single line passed into regex-based syntax highlighters.
/// Oversized lines (e.g. minified 2 MiB JSON/JS bundles) emit an empty span list so the viewer
/// falls back to zero-copy 2D virtual scrolling and requests highlighted viewport slices on demand.
pub const MAX_HIGHLIGHT_LINE_BYTES: usize = 8 * 1024;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static LIGHT_HIGHLIGHT_THEME: OnceLock<Theme> = OnceLock::new();
static DARK_HIGHLIGHT_THEME: OnceLock<Theme> = OnceLock::new();

pub(crate) fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(two_face::syntax::extra_newlines)
}

fn highlight_theme(dark_mode: bool) -> &'static Theme {
    if dark_mode {
        DARK_HIGHLIGHT_THEME.get_or_init(|| {
            let themes = two_face::theme::extra();
            themes[EmbeddedThemeName::OneHalfDark].clone()
        })
    } else {
        LIGHT_HIGHLIGHT_THEME.get_or_init(|| {
            let themes = two_face::theme::extra();
            themes[EmbeddedThemeName::InspiredGithub].clone()
        })
    }
}

/// Output of 3-tier syntax detection and highlighting.
#[derive(Debug, Clone)]
pub struct HighlightOutput {
    /// Highlighted spans per line (`None` when content is plain prose with no confident syntax match).
    pub lines: Option<Vec<Vec<StyledSpan>>>,
    /// Human-readable detected language name (e.g. `"Bash"`, `"Rust"`, `"Bash (auto)"`, `"JSON (auto)"`).
    pub language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpecialSyntax {
    PowerShell,
    InnoSetup,
    Log,
    Mermaid,
}

pub(crate) enum ResolvedSyntax {
    TwoFace {
        syntax: &'static SyntaxReference,
        label: String,
    },
    Special {
        kind: SpecialSyntax,
        label: String,
    },
}

fn resolve_syntax(
    content: &str,
    hint_ext_or_token: Option<&str>,
    file_name: &str,
) -> Option<ResolvedSyntax> {
    resolve_tier1_explicit(hint_ext_or_token, file_name)
        .or_else(|| resolve_tier2_first_line(content))
        .or_else(|| resolve_tier3_heuristic(content))
}

/// Detects the programming or markup language name via Glimpse's 3-tier pipeline.
pub fn detect_language(
    file_name: &str,
    language_hint: Option<&str>,
    sample: &str,
) -> Option<String> {
    resolve_syntax(sample, language_hint, file_name).map(|r| match r {
        ResolvedSyntax::TwoFace { label, .. } | ResolvedSyntax::Special { label, .. } => label,
    })
}

/// Highlights `content` using a 3-tier language detection pipeline (light theme).
pub fn highlight_auto(
    content: &str,
    hint_ext_or_token: Option<&str>,
    file_name: &str,
    max_lines: usize,
    cancel: &CancelToken,
) -> Result<HighlightOutput> {
    highlight_with_left_context(
        content,
        None,
        hint_ext_or_token,
        file_name,
        max_lines,
        false,
        cancel,
    )
}

/// Highlights `content`, optionally warming up tokenizer state with `left_context` for mid-line
/// horizontal viewport slices and stripping the prefix bytes from the resulting spans.
pub fn highlight_with_left_context(
    content: &str,
    left_context: Option<&str>,
    hint_ext_or_token: Option<&str>,
    file_name: &str,
    max_lines: usize,
    dark_mode: bool,
    cancel: &CancelToken,
) -> Result<HighlightOutput> {
    if content.is_empty() {
        return Ok(HighlightOutput {
            lines: None,
            language: None,
        });
    }

    let ctx = left_context.filter(|s| !s.is_empty() && !content.contains('\n'));
    let combined_owned;
    let (target_text, strip_prefix_len, line_cap) = if let Some(prefix) = ctx {
        combined_owned = format!("{prefix}{content}");
        (
            combined_owned.as_str(),
            prefix.len(),
            MAX_HIGHLIGHT_LINE_BYTES.saturating_add(prefix.len()),
        )
    } else {
        (content, 0, MAX_HIGHLIGHT_LINE_BYTES)
    };

    let Some(resolved) = resolve_syntax(target_text, hint_ext_or_token, file_name) else {
        return Ok(HighlightOutput {
            lines: None,
            language: None,
        });
    };

    let (mut lines, label) = match resolved {
        ResolvedSyntax::Special { kind, label } => {
            let lines = highlight_special(target_text, kind, max_lines, dark_mode, cancel)?;
            (lines, label)
        }
        ResolvedSyntax::TwoFace { syntax, label } => {
            let lines = highlight_with_two_face(
                target_text,
                syntax,
                max_lines,
                line_cap,
                dark_mode,
                cancel,
            )?;
            (lines, label)
        }
    };

    if strip_prefix_len > 0
        && let Some(first_line) = lines.first_mut()
    {
        *first_line = strip_prefix_bytes(std::mem::take(first_line), strip_prefix_len);
    }

    Ok(HighlightOutput {
        lines: Some(lines),
        language: Some(label),
    })
}

fn strip_prefix_bytes(spans: Vec<StyledSpan>, mut skip: usize) -> Vec<StyledSpan> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if skip == 0 {
            out.push(span);
            continue;
        }
        let len = span.text.len();
        if skip >= len {
            skip -= len;
            continue;
        }
        let mut cut = skip;
        while cut < len && !span.text.is_char_boundary(cut) {
            cut += 1;
        }
        if cut < len {
            out.push(StyledSpan {
                text: span.text[cut..].to_string(),
                rgb: span.rgb,
            });
        }
        skip = 0;
    }
    out
}

fn highlight_with_two_face(
    content: &str,
    syntax: &'static SyntaxReference,
    max_lines: usize,
    line_byte_cap: usize,
    dark_mode: bool,
    cancel: &CancelToken,
) -> Result<Vec<Vec<StyledSpan>>> {
    let ss = syntax_set();
    let theme = highlight_theme(dark_mode);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut lines = Vec::with_capacity(max_lines.min(256));

    for raw_line in LinesWithEndings::from(content).take(max_lines) {
        if cancel.is_cancelled() {
            bail!("syntax highlight cancelled");
        }
        if raw_line.len() > line_byte_cap {
            lines.push(Vec::new());
            continue;
        }
        let regions: Vec<(Style, &str)> =
            highlighter.highlight_line(raw_line, ss).unwrap_or_default();
        let mut line_spans = Vec::with_capacity(regions.len());
        for (style, text) in regions {
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            let fg = style.foreground;
            let rgb = ((fg.r as u32) << 16) | ((fg.g as u32) << 8) | (fg.b as u32);
            push_span(&mut line_spans, trimmed, rgb);
        }
        lines.push(line_spans);
    }

    Ok(lines)
}

pub(crate) fn push_span(spans: &mut Vec<StyledSpan>, text: &str, rgb: u32) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.rgb == rgb
    {
        last.text.push_str(text);
        return;
    }
    spans.push(StyledSpan {
        text: text.to_string(),
        rgb,
    });
}

fn handle_request(req: PluginRequest, _host: &HostBridge<'_>) -> PluginResponse {
    match req {
        PluginRequest::InvokeCapability {
            capability,
            payload,
            context,
        } => match capability.as_str() {
            cap::TEXT_HIGHLIGHT => {
                let parsed: HighlightRequest = match serde_json::from_value(payload) {
                    Ok(v) => v,
                    Err(err) => {
                        return PluginResponse::Error {
                            message: format!("invalid text.highlight request: {err}"),
                        };
                    }
                };
                let max_lines = parsed
                    .max_lines
                    .unwrap_or(DEFAULT_MAX_HIGHLIGHT_LINES)
                    .clamp(1, 20_000);
                let dark_mode = parsed.dark_mode || context.dark_mode;
                let cancel = CancelToken::new();
                match highlight_with_left_context(
                    &parsed.content,
                    parsed.left_context.as_deref(),
                    parsed.language_hint.as_deref(),
                    &parsed.file_name,
                    max_lines,
                    dark_mode,
                    &cancel,
                ) {
                    Ok(out) => {
                        let resp = HighlightResponse {
                            detected_language: out.language,
                            lines: out.lines.unwrap_or_default(),
                        };
                        match serde_json::to_value(resp) {
                            Ok(val) => PluginResponse::Capability { payload: val },
                            Err(err) => PluginResponse::Error {
                                message: err.to_string(),
                            },
                        }
                    }
                    Err(err) => PluginResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            cap::TEXT_DETECT_LANGUAGE => {
                let parsed: DetectLanguageRequest = match serde_json::from_value(payload) {
                    Ok(v) => v,
                    Err(err) => {
                        return PluginResponse::Error {
                            message: format!("invalid text.detect_language request: {err}"),
                        };
                    }
                };
                let language = detect_language(
                    &parsed.file_name,
                    parsed.language_hint.as_deref(),
                    &parsed.sample,
                );
                let resp = DetectLanguageResponse { language };
                match serde_json::to_value(resp) {
                    Ok(val) => PluginResponse::Capability { payload: val },
                    Err(err) => PluginResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            other => PluginResponse::Error {
                message: format!("dev.glimpse.highlight does not provide capability `{other}`"),
            },
        },
        _ => PluginResponse::Error {
            message: "dev.glimpse.highlight only serves capability requests".to_string(),
        },
    }
}

glimpse_plugin_sdk::export_native_plugin!(handle_request);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexers::{DARK_PALETTE, LIGHT_PALETTE};

    #[test]
    fn highlights_bash_toml_typescript_and_powershell_via_two_face_and_fallback() {
        let cancel = CancelToken::new();

        let bash = highlight_auto(
            "export FOO=\"bar\"\necho \"Hello $FOO\"\nif [ -f test.txt ]; then\n  ls -la\nfi\n",
            Some("bash"),
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(bash.language.as_deref(), Some("Bash"));
        assert!(bash.lines.as_ref().is_some_and(|l| l.len() >= 4));

        let toml = highlight_auto(
            "[package]\nname = \"glimpse\"\n",
            Some("toml"),
            "Cargo.toml",
            100,
            &cancel,
        )
        .unwrap();
        assert!(toml.lines.is_some());

        let ts = highlight_auto(
            "const n: number = 42;\n",
            Some("ts"),
            "app.ts",
            100,
            &cancel,
        )
        .unwrap();
        assert!(ts.lines.is_some());

        let ps = highlight_auto(
            "Get-ChildItem -Path $env:TEMP\n",
            Some("ps1"),
            "run.ps1",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(ps.language.as_deref(), Some("PowerShell"));
        assert!(ps.lines.is_some());
    }

    #[test]
    fn switches_between_inspired_github_light_and_one_half_dark_themes() {
        let cancel = CancelToken::new();
        let src = "fn main() { let count = 42; println!(\"hi\"); }\n";
        let light =
            highlight_with_left_context(src, None, Some("rs"), "main.rs", 20, false, &cancel)
                .unwrap();
        let dark = highlight_with_left_context(src, None, Some("rs"), "main.rs", 20, true, &cancel)
            .unwrap();
        let l_line = &light.lines.unwrap()[0];
        let d_line = &dark.lines.unwrap()[0];
        assert_ne!(
            l_line.iter().map(|s| s.rgb).collect::<Vec<_>>(),
            d_line.iter().map(|s| s.rgb).collect::<Vec<_>>(),
            "OneHalfDark must produce distinct colors from InspiredGithub"
        );
        // Dark mode average foreground luminance must be significantly higher than light mode.
        let avg_luma = |spans: &[StyledSpan]| -> f64 {
            let sum: f64 = spans
                .iter()
                .map(|s| {
                    let r = ((s.rgb >> 16) & 0xFF) as f64;
                    let g = ((s.rgb >> 8) & 0xFF) as f64;
                    let b = (s.rgb & 0xFF) as f64;
                    0.299 * r + 0.587 * g + 0.114 * b
                })
                .sum();
            sum / spans.len().max(1) as f64
        };
        assert!(
            avg_luma(d_line) > avg_luma(l_line) + 40.0,
            "expected OneHalfDark tokens to be noticeably brighter on dark surfaces"
        );
    }

    #[test]
    fn auto_detects_shebang_and_unlabeled_snippets_in_txt_or_fences() {
        let cancel = CancelToken::new();

        let shebang = highlight_auto(
            "#!/usr/bin/env bash\nset -euo pipefail\necho \"hi\"\n",
            Some("txt"),
            "notes.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(shebang.language.as_deref(), Some("Bash"));
        assert!(shebang.lines.is_some());

        let unlabeled_bash = highlight_auto(
            "export RUST_LOG=info\ncargo build --release\ngit status && echo \"done\"\n",
            None,
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(unlabeled_bash.language.as_deref(), Some("Bash (auto)"));
        assert!(unlabeled_bash.lines.is_some());

        let json_txt = highlight_auto(
            "{\n  \"name\": \"glimpse\",\n  \"fast\": true\n}\n",
            Some("txt"),
            "payload.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(json_txt.language.as_deref(), Some("JSON (auto)"));
        assert!(json_txt.lines.is_some());

        let prose = highlight_auto(
            "Hello world!\n这是一段普通笔记，用来记录今天的待办事项。\n记得买牛奶。\n",
            Some("txt"),
            "notes.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert!(prose.language.is_none());
        assert!(prose.lines.is_none());
    }

    #[test]
    fn highlights_mermaid_source() {
        let cancel = CancelToken::new();
        let mmd = highlight_auto(
            "flowchart LR\n  %% comment\n  A[Start] --> B[End]\n",
            Some("mermaid"),
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(mmd.language.as_deref(), Some("Mermaid"));
        let lines = mmd.lines.unwrap();
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0]
                .iter()
                .any(|s| s.text == "flowchart" && s.rgb == LIGHT_PALETTE.keyword)
        );
        assert!(lines[1].iter().any(|s| s.rgb == LIGHT_PALETTE.comment));
        assert!(
            lines[2]
                .iter()
                .any(|s| s.text == "-->" && s.rgb == LIGHT_PALETTE.var)
        );

        let dark_mmd = highlight_with_left_context(
            "flowchart LR\n  %% comment\n  A[Start] --> B[End]\n",
            None,
            Some("mermaid"),
            "",
            100,
            true,
            &cancel,
        )
        .unwrap();
        let d_lines = dark_mmd.lines.unwrap();
        assert!(
            d_lines[0]
                .iter()
                .any(|s| s.text == "flowchart" && s.rgb == DARK_PALETTE.keyword)
        );
    }

    #[test]
    fn highlights_mid_line_slice_using_left_context_and_strips_prefix() {
        let cancel = CancelToken::new();
        let left_ctx = r#"{"description":"hello "#;
        let slice = r#"world","count":42}"#;
        let out = highlight_with_left_context(
            slice,
            Some(left_ctx),
            Some("json"),
            "minified.json",
            4,
            false,
            &cancel,
        )
        .unwrap();
        let lines = out.lines.expect("expected highlighted slice");
        assert_eq!(lines.len(), 1);
        let joined: String = lines[0].iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, slice);
        // Should have multiple distinct syntax token colors (string vs punctuation vs number).
        assert!(lines[0].len() >= 3);
    }

    #[test]
    fn skips_tokenizing_oversized_minified_lines_without_hanging() {
        let cancel = CancelToken::new();
        let minified = format!(
            "[{}]",
            r#"{"id":1,"name":"glimpse","tags":["fast","vector"]},"#.repeat(10_000)
        );
        assert!(minified.len() > 500_000);
        let started = std::time::Instant::now();
        let out = highlight_auto(&minified, Some("json"), "big.min.json", 2000, &cancel).unwrap();
        assert!(
            started.elapsed().as_millis() < 500,
            "minified JSON took too long: {:?}",
            started.elapsed()
        );
        assert_eq!(out.language.as_deref(), Some("JSON"));
        let lines = out.lines.expect("should return per-line vector");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].is_empty());
    }

    #[test]
    fn resolves_auto_and_shebang_tagged_hints_and_expanded_tier3_languages() {
        let cancel = CancelToken::new();

        // Viewport highlight slices pass back `language = "JSON (auto)"` / `"PowerShell (shebang)"`.
        let slice_json = highlight_with_left_context(
            r#""key": 42}"#,
            Some(r#"{"a": 1, "#),
            Some("JSON (auto)"),
            "payload.txt",
            4,
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(slice_json.language.as_deref(), Some("JSON"));
        assert!(slice_json.lines.is_some_and(|l| !l[0].is_empty()));

        let slice_ps = highlight_with_left_context(
            "Write-Host $env:TEMP\n",
            None,
            Some("PowerShell (shebang)"),
            "script.txt",
            4,
            true,
            &cancel,
        )
        .unwrap();
        assert_eq!(slice_ps.language.as_deref(), Some("PowerShell"));
        assert!(slice_ps.lines.is_some_and(|l| !l[0].is_empty()));

        // Tier 3 auto-detection for `.txt` & unknown extensions across newly added languages
        assert_eq!(
            detect_language("items.txt", Some("txt"), r#"["alpha", "beta", 42]"#).as_deref(),
            Some("JSON (auto)")
        );
        assert_eq!(
            detect_language(
                "Main.txt",
                Some("txt"),
                "import java.util.List;\npublic class Main {\n  public static void main(String[] args) {}\n}\n"
            )
            .as_deref(),
            Some("Java (auto)")
        );
        assert_eq!(
            detect_language("run.txt", Some("txt"), "@echo off\nsetlocal\ngoto :eof\n").as_deref(),
            Some("Batch (auto)")
        );
        assert_eq!(
            detect_language("index.txt", Some("txt"), "<?php\necho 'hi';\n").as_deref(),
            Some("PHP")
        );
        assert_eq!(
            detect_language("index.txt", Some("txt"), "// comment\n<?php\necho 'hi';\n").as_deref(),
            Some("PHP (auto)")
        );

        // Long comment header (>45 lines) must not hide actual Rust code below it.
        let mut long_header = String::new();
        for i in 0..50 {
            long_header.push_str(&format!("// License line {i}\n"));
        }
        long_header.push_str("pub fn real_code() {\n    println!(\"detected\");\n}\n");
        assert_eq!(
            detect_language("snippet.txt", Some("txt"), &long_header).as_deref(),
            Some("Rust (auto)")
        );
    }
}
