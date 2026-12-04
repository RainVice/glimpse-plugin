use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use glimpse_core::{CancelToken, FileProbe, MarkdownBlock, PreviewBody};
use glimpse_plugin::{PluginHost, PluginRegistry};

fn plugin_lib_filename(name: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("glimpse_plugin_{name}.dll")
    } else if cfg!(target_os = "macos") {
        format!("libglimpse_plugin_{name}.dylib")
    } else {
        format!("libglimpse_plugin_{name}.so")
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn target_debug_dir() -> PathBuf {
    workspace_root().join("target").join("debug")
}

/// End-to-end native C-ABI v1 smoke test loading ALL compiled official plugin shared libraries
/// via `glimpse-plugin`'s real `PluginRegistry` + `PluginHost` (`libloading` + ABI version check).
#[test]
fn loads_and_executes_compiled_native_plugins_end_to_end() {
    let target_dir = target_debug_dir();
    let all_plugins = [
        "archive",
        "audio",
        "design",
        "folder",
        "font",
        "formatter",
        "html",
        "image",
        "markdown",
        "pdf",
        "table",
        "text",
    ];

    // If cdylib plugins haven't been built yet (e.g. `cargo test` run before `cargo build`),
    // skip cleanly without failing.
    for name in all_plugins {
        if !target_dir.join(plugin_lib_filename(name)).is_file() {
            return;
        }
    }

    let tmp = std::env::temp_dir().join(format!("glimpse-plugin-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let staged_plugins = tmp.join("plugins");
    let fixtures = tmp.join("fixtures");
    fs::create_dir_all(&staged_plugins).unwrap();
    fs::create_dir_all(fixtures.join("sub")).unwrap();

    for name in all_plugins {
        let plugin_dst = staged_plugins.join(format!("dev.glimpse.{name}"));
        fs::create_dir_all(&plugin_dst).unwrap();
        let src_manifest = workspace_root()
            .join("plugins")
            .join(name)
            .join("manifest.toml");
        fs::copy(&src_manifest, plugin_dst.join("manifest.toml")).unwrap();
        let lib_file = plugin_lib_filename(name);
        fs::copy(target_dir.join(&lib_file), plugin_dst.join(&lib_file)).unwrap();
    }

    let mut registry = PluginRegistry::new();
    let count = registry.scan_dir(&staged_plugins).unwrap();
    assert_eq!(count, all_plugins.len());

    let host = PluginHost::new();
    let cancel = CancelToken::new();

    // 1. Folder plugin
    let rs_path = fixtures.join("hello.rs");
    fs::write(&rs_path, "fn main() { println!(\"hi\"); }\n").unwrap();
    let folder_probe = FileProbe::from_path(&fixtures).unwrap();
    let folder_doc = registry
        .try_render_format(&host, &folder_probe, i32::MIN, &cancel)
        .expect("folder plugin should not error")
        .expect("folder plugin should decode directory");
    match folder_doc.body {
        PreviewBody::Folder {
            file_count: 1,
            dir_count: 1,
            entries,
            ..
        } => {
            assert!(entries.iter().all(|e| e.modified_epoch.is_some()));
        }
        other => panic!("expected Folder body with 1 dir and 1 file, got {other:?}"),
    }

    // 2. Text plugin + shared host highlighter (Rust + auto-detected Bash inside .txt!)
    let text_probe = FileProbe::from_path(&rs_path).unwrap();
    let mut text_doc = registry
        .try_render_format(&host, &text_probe, i32::MIN, &cancel)
        .expect("text plugin should not error")
        .expect("text plugin should decode .rs file");
    glimpse_highlight::enrich_document_highlights(&mut text_doc, &text_probe, &cancel);
    assert!(matches!(
        text_doc.body,
        PreviewBody::Text {
            highlighted_lines: Some(_),
            ..
        }
    ));

    let bash_txt = fixtures.join("deploy.txt");
    fs::write(
        &bash_txt,
        "#!/usr/bin/env bash\nset -euo pipefail\nexport APP=glimpse\necho \"$APP\"\n",
    )
    .unwrap();
    let bash_probe = FileProbe::from_path(&bash_txt).unwrap();
    let mut bash_doc = registry
        .try_render_format(&host, &bash_probe, i32::MIN, &cancel)
        .expect("text plugin should not error")
        .expect("text plugin should decode .txt");
    glimpse_highlight::enrich_document_highlights(&mut bash_doc, &bash_probe, &cancel);
    match bash_doc.body {
        PreviewBody::Text {
            language_hint,
            highlighted_lines,
            ..
        } => {
            assert_eq!(language_hint.as_deref(), Some("Bash"));
            assert!(highlighted_lines.is_some_and(|l| l.len() >= 4));
        }
        other => panic!("expected Text body, got {other:?}"),
    }

    // 3. Markdown plugin: verifies Mermaid SVG rendering + centralized host bash highlighting!
    let md_path = fixtures.join("doc.md");
    fs::write(
        &md_path,
        "# Hello\n\n```bash\necho \"hello\"\n```\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n",
    )
    .unwrap();
    let md_probe = FileProbe::from_path(&md_path).unwrap();
    let mut md_doc = registry
        .try_render_format(&host, &md_probe, i32::MIN, &cancel)
        .expect("markdown plugin should not error")
        .expect("markdown plugin should decode .md file");
    glimpse_highlight::enrich_document_highlights(&mut md_doc, &md_probe, &cancel);
    match md_doc.body {
        PreviewBody::Markdown {
            blocks,
            source_highlighted_lines,
            ..
        } => {
            assert!(source_highlighted_lines.is_some());
            assert!(blocks.iter().any(|b| matches!(
                b,
                MarkdownBlock::CodeBlock {
                    language: Some(lang),
                    highlighted_lines: Some(lines),
                    ..
                } if lang == "bash" && !lines.is_empty()
            )));
            assert!(blocks.iter().any(|b| matches!(
                b,
                MarkdownBlock::CodeBlock {
                    rendered_svg: Some(svg),
                    render_error: None,
                    ..
                } if svg.contains("<svg")
            )));
        }
        other => panic!("expected Markdown body, got {other:?}"),
    }

    // 4. HTML plugin + centralized host highlighting
    let html_path = fixtures.join("page.html");
    fs::write(
        &html_path,
        "<html><body><h1>Title</h1><p>Body</p></body></html>",
    )
    .unwrap();
    let html_probe = FileProbe::from_path(&html_path).unwrap();
    let mut html_doc = registry
        .try_render_format(&host, &html_probe, i32::MIN, &cancel)
        .expect("html plugin should not error")
        .expect("html plugin should decode .html file");
    glimpse_highlight::enrich_document_highlights(&mut html_doc, &html_probe, &cancel);
    assert!(matches!(
        html_doc.body,
        PreviewBody::Html {
            source_highlighted_lines: Some(_),
            ..
        }
    ));

    // 5. Table plugin (CSV)
    let csv_path = fixtures.join("data.csv");
    fs::write(&csv_path, "name,score\nGlimpse,100\n").unwrap();
    let csv_probe = FileProbe::from_path(&csv_path).unwrap();
    let csv_doc = registry
        .try_render_format(&host, &csv_probe, i32::MIN, &cancel)
        .expect("table plugin should not error")
        .expect("table plugin should decode .csv file");
    assert!(matches!(csv_doc.body, PreviewBody::Table { .. }));

    // 6. Archive plugin: list ZIP + extract inner file via ExtractEntry C-ABI
    let zip_path = fixtures.join("sample.zip");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("inner/hello.txt", opts).unwrap();
        zw.write_all(b"extracted via native C-ABI!").unwrap();
        zw.finish().unwrap();
    }
    let zip_probe = FileProbe::from_path(&zip_path).unwrap();
    let zip_doc = registry
        .try_render_format(&host, &zip_probe, i32::MIN, &cancel)
        .expect("archive plugin should not error")
        .expect("archive plugin should decode .zip file");
    assert!(matches!(
        zip_doc.body,
        PreviewBody::Archive {
            total_entries: 1,
            ..
        }
    ));

    let extracted = registry
        .try_extract_archive_entry(&host, &zip_path, "inner/hello.txt", &cancel)
        .expect("archive plugin should extract entry via ExtractEntry");
    assert_eq!(
        fs::read_to_string(&extracted).unwrap(),
        "extracted via native C-ABI!"
    );
    let _ = fs::remove_file(&extracted);

    // 7. Image plugin: decode SVG + lossless rotate_90 + raw-blob sidecar wire transfer
    let svg_path = fixtures.join("icon.svg");
    fs::write(
        &svg_path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32"/></svg>"#,
    )
    .unwrap();
    let svg_probe = FileProbe::from_path(&svg_path).unwrap();
    let svg_doc = registry
        .try_render_format(&host, &svg_probe, i32::MIN, &cancel)
        .expect("image plugin should not error")
        .expect("image plugin should decode .svg file");
    match svg_doc.body {
        PreviewBody::Image {
            width,
            height,
            encoded_bytes,
            ..
        } => {
            assert_eq!(width, Some(64));
            assert_eq!(height, Some(32));
            assert!(!encoded_bytes.is_empty());
        }
        other => panic!("expected Image body, got {other:?}"),
    }

    let rotated_svg = registry
        .try_run_format_action(&host, &svg_probe, "rotate_90", &cancel)
        .expect("image plugin rotate_90 should not error")
        .expect("image plugin should return rotated SVG document");
    match rotated_svg.body {
        PreviewBody::Image {
            width,
            height,
            encoded_bytes,
            ..
        } => {
            assert_eq!(width, Some(32));
            assert_eq!(height, Some(64));
            assert!(String::from_utf8_lossy(&encoded_bytes).contains("rotate(90)"));
        }
        other => panic!("expected rotated Image body, got {other:?}"),
    }

    // 8. Formatter plugin: JSON, SQL, TOML, Rust, and JS via native C-ABI FormatSource
    let fmt_json = registry
        .try_format_source(
            &host,
            r#"{"a":1,"b":[2,3]}"#,
            Some("JSON"),
            "data.json",
            &cancel,
        )
        .expect("formatter plugin should not error on JSON")
        .expect("formatter plugin should match JSON");
    assert!(fmt_json.contains("\"a\": 1,"));
    assert!(fmt_json.lines().count() >= 5);

    let fmt_sql = registry
        .try_format_source(
            &host,
            "select id,name from users where active=1;",
            Some("SQL"),
            "query.sql",
            &cancel,
        )
        .expect("formatter plugin should not error on SQL")
        .expect("formatter plugin should match SQL");
    assert!(fmt_sql.contains("SELECT"));
    assert!(fmt_sql.contains("FROM"));

    let fmt_toml = registry
        .try_format_source(
            &host,
            "[app]\nname=\"glimpse\"\n",
            Some("TOML"),
            "a.toml",
            &cancel,
        )
        .expect("formatter plugin should not error on TOML")
        .expect("formatter plugin should match TOML");
    assert!(fmt_toml.contains("name = \"glimpse\""));

    let fmt_rust = registry
        .try_format_source(
            &host,
            "fn main(){let x=1+2;}",
            Some("Rust"),
            "main.rs",
            &cancel,
        )
        .expect("formatter plugin should not error on Rust")
        .expect("formatter plugin should match Rust");
    assert!(fmt_rust.contains("let x = 1 + 2;"));

    let fmt_js = registry
        .try_format_source(
            &host,
            "function f(n){for(let i=0;i<n;i++){console.log(i);}}",
            Some("JavaScript"),
            "app.min.js",
            &cancel,
        )
        .expect("formatter plugin should not error on JS")
        .expect("formatter plugin should match JS");
    assert!(fmt_js.contains("for(let i=0; i<n; i++) {"));

    let _ = fs::remove_dir_all(&tmp);
}
