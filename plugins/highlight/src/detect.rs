use two_face::re_exports::syntect::parsing::SyntaxReference;

use crate::{ResolvedSyntax, SpecialSyntax, syntax_set};

fn friendly_syntax_name(name: &str) -> String {
    match name {
        "Bourne Again Shell (bash)" | "Shell-Unix-Generic" => "Bash".to_string(),
        "JavaScript (Babel)" => "JavaScript".to_string(),
        "C++" => "C++".to_string(),
        other => other.to_string(),
    }
}

fn is_plain_text_syntax(syntax: &SyntaxReference) -> bool {
    syntax.name.eq_ignore_ascii_case("Plain Text")
}

fn strip_auto_tag(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_tag = trimmed
        .split_once(" (")
        .map(|(head, _)| head.trim())
        .unwrap_or(trimmed);
    without_tag.trim_start_matches('.')
}

fn normalize_token(raw: &str) -> &str {
    let token = strip_auto_tag(raw);
    match token.to_ascii_lowercase().as_str() {
        // Shell family — ensure bash/sh/zsh/shell/console/shellsession ALWAYS resolve crisply!
        "sh" | "bash" | "zsh" | "ksh" | "ash" | "shell" | "shellscript" | "shell-script"
        | "console" | "shellsession" | "terminal" => "sh",
        "js" | "javascript" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "ts" | "typescript" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "py" | "python" | "python3" | "pyi" => "py",
        "rs" | "rust" => "rs",
        "rb" | "ruby" => "rb",
        "cs" | "csharp" | "c#" => "cs",
        "cpp" | "c++" | "cxx" | "cc" | "hpp" | "hxx" => "cpp",
        "yml" | "yaml" => "yaml",
        "jsonl" | "ndjson" | "jsonlines" | "jsonc" | "json5" => "json",
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => "md",
        "htm" | "xhtml" => "html",
        "xaml" | "csproj" | "plist" | "svg" => "xml",
        "docker" | "dockerfile" => "Dockerfile",
        "make" | "makefile" => "Makefile",
        "dosini" | "cfg" | "conf" | "cnf" | "env" | "dotenv" | "editorconfig" | "gitconfig"
        | "npmrc" | "properties" | "service" | "socket" | "timer" | "desktop" | "inf" | "reg" => {
            "ini"
        }
        "batch" | "cmd" | "bat" => "bat",
        "patch" | "diff" => "diff",
        "gql" => "graphql",
        "tf" => "hcl",
        "kts" | "gradle" => "kt",
        _ => token,
    }
}

pub(crate) fn resolve_tier1_explicit(
    hint_ext_or_token: Option<&str>,
    file_name: &str,
) -> Option<ResolvedSyntax> {
    let lower_name = file_name.to_ascii_lowercase();
    let raw_hint = hint_ext_or_token
        .map(strip_auto_tag)
        .filter(|s| !s.is_empty());

    // Skip explicit `.txt` / `"text"` / `"plaintext"` so Tier 2/3 can auto-detect embedded code!
    if let Some(h) = raw_hint
        && matches!(
            h.to_ascii_lowercase().as_str(),
            "txt" | "text" | "plain" | "plaintext"
        )
    {
        return None;
    }

    // Specialized zero-regex lexers: return immediately WITHOUT deserializing the 200-grammar
    // two-face SyntaxSet (~40–60 ms & ~18 MiB saved on .log/.ps1/.iss/.mmd).
    if let Some(h) = raw_hint {
        match h.to_ascii_lowercase().as_str() {
            "ps1" | "psm1" | "psd1" | "powershell" | "pwsh" | "ps" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::PowerShell,
                    label: "PowerShell".to_string(),
                });
            }
            "iss" | "innosetup" | "inno setup" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::InnoSetup,
                    label: "Inno Setup".to_string(),
                });
            }
            "log" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Log,
                    label: "Log".to_string(),
                });
            }
            "mermaid" | "mmd" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Mermaid,
                    label: "Mermaid".to_string(),
                });
            }
            _ => {}
        }
    }

    // Also match SpecialSyntax extensions from filename directly before touching SyntaxSet.
    if let Some((_, ext)) = lower_name.rsplit_once('.') {
        match ext {
            "ps1" | "psm1" | "psd1" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::PowerShell,
                    label: "PowerShell".to_string(),
                });
            }
            "iss" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::InnoSetup,
                    label: "Inno Setup".to_string(),
                });
            }
            "log" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Log,
                    label: "Log".to_string(),
                });
            }
            "mmd" | "mermaid" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Mermaid,
                    label: "Mermaid".to_string(),
                });
            }
            _ => {}
        }
    }

    let ss = syntax_set();

    // Exact well-known filenames (Dockerfile, Makefile, .bashrc, Cargo.lock, .env, etc.)
    if !lower_name.is_empty() {
        if (lower_name == "dockerfile" || lower_name.starts_with("dockerfile."))
            && let Some(syn) = ss
                .find_syntax_by_name("Dockerfile")
                .or_else(|| ss.find_syntax_by_token("Dockerfile"))
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Dockerfile".to_string(),
            });
        }
        if matches!(
            lower_name.as_str(),
            "cargo.lock" | "poetry.lock" | "pipfile"
        ) && let Some(syn) = ss.find_syntax_by_extension("toml")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "TOML".to_string(),
            });
        }
        if matches!(
            lower_name.as_str(),
            ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".bash_aliases" | "gradlew"
        ) && let Some(syn) = ss.find_syntax_by_extension("sh")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Bash".to_string(),
            });
        }
        if (lower_name == ".env" || lower_name.starts_with(".env."))
            && let Some(syn) = ss.find_syntax_by_extension("ini")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Dotenv".to_string(),
            });
        }
        if !lower_name.ends_with(".txt")
            && let Ok(Some(syn)) = ss.find_syntax_for_file(file_name)
            && !is_plain_text_syntax(syn)
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: friendly_syntax_name(&syn.name),
            });
        }
    }

    // Lookup by normalized extension or token across two-face's 200+ bundled syntaxes.
    if let Some(h) = raw_hint {
        let norm = normalize_token(h);
        let found = ss
            .find_syntax_by_extension(norm)
            .or_else(|| ss.find_syntax_by_token(norm))
            .or_else(|| ss.find_syntax_by_extension(h))
            .or_else(|| ss.find_syntax_by_token(h));
        if let Some(syn) = found
            && !is_plain_text_syntax(syn)
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: friendly_syntax_name(&syn.name),
            });
        }
    }

    None
}

pub(crate) fn resolve_tier2_first_line(content: &str) -> Option<ResolvedSyntax> {
    let first_line = content.lines().next()?.trim_start_matches('\u{FEFF}');
    if first_line.is_empty() {
        return None;
    }

    let lower = first_line.to_ascii_lowercase();
    if lower.starts_with("#!") && (lower.contains("pwsh") || lower.contains("powershell")) {
        return Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::PowerShell,
            label: "PowerShell (shebang)".to_string(),
        });
    }

    let ss = syntax_set();
    if let Some(syn) = ss.find_syntax_by_first_line(first_line)
        && !is_plain_text_syntax(syn)
    {
        return Some(ResolvedSyntax::TwoFace {
            syntax: syn,
            label: friendly_syntax_name(&syn.name),
        });
    }

    None
}

fn is_pure_comment_line(line: &str) -> bool {
    line.starts_with("//")
        || line.starts_with("/*")
        || line.starts_with('*')
        || line.starts_with("*/")
        || line.starts_with("<!--")
}

pub(crate) fn resolve_tier3_heuristic(content: &str) -> Option<ResolvedSyntax> {
    let sample_end = content
        .char_indices()
        .take_while(|(i, _)| *i < 16_384)
        .last()
        .map(|(i, ch)| i + ch.len_utf8())
        .unwrap_or(0);
    let sample = &content[..sample_end];

    let all_non_empty: Vec<&str> = sample
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(120)
        .collect();
    if all_non_empty.is_empty() {
        return None;
    }

    // Prefer up to 80 code-bearing lines (skipping long copyright/license comment headers).
    let non_comment: Vec<&str> = all_non_empty
        .iter()
        .copied()
        .filter(|l| !is_pure_comment_line(l))
        .take(80)
        .collect();
    let lines: Vec<&str> = if non_comment.is_empty() {
        all_non_empty.into_iter().take(80).collect()
    } else {
        non_comment
    };

    let first = lines[0].trim_start_matches('\u{FEFF}');
    let trimmed_full = sample.trim_start_matches('\u{FEFF}').trim();

    // 1. Mermaid diagram header
    if looks_like_mermaid(content) {
        return Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::Mermaid,
            label: "Mermaid (auto)".to_string(),
        });
    }

    // 2. PHP tag
    if lines.iter().any(|l| l.starts_with("<?php")) {
        return resolve_two_face_auto("php", "PHP");
    }

    // 3. Diff / unified patch
    if lines.iter().any(|l| l.starts_with("diff --git "))
        || (lines.iter().any(|l| l.starts_with("--- "))
            && lines.iter().any(|l| l.starts_with("+++ "))
            && lines.iter().any(|l| l.starts_with("@@ ")))
    {
        return resolve_two_face_auto("diff", "Diff");
    }

    // 4. JSON object / array (exact parse for bounded payloads + streaming prefix check for large/truncated files)
    if (first.starts_with('{') || first.starts_with('['))
        && ((trimmed_full.len() <= 16_384
            && serde_json::from_str::<serde_json::Value>(trimmed_full)
                .is_ok_and(|v| v.is_object() || v.is_array()))
            || (sample.contains("\":")
                && (sample.trim_end().ends_with('}')
                    || sample.trim_end().ends_with(']')
                    || lines.len() >= 2
                    || sample.len() >= 128)))
    {
        return resolve_two_face_auto("json", "JSON");
    }

    // 5. HTML / XML
    let lower_sample = sample.to_ascii_lowercase();
    if lower_sample.contains("<!doctype html")
        || lower_sample.contains("<html")
        || (lower_sample.contains("<head>") && lower_sample.contains("<body>"))
        || (lower_sample.contains("<div") && lower_sample.contains("</div>"))
    {
        return resolve_two_face_auto("html", "HTML");
    }
    if first.starts_with("<?xml")
        || (first.starts_with('<') && first.ends_with('>') && sample.contains("</"))
    {
        return resolve_two_face_auto("xml", "XML");
    }

    // 6. Dockerfile
    if lines.iter().any(|l| l.starts_with("FROM "))
        && lines.iter().any(|l| {
            l.starts_with("RUN ")
                || l.starts_with("COPY ")
                || l.starts_with("WORKDIR ")
                || l.starts_with("CMD ")
                || l.starts_with("ENTRYPOINT ")
        })
    {
        return resolve_two_face_auto("Dockerfile", "Dockerfile");
    }

    // 7. Score-based detection across common languages
    let mut score_bash = 0i32;
    let mut score_bat = 0i32;
    let mut score_ps = 0i32;
    let mut score_sql = 0i32;
    let mut score_rust = 0i32;
    let mut score_py = 0i32;
    let mut score_ts = 0i32;
    let mut score_js = 0i32;
    let mut score_go = 0i32;
    let mut score_cpp = 0i32;
    let mut score_java = 0i32;
    let mut score_cs = 0i32;
    let mut score_css = 0i32;
    let mut score_rb = 0i32;
    let mut score_lua = 0i32;
    let mut score_md = 0i32;
    let mut score_toml = 0i32;
    let mut score_yaml = 0i32;
    let mut score_ini = 0i32;
    let mut score_log = 0i32;

    for &line in &lines {
        let low = line.to_ascii_lowercase();

        // Bash / POSIX shell
        if line.starts_with("export ")
            || line.starts_with("set -")
            || line.starts_with("if [")
            || line.starts_with("if [[")
            || line.starts_with("echo ")
            || line.starts_with("mkdir ")
            || line.starts_with("chmod ")
            || line.starts_with("curl ")
            || line.starts_with("sudo ")
            || line.starts_with("apt-get ")
            || line.starts_with("cargo ")
            || line.starts_with("git ")
            || line.starts_with("docker ")
            || line.starts_with("npm ")
            || line.starts_with("pnpm ")
            || line.starts_with("cd ")
            || line.starts_with("rm -")
            || line.starts_with("cp ")
            || line.starts_with("mv ")
            || line.starts_with("grep ")
            || line.starts_with("sed ")
            || line.starts_with("awk ")
            || line == "fi"
            || line == "done"
            || line == "then"
            || line.ends_with("; then")
            || line.ends_with("; do")
        {
            score_bash += 2;
        }
        if line.contains("$(")
            || line.contains("${")
            || line.contains(" | ")
            || line.contains(" && ")
        {
            score_bash += 1;
        }

        // Windows Batch / CMD
        if low == "@echo off"
            || low.starts_with("@echo ")
            || low.starts_with("setlocal")
            || low.starts_with("endlocal")
            || low.starts_with("goto :")
            || low.starts_with("set /p ")
            || low.starts_with("set /a ")
            || low.starts_with("rem ")
            || (low.starts_with("if exist ") && low.contains('('))
        {
            score_bat += 3;
        }

        // PowerShell
        if low.contains("write-host")
            || low.contains("get-childitem")
            || low.contains("new-item")
            || low.contains("copy-item")
            || low.contains("set-location")
            || low.contains("invoke-webrequest")
            || low.contains("$env:")
            || low.contains("param(")
        {
            score_ps += 3;
        }

        // SQL
        if (low.starts_with("select ")
            && (low.contains(" from ")
                || lines
                    .iter()
                    .any(|x| x.to_ascii_lowercase().starts_with("from "))))
            || low.starts_with("create table ")
            || low.starts_with("insert into ")
            || low.starts_with("alter table ")
            || low.starts_with("delete from ")
            || low.starts_with("drop table ")
            || low.starts_with("update ")
        {
            score_sql += 3;
        }

        // Rust
        if line.starts_with("fn ")
            || line.starts_with("pub fn ")
            || line.starts_with("pub struct ")
            || line.starts_with("struct ")
            || line.starts_with("impl ")
            || line.starts_with("use std::")
            || line.starts_with("#[derive(")
            || line.contains("let mut ")
            || line.contains("println!(")
        {
            score_rust += 3;
        }

        // Python
        if (line.starts_with("def ") && line.ends_with(':'))
            || (line.starts_with("class ") && line.ends_with(':'))
            || (line.starts_with("from ") && line.contains(" import "))
            || (line.starts_with("import ") && !line.contains('{') && !line.ends_with(';'))
            || line.starts_with("elif ")
            || line.starts_with("if __name__ ==")
        {
            score_py += 3;
        }

        // TypeScript / JavaScript
        if line.starts_with("interface ")
            || (line.starts_with("type ") && line.contains(" = "))
            || line.contains(": string")
            || line.contains(": number")
            || line.contains(": boolean")
        {
            score_ts += 3;
        }
        if line.starts_with("const ")
            || line.starts_with("let ") && line.ends_with(';')
            || line.starts_with("export default ")
            || line.starts_with("export function ")
            || line.starts_with("function ")
            || line.starts_with("import {")
            || line.contains("console.log(")
            || line.contains(" => {")
            || line.contains("document.querySelector")
        {
            score_js += if line.contains("console.log(") || line.starts_with("export function ") {
                3
            } else {
                2
            };
            score_ts += 1;
        }

        // Go
        if line.starts_with("package ")
            || line.starts_with("func ")
            || line.contains("fmt.Println")
            || line.contains(" := ")
        {
            score_go += 3;
        }

        // C / C++
        if line.starts_with("#include <")
            || line.starts_with("#include \"")
            || line.contains("std::")
            || line.contains("int main(")
            || line.contains("printf(")
            || line.starts_with("#define ")
            || line.starts_with("typedef ")
        {
            score_cpp += 3;
        }

        // Java
        if line.starts_with("import java.")
            || line.starts_with("import javax.")
            || line.contains("public static void main(")
            || line.contains("System.out.println(")
            || (line.starts_with("public class ") && line.ends_with('{'))
        {
            score_java += 3;
        }

        // C#
        if line.starts_with("using System")
            || line.contains("Console.WriteLine(")
            || line.contains("public async Task")
            || (line.starts_with("namespace ") && (line.ends_with(';') || line.ends_with('{')))
        {
            score_cs += 3;
        }

        // CSS
        if line.starts_with("@media ")
            || line.starts_with("@keyframes ")
            || line.starts_with(":root {")
            || ((line.starts_with('.') || line.starts_with('#')) && line.ends_with('{'))
            || (line.ends_with(';')
                && (low.starts_with("display:")
                    || low.starts_with("color:")
                    || low.starts_with("background-color:")
                    || low.starts_with("font-size:")
                    || low.starts_with("padding:")
                    || low.starts_with("margin:")))
        {
            score_css += 2;
        }

        // Ruby
        if line.starts_with("require '")
            || line.starts_with("require \"")
            || line.starts_with("attr_accessor ")
            || line.starts_with("puts ")
            || (line.starts_with("def ") && !line.ends_with(':'))
        {
            score_rb += 2;
        }

        // Lua
        if line.starts_with("local function ")
            || (line.starts_with("local ") && line.contains(" = "))
            || line.starts_with("elseif ")
        {
            score_lua += 3;
        }

        // Markdown embedded in `.txt` / extensionless files
        if line.starts_with("```")
            || line.starts_with("## ")
            || line.starts_with("### ")
            || line.starts_with("- [ ] ")
            || line.starts_with("- [x] ")
        {
            score_md += 2;
        } else if line.starts_with("# ") && !line.starts_with("#!") {
            score_md += 1;
        }

        // TOML vs INI vs YAML
        if line.starts_with('[') && line.ends_with(']') && !line.contains(' ') {
            score_toml += 2;
            score_ini += 2;
        }
        if let Some((k, v)) = line.split_once(" = ")
            && !k.contains(' ')
            && (v.starts_with('"') || v.starts_with('[') || v == "true" || v == "false")
        {
            score_toml += 2;
        }
        if line.starts_with(';') {
            score_ini += 2;
        }
        if let Some((k, v)) = line.split_once(": ")
            && !k.is_empty()
            && !k.contains(' ')
            && !k.starts_with('"')
            && !v.ends_with(';')
            && !v.ends_with('{')
        {
            score_yaml += 1;
        }

        // Structured log lines
        if line.contains("[ERROR]")
            || line.contains("[WARN]")
            || line.contains("[INFO]")
            || line.contains("[DEBUG]")
            || (line.len() > 20
                && line.as_bytes().get(4) == Some(&b'-')
                && line.as_bytes().get(7) == Some(&b'-')
                && (line.contains(" INFO ") || line.contains(" WARN ") || line.contains(" ERROR ")))
        {
            score_log += 2;
        }
    }

    let candidates = [
        (score_rust, "rs", "Rust"),
        (score_py, "py", "Python"),
        (score_ts, "ts", "TypeScript"),
        (score_js, "js", "JavaScript"),
        (score_go, "go", "Go"),
        (score_cpp, "cpp", "C++"),
        (score_java, "java", "Java"),
        (score_cs, "cs", "C#"),
        (score_css, "css", "CSS"),
        (score_rb, "rb", "Ruby"),
        (score_lua, "lua", "Lua"),
        (score_sql, "sql", "SQL"),
        (score_bat, "bat", "Batch"),
        (score_ps, "__ps__", "PowerShell"),
        (score_bash, "sh", "Bash"),
        (score_toml, "toml", "TOML"),
        (score_ini, "ini", "INI"),
        (score_yaml, "yaml", "YAML"),
        (score_md, "md", "Markdown"),
        (score_log, "__log__", "Log"),
    ];

    let (best_score, ext, label) = candidates.into_iter().max_by_key(|(score, _, _)| *score)?;

    // Require strong confidence (>= 3, or >= 4 for YAML/Markdown/CSS to prevent prose false positives)
    let threshold = match ext {
        "yaml" | "md" | "css" => 4,
        _ => 3,
    };
    if best_score < threshold {
        return None;
    }

    match ext {
        "__ps__" => Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::PowerShell,
            label: format!("{label} (auto)"),
        }),
        "__log__" => Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::Log,
            label: format!("{label} (auto)"),
        }),
        other => resolve_two_face_auto(other, label),
    }
}

fn resolve_two_face_auto(token: &str, label: &str) -> Option<ResolvedSyntax> {
    let ss = syntax_set();
    let syn = ss
        .find_syntax_by_extension(token)
        .or_else(|| ss.find_syntax_by_token(token))
        .or_else(|| ss.find_syntax_by_name(token))?;
    if is_plain_text_syntax(syn) {
        return None;
    }
    Some(ResolvedSyntax::TwoFace {
        syntax: syn,
        label: format!("{label} (auto)"),
    })
}

fn looks_like_mermaid(content: &str) -> bool {
    for raw_line in content.lines().take(24) {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}');
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        return lower.starts_with("flowchart ")
            || lower == "flowchart"
            || lower.starts_with("graph ")
            || lower == "sequencediagram"
            || lower.starts_with("sequencediagram ")
            || lower == "classdiagram"
            || lower.starts_with("classdiagram ")
            || lower == "statediagram"
            || lower.starts_with("statediagram-v2")
            || lower == "erdiagram"
            || lower == "gantt"
            || lower == "pie"
            || lower.starts_with("pie ")
            || lower == "mindmap"
            || lower == "gitgraph"
            || lower == "timeline"
            || lower == "journey"
            || lower.starts_with("quadrantchart")
            || lower.starts_with("requirementdiagram")
            || lower.starts_with("c4context")
            || lower.starts_with("xychart-beta")
            || lower.starts_with("block-beta")
            || lower.starts_with("sankey-beta")
            || lower.starts_with("packet-beta");
    }
    false
}
