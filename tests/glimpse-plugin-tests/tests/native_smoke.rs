use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use glimpse_core::{
    CancelToken, EmbeddedTarget, HeaderItem, HighlightRequest, HighlightResponse, ImageFormatKind,
    MediaSource, RenderContext, UiNode, cap,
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

/// Minimal valid PNG signature + IHDR chunk (16×12 RGBA) without pulling the `image` crate.
fn minimal_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut png = vec![0u8; 33];
    png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    png[8..12].copy_from_slice(&13u32.to_be_bytes());
    png[12..16].copy_from_slice(b"IHDR");
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    png[24] = 8;
    png[25] = 6;
    png
}

/// Minimal little-endian TIFF header + IFD0 (64×48) for zero-transcode DOS EPS preview verification.
fn minimal_tiff_bytes(width: u16, height: u32) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II*\0");
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&0x0100u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&width.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());
    tiff.extend_from_slice(&0x0101u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&height.to_le_bytes());
    tiff
}

/// End-to-end native C-ABI v2 smoke test loading ALL 13 compiled official specialized plugin
/// shared libraries via `glimpse-plugin`'s real `PluginRegistry` + `PluginHost` (`libloading`,
/// ABI v2 `HostVTable` cross-plugin Capability Bus, `glimpse_surface_v1` hardware canvas symbol
/// verification, `inspector.extract` aggregation, priority routing, `Dispatch` state loops, and
/// keyed zero-copy binary sidecar framing).
#[test]
fn loads_and_executes_all_13_v2_native_plugins_with_capability_bus_end_to_end() {
    let target_dir = target_debug_dir();
    let all_plugins = [
        "archive",
        "binary",
        "database",
        "design",
        "ebook",
        "highlight",
        "mail",
        "media",
        "mediainfo",
        "model3d",
        "office",
        "package",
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
    fs::create_dir_all(&fixtures).unwrap();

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
    assert_eq!(count, 13);

    let host = PluginHost::new();
    let cancel = CancelToken::new();
    let en_ctx = RenderContext::default();

    // 1. Highlight Capability Bus (including `left_context` mid-line warm-up AND SpecialSyntax fast path)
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

    let log_hl_val = registry
        .call_capability(
            &host,
            cap::TEXT_HIGHLIGHT,
            None,
            serde_json::to_value(HighlightRequest {
                content: "2026-12-14 03:00:00 ERROR failed to connect".into(),
                language_hint: None,
                file_name: "server.log".into(),
                left_context: None,
                max_lines: Some(4),
                dark_mode: true,
            })
            .unwrap(),
            &en_ctx,
            &cancel,
        )
        .unwrap()
        .expect("log fast-path highlight should respond");
    let log_resp: HighlightResponse = serde_json::from_value(log_hl_val).unwrap();
    assert_eq!(log_resp.detected_language.as_deref(), Some("Log"));

    // 2. Unified Office & Spreadsheet plugin (CSV + RTF)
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

    let rtf_path = fixtures.join("memo.rtf");
    fs::write(&rtf_path, r"{\rtf1\ansi Hello Office}").unwrap();
    let (_, office_view) = registry
        .open_with_fallback(&host, &rtf_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(office_view.plugin_id, "dev.glimpse.office");

    // 3. Archive plugin + preview_entry dispatch -> TempFile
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

    // 4. Unified Media plugin + MediaInfo `inspector.extract` automatic aggregation!
    let wav_path = fixtures.join("tone.wav");
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&40u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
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
    assert!(
        audio_view
            .inspector_sections
            .iter()
            .any(|s| s.id == "mediainfo-stream"),
        "dev.glimpse.mediainfo should automatically enrich .wav inspector via inspector.extract"
    );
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
        Some(true)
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
        Some(true)
    );

    // 5. eBook & Comic plugin (.cbz priority 84 > archive 50 -> zero-dep PNG dimensions + PageFlow)
    let png_bytes = minimal_png_bytes(16, 12);
    let cbz_path = fixtures.join("manga.cbz");
    write_zip(&cbz_path, &[("01.png", &png_bytes), ("02.png", &png_bytes)]);
    let (_, comic_view) = registry
        .open_with_fallback(&host, &cbz_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(
        comic_view.plugin_id, "dev.glimpse.ebook",
        ".cbz must route to ebook (prio 84) over archive (prio 50)"
    );
    match &comic_view.body {
        UiNode::PageFlow { pages, .. } => {
            assert_eq!(pages.len(), 2);
            assert_eq!((pages[0].width, pages[0].height), (16, 12));
        }
        other => panic!("expected PageFlow, got {other:?}"),
    }
    assert!(
        comic_view
            .header_items
            .iter()
            .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "comic-dual-page"))
    );

    // 6. Database plugin (.sqlite)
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

    // 7. Mail plugin (.eml with lazy attachment metadata)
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

    // 8. 3D Model plugin (.stl WebFrame + Save 3D Screenshot button)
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

    // 9. Package plugin (.msix priority 82 > archive 50)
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

    // 10. Binary plugin (.wasm)
    let wasm_path = fixtures.join("mod.wasm");
    fs::write(&wasm_path, [0x00, b'a', b's', b'm', 1, 0, 0, 0]).unwrap();
    let (_, bin_view) = registry
        .open_with_fallback(&host, &wasm_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(bin_view.plugin_id, "dev.glimpse.binary");

    // 11. Utility plugin (.srt + zero-transcode DOS EPS TIFF preview!)
    let srt_path = fixtures.join("subs.srt");
    fs::write(&srt_path, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
    let (_, util_view) = registry
        .open_with_fallback(&host, &srt_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(util_view.plugin_id, "dev.glimpse.utility");

    let eps_path = fixtures.join("graphic.eps");
    let tiff = minimal_tiff_bytes(64, 48);
    let ps_body = b"%!PS-Adobe-3.0 EPSF-3.0\n%%Title: (Vector)\n%%EndComments\n";
    let mut eps = vec![0u8; 30];
    eps[0..4].copy_from_slice(&[0xC5, 0xD0, 0xD3, 0xC6]);
    eps[4..8].copy_from_slice(&30u32.to_le_bytes());
    eps[8..12].copy_from_slice(&(ps_body.len() as u32).to_le_bytes());
    let tiff_off = 30 + ps_body.len();
    eps[20..24].copy_from_slice(&(tiff_off as u32).to_le_bytes());
    eps[24..28].copy_from_slice(&(tiff.len() as u32).to_le_bytes());
    eps.extend_from_slice(ps_body);
    eps.extend_from_slice(&tiff);
    fs::write(&eps_path, eps).unwrap();
    let (_, eps_view) = registry
        .open_with_fallback(&host, &eps_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(eps_view.plugin_id, "dev.glimpse.utility");
    assert!(matches!(
        eps_view.body,
        UiNode::MediaStage {
            source: MediaSource::Blob {
                format: ImageFormatKind::Tiff,
                ..
            },
            width: Some(64),
            height: Some(48),
            ..
        }
    ));

    // 12. Design plugin (.lottie + .fig single-pass ZIP thumbnail)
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

    let fig_path = fixtures.join("mockup.fig");
    write_zip(
        &fig_path,
        &[("meta.json", b"{}"), ("thumbnail.png", &png_bytes)],
    );
    let (_, fig_view) = registry
        .open_with_fallback(&host, &fig_path, 4, &en_ctx, &cancel)
        .unwrap();
    assert_eq!(fig_view.plugin_id, "dev.glimpse.design");
    assert!(matches!(
        fig_view.body,
        UiNode::MediaStage {
            width: Some(16),
            height: Some(12),
            ..
        }
    ));

    // 13. Localized zh-CN smoke check across compiled native plugins
    let zh_ctx = RenderContext {
        locale: "zh-CN".to_string(),
        ..RenderContext::default()
    };
    let (_, m3d_zh) = registry
        .open_with_fallback(&host, &stl_path, 4, &zh_ctx, &cancel)
        .unwrap();
    assert!(
        m3d_zh
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains("1 三角面"),
        "expected zh-CN triangle suffix, got {:?}",
        m3d_zh.subtitle
    );
    assert!(
        m3d_zh.header_items.iter().any(|h| matches!(
            h,
            HeaderItem::Button { id, tooltip: Some(tip), .. }
                if id == "m3d-wire" && tip.contains("线框")
        )),
        "expected zh-CN tooltip on m3d-wire"
    );
    let (_, db_zh) = registry
        .open_with_fallback(&host, &db_path, 4, &zh_ctx, &cancel)
        .unwrap();
    assert!(
        db_zh.subtitle.as_deref().unwrap_or("").contains("张表"),
        "expected zh-CN table count, got {:?}",
        db_zh.subtitle
    );
    let (_, util_zh) = registry
        .open_with_fallback(&host, &srt_path, 4, &zh_ctx, &cancel)
        .unwrap();
    assert!(
        util_zh
            .subtitle
            .as_deref()
            .unwrap_or("")
            .contains("1 条字幕"),
        "expected zh-CN subtitle cue suffix, got {:?}",
        util_zh.subtitle
    );
    let (_, bin_zh) = registry
        .open_with_fallback(&host, &wasm_path, 4, &zh_ctx, &cancel)
        .unwrap();
    assert!(
        bin_zh.subtitle.as_deref().unwrap_or("").contains("个节区"),
        "expected zh-CN binary section suffix, got {:?}",
        bin_zh.subtitle
    );

    let _ = fs::remove_dir_all(&tmp);
}
