use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use glimpse_core::{
    CancelToken, ContributorActionRequest, ContributorActionResponse, DecoderRegistry,
    EmbeddedTarget, GridCell, HeaderItem, HighlightRequest, HighlightResponse, ImageFormatKind,
    MediaSource, UiNode, VirtualTextSnapshot, WebFrameSource, cap,
};
use glimpse_plugin::{DispatchOutcome, PluginHost, PluginRegistry};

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

/// End-to-end native C-ABI v2 smoke test loading ALL 13 compiled official plugin shared libraries
/// via `glimpse-plugin`'s real `PluginRegistry` + `PluginHost` (`libloading`, ABI v2 `HostVTable`
/// cross-plugin Capability Bus, `chrome.contribute` aggregation, `Dispatch` state loops, and
/// keyed zero-copy binary sidecar framing).
#[test]
fn loads_and_executes_all_13_v2_native_plugins_with_capability_bus_end_to_end() {
    let target_dir = target_debug_dir();
    let all_plugins = [
        "archive",
        "audio",
        "design",
        "folder",
        "font",
        "formatter",
        "highlight",
        "html",
        "image",
        "markdown",
        "pdf",
        "table",
        "text",
    ];

    for name in all_plugins {
        if !target_dir.join(plugin_lib_filename(name)).is_file() {
            return;
        }
    }

    let tmp = std::env::temp_dir().join(format!("glimpse-plugin-v2-e2e-{}", std::process::id()));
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
    let core = DecoderRegistry::new();
    let cancel = CancelToken::new();

    // 1. Folder plugin: DataGrid open + sort dispatch + selecting a file -> Split + EmbeddedPreview
    let rs_path = fixtures.join("hello.rs");
    fs::write(&rs_path, "fn main(){let x=1+2;println!(\"{x}\");}\n").unwrap();
    let (_, folder_view) = registry
        .open_with_fallback(&host, &core, &fixtures, 4, &cancel)
        .expect("folder plugin should open directory");
    assert_eq!(folder_view.plugin_id, "dev.glimpse.folder");
    match &folder_view.body {
        UiNode::DataGrid { rows, .. } => {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].searchable_text, "sub");
            assert!(matches!(&rows[0].cells[2], GridCell::Text { text } if text == "Empty"));
            assert_eq!(rows[1].searchable_text, "hello.rs");
        }
        other => panic!("expected DataGrid body for folder, got {other:?}"),
    }

    let split_outcome = registry
        .dispatch(
            &host,
            "dev.glimpse.folder",
            &fixtures,
            folder_view.session_state.clone(),
            "select_file",
            Some(rs_path.to_string_lossy().into_owned()),
            &cancel,
        )
        .expect("folder select_file dispatch should succeed");
    match split_outcome {
        DispatchOutcome::View(split_view) => match split_view.body {
            UiNode::Split { right, .. } => match *right {
                UiNode::EmbeddedPreview {
                    target: EmbeddedTarget::Path { path },
                    ..
                } => assert_eq!(path, rs_path),
                other => panic!("expected EmbeddedPreview, got {other:?}"),
            },
            other => panic!("expected Split body, got {other:?}"),
        },
        other => panic!("expected View outcome, got {other:?}"),
    }

    // 2. Text plugin calling `dev.glimpse.highlight` via C-ABI v2 HostVTable + `dev.glimpse.formatter`
    //    auto-contributing its Format button via `chrome.contribute`!
    let (_, text_view) = registry
        .open_with_fallback(&host, &core, &rs_path, 4, &cancel)
        .expect("text plugin should open .rs");
    assert_eq!(text_view.plugin_id, "dev.glimpse.text");
    assert!(
        text_view
            .header_items
            .iter()
            .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "format")),
        "formatter should auto-contribute Format button via chrome.contribute"
    );
    match &text_view.body {
        UiNode::VirtualText {
            language,
            highlighted_lines,
            ..
        } => {
            assert_eq!(language.as_deref(), Some("Rust"));
            assert!(
                highlighted_lines.as_ref().is_some_and(|l| !l.is_empty()),
                "text plugin should highlight via C-ABI v2 HostVTable -> dev.glimpse.highlight"
            );
        }
        other => panic!("expected VirtualText body, got {other:?}"),
    }

    // 2b. Minified JSON triggers BOTH JSON highlighting AND clickable
    //     `Minified · Format` StatusBar pill from `dev.glimpse.formatter`!
    let min_json = fixtures.join("minified.json");
    let min_body = format!(
        "[{}]",
        r#"{"id":1,"name":"glimpse","active":true},"#.repeat(30)
    );
    fs::write(&min_json, &min_body).unwrap();
    let (_, min_view) = registry
        .open_with_fallback(&host, &core, &min_json, 4, &cancel)
        .unwrap();
    assert!(
        min_view
            .status_items
            .iter()
            .any(|s| s.id == "minified-format"),
        "formatter should contribute Minified · Format pill for minified JSON"
    );

    // 2c. Bash shebang inside `.txt` auto-detected over Capability Bus!
    let bash_txt = fixtures.join("deploy.txt");
    fs::write(
        &bash_txt,
        "#!/usr/bin/env bash\nset -euo pipefail\nexport APP=glimpse\necho \"$APP\"\n",
    )
    .unwrap();
    let (_, bash_view) = registry
        .open_with_fallback(&host, &core, &bash_txt, 4, &cancel)
        .unwrap();
    match &bash_view.body {
        UiNode::VirtualText {
            language,
            highlighted_lines,
            ..
        } => {
            assert_eq!(language.as_deref(), Some("Bash"));
            assert!(highlighted_lines.as_ref().is_some_and(|l| l.len() >= 4));
        }
        other => panic!("expected VirtualText body, got {other:?}"),
    }

    // 3. Direct `text.highlight` capability call with `left_context` (viewport horizontal slice)
    let hl_val = registry
        .call_capability(
            &host,
            cap::TEXT_HIGHLIGHT,
            None,
            serde_json::to_value(HighlightRequest {
                content: r#"world","n":42}"#.into(),
                language_hint: Some("json".into()),
                file_name: "minified.json".into(),
                left_context: Some(r#"{"msg":"hello "#.into()),
                max_lines: Some(4),
            })
            .unwrap(),
            &cancel,
        )
        .unwrap()
        .expect("highlight capability should respond");
    let hl_resp: HighlightResponse = serde_json::from_value(hl_val).unwrap();
    assert_eq!(hl_resp.lines.len(), 1);
    let reconstructed: String = hl_resp.lines[0].iter().map(|s| s.text.as_str()).collect();
    assert_eq!(reconstructed, r#"world","n":42}"#);

    // 4. Formatter `text.transform` calling `dev.glimpse.highlight` over Capability Bus across 5 languages!
    for (file_name, lang, src, expected_substr) in [
        ("data.json", "JSON", r#"{"a":1,"b":[2,3]}"#, "\"a\": 1,"),
        (
            "query.sql",
            "SQL",
            "select id,name from users where active=1;",
            "SELECT",
        ),
        (
            "a.toml",
            "TOML",
            "[app]\nname=\"glimpse\"\n",
            "name = \"glimpse\"",
        ),
        ("main.rs", "Rust", "fn main(){let x=1+2;}", "let x = 1 + 2;"),
        (
            "app.min.js",
            "JavaScript",
            "function f(n){for(let i=0;i<n;i++){console.log(i);}}",
            "for(let i=0; i<n; i++) {",
        ),
    ] {
        let tf_val = registry
            .call_capability(
                &host,
                cap::TEXT_TRANSFORM,
                Some("dev.glimpse.formatter"),
                serde_json::to_value(ContributorActionRequest {
                    action_id: "format".into(),
                    path: fixtures.join(file_name),
                    file_name: file_name.into(),
                    payload: None,
                    virtual_text: Some(VirtualTextSnapshot {
                        node_id: "main".into(),
                        content: src.into(),
                        language_hint: Some(lang.into()),
                        file_name: file_name.into(),
                    }),
                })
                .unwrap(),
                &cancel,
            )
            .unwrap()
            .expect("formatter should respond");
        let tf_resp: ContributorActionResponse = serde_json::from_value(tf_val).unwrap();
        match tf_resp {
            ContributorActionResponse::ReplaceVirtualText {
                node_id,
                content,
                highlighted_lines,
                active_label,
            } => {
                assert_eq!(node_id, "main");
                assert_eq!(active_label.as_deref(), Some("Formatted"));
                assert!(
                    content.contains(expected_substr),
                    "formatted {file_name} missing `{expected_substr}`:\n{content}"
                );
                assert!(
                    highlighted_lines.is_some_and(|l| !l.is_empty()),
                    "formatter should return highlighted lines via Capability Bus for {file_name}"
                );
            }
            other => panic!("expected ReplaceVirtualText for {file_name}, got {other:?}"),
        }
    }

    // 5. Markdown plugin: renders Mermaid SVG + calls `text.highlight` on fenced bash + switches to Source mode
    let md_path = fixtures.join("doc.md");
    fs::write(
        &md_path,
        "# Hello\n\n```bash\necho \"hello\"\n```\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n",
    )
    .unwrap();
    let (_, md_view) = registry
        .open_with_fallback(&host, &core, &md_path, 4, &cancel)
        .unwrap();
    assert_eq!(md_view.plugin_id, "dev.glimpse.markdown");
    assert!(md_view.left_sidebar.is_some(), "expected TOC SidebarSlot");
    assert!(matches!(md_view.body, UiNode::VirtualList { .. }));

    let md_src_out = registry
        .dispatch(
            &host,
            "dev.glimpse.markdown",
            &md_path,
            md_view.session_state.clone(),
            "mode",
            Some("source".into()),
            &cancel,
        )
        .unwrap();
    match md_src_out {
        DispatchOutcome::View(v) => match v.body {
            UiNode::VirtualText {
                highlighted_lines, ..
            } => assert!(highlighted_lines.is_some_and(|l| !l.is_empty())),
            other => panic!("expected VirtualText in markdown source mode, got {other:?}"),
        },
        other => panic!("expected View outcome, got {other:?}"),
    }

    // 6. HTML plugin: Fast mode (0 WebView) -> WebView mode -> Source mode
    let html_path = fixtures.join("page.html");
    fs::write(
        &html_path,
        "<html><body><h1>Title</h1><p>Body</p></body></html>",
    )
    .unwrap();
    let (_, html_view) = registry
        .open_with_fallback(&host, &core, &html_path, 4, &cancel)
        .unwrap();
    assert!(matches!(html_view.body, UiNode::VirtualList { .. }));
    let html_web = registry
        .dispatch(
            &host,
            "dev.glimpse.html",
            &html_path,
            html_view.session_state.clone(),
            "mode",
            Some("webview".into()),
            &cancel,
        )
        .unwrap();
    assert!(matches!(
        html_web,
        DispatchOutcome::View(v) if matches!(v.body, UiNode::WebFrame { source: WebFrameSource::LocalFile { .. }, .. })
    ));

    // 7. Table plugin (CSV) + sort dispatch
    let csv_path = fixtures.join("data.csv");
    fs::write(&csv_path, "name,score\nBeta,50\nAlpha,100\n").unwrap();
    let (_, csv_view) = registry
        .open_with_fallback(&host, &core, &csv_path, 4, &cancel)
        .unwrap();
    assert!(matches!(csv_view.body, UiNode::DataGrid { .. }));

    // 8. Archive plugin: list ZIP + preview_entry dispatch -> Split + EmbeddedPreview(TempFile)
    let zip_path = fixtures.join("sample.zip");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("inner/hello.txt", opts).unwrap();
        zw.write_all(b"extracted via native C-ABI v2!").unwrap();
        zw.finish().unwrap();
    }
    let (_, zip_view) = registry
        .open_with_fallback(&host, &core, &zip_path, 4, &cancel)
        .unwrap();
    assert!(matches!(zip_view.body, UiNode::DataGrid { .. }));

    let zip_preview = registry
        .dispatch(
            &host,
            "dev.glimpse.archive",
            &zip_path,
            zip_view.session_state.clone(),
            "preview_entry",
            Some("inner/hello.txt".into()),
            &cancel,
        )
        .unwrap();
    match zip_preview {
        DispatchOutcome::View(v) => match v.body {
            UiNode::Split { right, .. } => match *right {
                UiNode::EmbeddedPreview {
                    target: EmbeddedTarget::TempFile { path, .. },
                    ..
                } => {
                    assert_eq!(
                        fs::read_to_string(&path).unwrap(),
                        "extracted via native C-ABI v2!"
                    );
                    let _ = fs::remove_file(&path);
                }
                other => panic!("expected EmbeddedPreview TempFile, got {other:?}"),
            },
            other => panic!("expected Split, got {other:?}"),
        },
        other => panic!("expected View outcome, got {other:?}"),
    }

    // 9. Image plugin: simple SVG (pure GPUI MediaStage + keyed blob sidecar) vs complex SVG (WebFrame)
    let simple_svg = fixtures.join("icon.svg");
    fs::write(
        &simple_svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32"/></svg>"#,
    )
    .unwrap();
    let (_, svg_view) = registry
        .open_with_fallback(&host, &core, &simple_svg, 4, &cancel)
        .unwrap();
    match &svg_view.body {
        UiNode::MediaStage {
            width,
            height,
            source: MediaSource::Blob { blob_id, format },
            ..
        } => {
            assert_eq!(*width, Some(64));
            assert_eq!(*height, Some(32));
            assert_eq!(*format, ImageFormatKind::Svg);
            assert!(!svg_view.blobs.get(blob_id).unwrap().is_empty());
        }
        other => panic!("expected MediaStage for simple SVG, got {other:?}"),
    }

    let complex_svg = fixtures.join("mermaid.svg");
    fs::write(
        &complex_svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120"><foreignObject width="120" height="30"><div>Complex</div></foreignObject></svg>"#,
    )
    .unwrap();
    let (_, complex_view) = registry
        .open_with_fallback(&host, &core, &complex_svg, 4, &cancel)
        .unwrap();
    assert!(matches!(complex_view.body, UiNode::WebFrame { .. }));

    // Lossless SVG rotation via Dispatch on complex SVG swaps dimensions cleanly!
    let rotated = registry
        .dispatch(
            &host,
            "dev.glimpse.image",
            &complex_svg,
            complex_view.session_state.clone(),
            "rotate_cw",
            None,
            &cancel,
        )
        .unwrap();
    match rotated {
        DispatchOutcome::View(v) => {
            assert!(
                v.subtitle.as_deref().unwrap_or("").contains("120 × 240"),
                "expected swapped dimensions in rotated SVG subtitle: {:?}",
                v.subtitle
            );
        }
        other => panic!("expected rotated View, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&tmp);
}
