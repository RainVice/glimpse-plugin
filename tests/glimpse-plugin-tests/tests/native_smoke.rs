use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use glimpse_core::{
    CancelToken, ContributorActionRequest, ContributorActionResponse, EmbeddedTarget, GridCell,
    HeaderItem, HighlightRequest, HighlightResponse, ImageFormatKind, MediaSource, RenderContext,
    UiNode, VirtualTextSnapshot, WebFrameSource, cap,
};
use glimpse_plugin::{DispatchArgs, DispatchOutcome, PluginHost, PluginRegistry};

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

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let f = fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
}

/// End-to-end native C-ABI v2 smoke test loading ALL 21 compiled official plugin shared libraries
/// via `glimpse-plugin`'s real `PluginRegistry` + `PluginHost` (`libloading`, ABI v2 `HostVTable`
/// cross-plugin Capability Bus, `glimpse_surface_v1` hardware canvas symbol verification,
/// `chrome.contribute` & `inspector.extract` aggregation, priority routing, `Dispatch` state loops,
/// and keyed zero-copy binary sidecar framing).
#[test]
fn loads_and_executes_all_21_v2_native_plugins_with_capability_bus_end_to_end() {
    let target_dir = target_debug_dir();
    let all_plugins = [
        "archive",
        "binary",
        "database",
        "design",
        "ebook",
        "folder",
        "font",
        "formatter",
        "highlight",
        "html",
        "image",
        "mail",
        "markdown",
        "media",
        "mediainfo",
        "model3d",
        "office",
        "package",
        "pdf",
        "text",
        "utility",
    ];

    for name in all_plugins {
        if !target_dir.join(plugin_lib_filename(name)).is_file() {
            return;
        }
    }

    // Verify both `dev.glimpse.media` and `dev.glimpse.office` export `glimpse_surface_v1`.
    for surface_plugin in ["media", "office"] {
        unsafe {
            let lib =
                libloading::Library::new(target_dir.join(plugin_lib_filename(surface_plugin)))
                    .unwrap_or_else(|e| panic!("load glimpse_plugin_{surface_plugin} cdylib: {e}"));
            let abi_sym: libloading::Symbol<'_, unsafe extern "C" fn() -> u32> = lib
                .get(b"glimpse_surface_abi_version\0")
                .unwrap_or_else(|e| {
                    panic!("{surface_plugin} plugin must export glimpse_surface_abi_version: {e}")
                });
            assert_eq!(abi_sym(), 1);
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
    assert_eq!(count, 21);

    let host = PluginHost::new();
    let cancel = CancelToken::new();
    let en_ctx = RenderContext::default();
    let zh_dark_ctx = RenderContext::new("zh-CN", true);

    // 1. Folder plugin (filter_bar + DataGrid inside Stack) + zh-CN + Split EmbeddedPreview
    let rs_path = fixtures.join("hello.rs");
    fs::write(&rs_path, "fn main(){let x=1+2;println!(\"{x}\");}\n").unwrap();
    let (_, folder_view) = registry
        .open_with_fallback(&host, &fixtures, 4, &en_ctx, &cancel)
        .expect("folder plugin should open directory");
    assert_eq!(folder_view.plugin_id, "dev.glimpse.folder");
    let has_rows = folder_view
        .body
        .find_map(&mut |n| match n {
            UiNode::DataGrid { rows, .. } => Some((
                rows.len(),
                rows[0].searchable_text.clone(),
                rows[1].searchable_text.clone(),
            )),
            _ => None,
        })
        .expect("expected DataGrid inside folder view");
    assert_eq!(has_rows.0, 2);
    assert_eq!(has_rows.1, "sub");
    assert_eq!(has_rows.2, "hello.rs");

    let (_, folder_zh) = registry
        .open_with_fallback(&host, &fixtures, 4, &zh_dark_ctx, &cancel)
        .unwrap();
    let first_col_zh = folder_zh
        .body
        .find_map(&mut |n| match n {
            UiNode::DataGrid { columns, rows, .. } => Some((
                columns[0].label.clone(),
                matches!(&rows[0].cells[2], GridCell::Text { text } if text == "空"),
            )),
            _ => None,
        })
        .expect("expected localized DataGrid");
    assert_eq!(first_col_zh.0, "名称");
    assert!(first_col_zh.1);

    let split_outcome = registry
        .dispatch(
            &host,
            DispatchArgs {
                plugin_id: "dev.glimpse.folder",
                path: &fixtures,
                session_state: folder_view.session_state.clone(),
                event_id: "select_file",
                payload: Some(rs_path.to_string_lossy().into_owned()),
                ctx: &en_ctx,
            },
            &cancel,
        )
        .unwrap();
    assert!(matches!(
        split_outcome,
        DispatchOutcome::View(v) if matches!(
            v.body,
            UiNode::Split { ref right, .. } if matches!(right.as_ref(), UiNode::EmbeddedPreview { target: EmbeddedTarget::Path { path }, .. } if path == &rs_path)
        )
    ));

    // 2. Text + Highlight + Formatter Capability Bus
    let (_, text_view) = registry
        .open_with_fallback(&host, &rs_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(text_view.plugin_id, "dev.glimpse.text");
    assert!(
        text_view
            .header_items
            .iter()
            .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "format"))
    );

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
                dark_mode: false,
            })
            .unwrap(),
            &en_ctx,
            &cancel,
        )
        .unwrap()
        .expect("highlight capability should respond");
    let hl_resp: HighlightResponse = serde_json::from_value(hl_val).unwrap();
    assert_eq!(hl_resp.lines.len(), 1);

    let tf_val = registry
        .call_capability(
            &host,
            cap::TEXT_TRANSFORM,
            Some("dev.glimpse.formatter"),
            serde_json::to_value(ContributorActionRequest {
                action_id: "format".into(),
                path: fixtures.join("data.json"),
                file_name: "data.json".into(),
                payload: None,
                virtual_text: Some(VirtualTextSnapshot {
                    node_id: "main".into(),
                    content: r#"{"a":1,"b":[2,3]}"#.into(),
                    language_hint: Some("JSON".into()),
                    file_name: "data.json".into(),
                }),
            })
            .unwrap(),
            &en_ctx,
            &cancel,
        )
        .unwrap()
        .expect("formatter should respond");
    let tf_resp: ContributorActionResponse = serde_json::from_value(tf_val).unwrap();
    assert!(matches!(
        tf_resp,
        ContributorActionResponse::ReplaceVirtualText { content, .. } if content.contains("\"a\": 1,")
    ));

    // 3. Markdown plugin + Priority routing (.mmd routes to markdown prio 56 > text prio 20) + LaTeX math
    let md_path = fixtures.join("doc.md");
    fs::write(&md_path, "# Title\n\n$$\ne^{i\\pi} + 1 = 0\n$$\n").unwrap();
    let (_, md_view) = registry
        .open_with_fallback(&host, &md_path, 4, &zh_dark_ctx, &cancel)
        .unwrap();
    assert_eq!(md_view.plugin_id, "dev.glimpse.markdown");
    assert_eq!(
        md_view
            .left_sidebar
            .as_ref()
            .and_then(|s| s.title.as_deref()),
        Some("目录大纲")
    );

    let mmd_path = fixtures.join("flow.mmd");
    fs::write(&mmd_path, "flowchart LR\n  A[In] --> B[Out]\n").unwrap();
    let (_, mmd_view) = registry
        .open_with_fallback(&host, &mmd_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(
        mmd_view.plugin_id, "dev.glimpse.markdown",
        ".mmd must route to markdown (prio 56) over text (prio 20)"
    );

    // 4. HTML plugin: Fast -> WebView dispatch
    let html_path = fixtures.join("page.html");
    fs::write(&html_path, "<html><body><h1>Hi</h1></body></html>").unwrap();
    let (_, html_view) = registry
        .open_with_fallback(&host, &html_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(html_view.plugin_id, "dev.glimpse.html");
    let html_web = registry
        .dispatch(
            &host,
            DispatchArgs {
                plugin_id: "dev.glimpse.html",
                path: &html_path,
                session_state: html_view.session_state.clone(),
                event_id: "mode",
                payload: Some("webview".into()),
                ctx: &en_ctx,
            },
            &cancel,
        )
        .unwrap();
    assert!(matches!(
        html_web,
        DispatchOutcome::View(v) if matches!(v.body, UiNode::WebFrame { source: WebFrameSource::LocalFile { .. }, .. })
    ));

    // 5. Unified Office & Spreadsheet plugin (CSV)
    let csv_path = fixtures.join("data.csv");
    fs::write(&csv_path, "name,score\nBeta,50\nAlpha,100\n").unwrap();
    let (_, csv_view) = registry
        .open_with_fallback(&host, &csv_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(csv_view.plugin_id, "dev.glimpse.office");
    assert!(
        csv_view
            .body
            .find_map(&mut |n| matches!(n, UiNode::DataGrid { .. }).then_some(true))
            .unwrap_or(false)
    );

    // 6. Archive plugin + preview_entry dispatch -> TempFile
    let zip_path = fixtures.join("sample.zip");
    write_zip(&zip_path, &[("inner/hello.txt", b"extracted via ABI v2!")]);
    let (_, zip_view) = registry
        .open_with_fallback(&host, &zip_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(zip_view.plugin_id, "dev.glimpse.archive");
    let zip_preview = registry
        .dispatch(
            &host,
            DispatchArgs {
                plugin_id: "dev.glimpse.archive",
                path: &zip_path,
                session_state: zip_view.session_state.clone(),
                event_id: "preview_entry",
                payload: Some("inner/hello.txt".into()),
                ctx: &en_ctx,
            },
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
                    assert_eq!(fs::read_to_string(&path).unwrap(), "extracted via ABI v2!");
                    let _ = fs::remove_file(&path);
                }
                other => panic!("expected EmbeddedPreview TempFile, got {other:?}"),
            },
            other => panic!("expected Split, got {other:?}"),
        },
        other => panic!("expected View outcome, got {other:?}"),
    }

    // 7. Image + MediaInfo `inspector.extract` automatic aggregation!
    let png_path = fixtures.join("pixel.png");
    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(16, 12, image::Rgba([0, 128, 255, 255]));
    image::DynamicImage::ImageRgba8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    fs::write(&png_path, &png_bytes).unwrap();
    let (_, png_view) = registry
        .open_with_fallback(&host, &png_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(png_view.plugin_id, "dev.glimpse.image");
    assert!(
        png_view
            .inspector_sections
            .iter()
            .any(|s| s.id == "mediainfo-stream"),
        "dev.glimpse.mediainfo should automatically enrich .png inspector via inspector.extract"
    );

    let simple_svg = fixtures.join("icon.svg");
    fs::write(
        &simple_svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32"/></svg>"#,
    )
    .unwrap();
    let (_, svg_view) = registry
        .open_with_fallback(&host, &simple_svg, 4, &en_ctx, &cancel)
        .unwrap();
    assert!(matches!(
        svg_view.body,
        UiNode::MediaStage {
            source: MediaSource::Blob {
                format: ImageFormatKind::Svg,
                ..
            },
            ..
        }
    ));

    // 8. Unified Media plugin (audio + video -> NativeSurface with resolved plugin_path + WebFrame fallback)
    let wav_path = fixtures.join("tone.wav");
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&40u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&88200u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&4u32.to_le_bytes());
    wav.extend_from_slice(&[0u8; 4]);
    fs::write(&wav_path, wav).unwrap();
    let (_, audio_view) = registry
        .open_with_fallback(&host, &wav_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(audio_view.plugin_id, "dev.glimpse.media");
    assert_eq!(
        audio_view.body.find_map(&mut |n| match n {
            UiNode::NativeSurface {
                id,
                plugin_path,
                visible: false,
                fallback: Some(fb),
                ..
            } if id == "media"
                && plugin_path.as_deref().is_some_and(|p| !p.is_empty())
                && matches!(fb.as_ref(), UiNode::WebFrame { .. }) =>
            {
                Some(true)
            }
            _ => None,
        }),
        Some(true),
        "audio view should emit headless NativeSurface with auto-resolved plugin_path and WebFrame fallback"
    );

    let mp4_path = fixtures.join("clip.mp4");
    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&20u32.to_be_bytes());
    mp4.extend_from_slice(b"ftypisom\0\0\x02\0isom");
    fs::write(&mp4_path, mp4).unwrap();
    let (_, video_view) = registry
        .open_with_fallback(&host, &mp4_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(video_view.plugin_id, "dev.glimpse.media");
    assert_eq!(
        video_view.body.find_map(&mut |n| match n {
            UiNode::NativeSurface {
                id,
                plugin_path,
                visible: true,
                fallback: Some(fb),
                ..
            } if id == "media"
                && plugin_path.as_deref().is_some_and(|p| !p.is_empty())
                && matches!(fb.as_ref(), UiNode::WebFrame { .. }) =>
            {
                Some(true)
            }
            _ => None,
        }),
        Some(true),
        "video view should emit visible NativeSurface with auto-resolved plugin_path and WebFrame fallback"
    );

    // 9. Office plugin (.docx + .rtf)
    let rtf_path = fixtures.join("memo.rtf");
    fs::write(&rtf_path, r"{\rtf1\ansi Hello Office}").unwrap();
    let (_, office_view) = registry
        .open_with_fallback(&host, &rtf_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(office_view.plugin_id, "dev.glimpse.office");

    // 10. eBook & Comic plugin (.cbz priority 84 > archive 50 -> PageFlow + Dual-Page toggle!)
    let cbz_path = fixtures.join("manga.cbz");
    write_zip(&cbz_path, &[("01.png", &png_bytes), ("02.png", &png_bytes)]);
    let (_, comic_view) = registry
        .open_with_fallback(&host, &cbz_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(
        comic_view.plugin_id, "dev.glimpse.ebook",
        ".cbz must route to ebook (prio 84) over archive (prio 50)"
    );
    assert!(matches!(comic_view.body, UiNode::PageFlow { .. }));
    assert!(
        comic_view
            .header_items
            .iter()
            .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "comic-dual-page"))
    );

    // 11. Database plugin (.sqlite)
    let db_path = fixtures.join("data.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO items VALUES (1, 'Glimpse')", [])
            .unwrap();
    }
    let (_, db_view) = registry
        .open_with_fallback(&host, &db_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(db_view.plugin_id, "dev.glimpse.database");
    assert!(db_view.left_sidebar.is_some());

    // 12. Mail plugin (.eml)
    let eml_path = fixtures.join("msg.eml");
    fs::write(
        &eml_path,
        "From: a@example.com\r\nTo: b@example.com\r\nSubject: Hi\r\n\r\nBody text.\r\n",
    )
    .unwrap();
    let (_, mail_view) = registry
        .open_with_fallback(&host, &eml_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(mail_view.plugin_id, "dev.glimpse.mail");
    assert_eq!(mail_view.title, "Hi");

    // 13. 3D Model plugin (.stl WebFrame + Save 3D Screenshot button)
    let stl_path = fixtures.join("cube.stl");
    let mut stl = vec![0u8; 84 + 50];
    stl[80..84].copy_from_slice(&1u32.to_le_bytes());
    fs::write(&stl_path, stl).unwrap();
    let (_, m3d_view) = registry
        .open_with_fallback(&host, &stl_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(m3d_view.plugin_id, "dev.glimpse.model3d");
    assert!(matches!(m3d_view.body, UiNode::WebFrame { .. }));
    assert!(
        m3d_view
            .header_items
            .iter()
            .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "m3d-screenshot"))
    );

    // 14. Package plugin (.msix priority 82 > archive 50!)
    let msix_path = fixtures.join("app.msix");
    write_zip(
        &msix_path,
        &[(
            "AppxManifest.xml",
            br#"<Package><Identity Name="Demo.App" Version="1.0.0.0"/><Properties><DisplayName>Demo</DisplayName></Properties></Package>"#,
        )],
    );
    let (_, pkg_view) = registry
        .open_with_fallback(&host, &msix_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(
        pkg_view.plugin_id, "dev.glimpse.package",
        ".msix must route to package (prio 82) over archive (prio 50)"
    );
    assert_eq!(pkg_view.title, "Demo");

    // 15. Binary plugin (.wasm)
    let wasm_path = fixtures.join("mod.wasm");
    fs::write(&wasm_path, [0x00, b'a', b's', b'm', 1, 0, 0, 0]).unwrap();
    let (_, bin_view) = registry
        .open_with_fallback(&host, &wasm_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(bin_view.plugin_id, "dev.glimpse.binary");

    // 16. Utility plugin (.srt)
    let srt_path = fixtures.join("subs.srt");
    fs::write(&srt_path, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
    let (_, util_view) = registry
        .open_with_fallback(&host, &srt_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(util_view.plugin_id, "dev.glimpse.utility");

    // 17. Design plugin (.lottie) & Malformed PDF / Font safety (zero FFI panics!)
    let lottie_path = fixtures.join("anim.lottie");
    fs::write(
        &lottie_path,
        r#"{"v":"5.9.0","fr":60,"w":512,"h":512,"layers":[]}"#,
    )
    .unwrap();
    let (_, des_view) = registry
        .open_with_fallback(&host, &lottie_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(des_view.plugin_id, "dev.glimpse.design");

    let bad_pdf = fixtures.join("broken.pdf");
    fs::write(&bad_pdf, b"%PDF-1.4\n/Encrypt\ncorrupted").unwrap();
    let (_, pdf_view) = registry
        .open_with_fallback(&host, &bad_pdf, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(pdf_view.plugin_id, "dev.glimpse.pdf");

    let bad_font = fixtures.join("broken.woff2");
    fs::write(&bad_font, b"wOF2corrupted").unwrap();
    let _ = registry.open_with_fallback(&host, &bad_font, 4, &en_ctx, &cancel);

    let _ = fs::remove_dir_all(&tmp);
}
