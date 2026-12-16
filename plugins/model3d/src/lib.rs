mod meta;

use std::{io::Read, sync::OnceLock};

use anyhow::{Result, bail};
use flate2::read::GzDecoder;
use glimpse_plugin_common::{
    CommonKey, common_str, export_open_plugin, locale_of, tr, ui::kv_section,
    webview::build_html_shell,
};
use glimpse_plugin_sdk::{
    CancelToken, EventTarget, FileProbe, HeaderItem, HostBridge, HostEffect, IconToken,
    MediaSource, PluginView, RenderContext, StatusItem, UiNode, WebFrameSource, format_bytes,
};
use meta::{Model3dMeta, probe_model_meta, render_dxf_to_svg};

const FRAME_ID: &str = "model3d-viewport";
const THREE_VIEWER_GZ: &[u8] = include_bytes!("../assets/three-viewer.min.js.gz");

fn three_viewer_js() -> &'static str {
    static JS: OnceLock<String> = OnceLock::new();
    JS.get_or_init(|| {
        let mut decoder = GzDecoder::new(THREE_VIEWER_GZ);
        let mut out = String::new();
        let _ = decoder.read_to_string(&mut out);
        out
    })
}

pub fn open_model3d(
    probe: &FileProbe,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("model3d plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("model3d open cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("glb");

    if ext == "dxf" {
        let (svg, meta) = render_dxf_to_svg(&probe.path, ctx.dark_mode, cancel)?;
        let body = UiNode::MediaStage {
            id: "dxf-stage".to_string(),
            source: MediaSource::SvgMarkup { xml: svg },
            width: Some(960),
            height: Some(680),
            interactive: true,
            max_height: None,
            caption: None,
            on_click: None,
            expandable: false,
        };
        let mut view = PluginView::new("dev.glimpse.model3d", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Sparkles);
        view.subtitle = Some(format!(
            "{} · {}",
            meta.format_label,
            format_bytes(probe.file_size)
        ));
        populate_common_chrome(&mut view, probe, &meta, locale);
        return Ok(view);
    }

    let meta = probe_model_meta(&probe.path, ext, cancel);
    let cfg_json = serde_json::json!({
        "ext": ext,
        "darkMode": ctx.dark_mode,
        "mtlName": meta.mtl_name,
    })
    .to_string();

    let head_extra = r#"<style>
#viewport { position: relative; width: 100%; height: 100%; overflow: hidden; }
canvas { display: block; width: 100%; height: 100%; }
.hud-bar {
  position: absolute; top: 12px; left: 12px; display: flex; gap: 6px; align-items: center;
  pointer-events: none; z-index: 4;
}
.pill {
  font-size: 11px; padding: 4px 10px; border-radius: 999px;
  background: rgba(15,17,21,0.72); color: #f3f4f6;
  border: 1px solid rgba(255,255,255,0.12); backdrop-filter: blur(8px);
}
#anim-pill { display: none; color: #93c5fd; }
.hint {
  position: absolute; bottom: 12px; left: 50%; transform: translateX(-50%);
  font-size: 11px; color: var(--muted); pointer-events: none;
  background: rgba(15,17,21,0.55); color: #d4d4d8; padding: 4px 12px; border-radius: 999px;
}
#status {
  position: absolute; top: 50%; left: 50%; transform: translate(-50%,-50%);
  font-size: 13px; color: var(--muted); pointer-events: none;
}
#err {
  display: none; position: absolute; top: 50%; left: 50%; transform: translate(-50%,-50%);
  max-width: 440px; padding: 14px 18px; border-radius: 12px;
  background: rgba(24,24,27,0.92); color: #fca5a5;
  border: 1px solid rgba(239,68,68,0.4); font-size: 13px; text-align: center;
}
</style>"#;

    let hint_text = tr(
        locale,
        "左键旋转 · 滚轮缩放 · 右键平移 · W 线框 · G 网格 · R 重置",
        "左鍵旋轉 · 滾輪縮放 · 右鍵平移 · W 線框 · G 網格 · R 重置",
        "左ドラッグ回転 · ホイール拡大 · 右ドラッグ移動 · W ワイヤー · G グリッド · R リセット",
        "Drag: Orbit · Scroll: Zoom · Right-Drag: Pan · W: Wireframe · G: Grid · R: Reset",
    );

    let loading_text = tr(
        locale,
        "正在加载 3D 场景…",
        "正在載入 3D 場景…",
        "3D シーンを読み込み中…",
        "Loading 3D scene…",
    );
    let body_html = format!(
        r#"<div id="viewport">
  <div class="hud-bar">
    <span id="hud" class="pill">{}</span>
    <span id="anim-pill" class="pill"></span>
  </div>
  <div id="status">{loading_text}</div>
  <div id="err"></div>
  <div class="hint">{hint_text}</div>
</div>"#,
        meta.format_label
    );

    let screenshot_name = format!(
        "{}.png",
        probe
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("model3d")
    );
    let screenshot_name_json =
        serde_json::to_string(&screenshot_name).unwrap_or_else(|_| "\"model3d.png\"".to_string());

    let script_js = format!(
        r#"window.__GLIMPSE_DEFER_READY__ = true;
(function(){{
  const origGetCtx = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function(type, attrs) {{
    if (type === 'webgl2' || type === 'webgl') {{
      attrs = Object.assign({{}}, attrs, {{ preserveDrawingBuffer: true }});
    }}
    return origGetCtx.call(this, type, attrs);
  }};
}})();
{three_js}
window.__glimpseInit3d && window.__glimpseInit3d({cfg_json});
window.__glimpseSaveScreenshot = function() {{
  const c = document.querySelector('#viewport canvas');
  if (!c || !window.glimpse || !window.glimpse.emit) return;
  try {{
    const dataUrl = c.toDataURL('image/png');
    window.glimpse.emit('__save_base64__', JSON.stringify({{ name: {screenshot_name_json}, base64: dataUrl }}));
  }} catch (_) {{}}
}};"#,
        three_js = three_viewer_js(),
    );

    let html = build_html_shell(
        ctx.dark_mode,
        &probe.file_name,
        head_extra,
        &body_html,
        &script_js,
    );

    let body = UiNode::WebFrame {
        id: FRAME_ID.to_string(),
        source: WebFrameSource::Html { html },
        checkerboard_bg: false,
        wait_ipc_ready: true,
    };

    let tris_unit = tr(locale, "三角面", "三角面", "三角", "tris");
    let anims_unit = tr(locale, "个动画", "個動畫", "アニメ", "anims");
    let mut sub_parts = vec![meta.format_label.clone()];
    if let Some(t) = meta.triangles {
        sub_parts.push(format!("{t} {tris_unit}"));
    }
    if !meta.animations.is_empty() {
        sub_parts.push(format!("{} {anims_unit}", meta.animations.len()));
    }
    sub_parts.push(format_bytes(probe.file_size));

    let mut view = PluginView::new("dev.glimpse.model3d", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Sparkles);
    view.subtitle = Some(sub_parts.join(" · "));

    let eval = |js: &str| {
        EventTarget::host(HostEffect::WebEval {
            frame_id: FRAME_ID.to_string(),
            script: js.to_string(),
        })
    };

    view.header_items.push(HeaderItem::Button {
        id: "m3d-wire".to_string(),
        icon: Some(IconToken::Grid2x2),
        label: Some(tr(locale, "线框", "線框", "ワイヤー", "Wireframe").to_string()),
        tooltip: Some(
            tr(
                locale,
                "切换线框模式 (W)",
                "切換線框模式 (W)",
                "ワイヤーフレーム切替 (W)",
                "Toggle Wireframe (W)",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: eval("window.__glimpse3d && window.__glimpse3d.toggleWireframe()"),
    });
    view.header_items.push(HeaderItem::Button {
        id: "m3d-grid".to_string(),
        icon: Some(IconToken::LayoutGrid),
        label: Some(tr(locale, "网格", "網格", "グリッド", "Grid").to_string()),
        tooltip: Some(
            tr(
                locale,
                "切换地面网格 (G)",
                "切換地面網格 (G)",
                "グリッド切替 (G)",
                "Toggle Ground Grid (G)",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: eval("window.__glimpse3d && window.__glimpse3d.toggleGrid()"),
    });
    view.header_items.push(HeaderItem::icon_btn(
        "m3d-spin",
        IconToken::RotateCw,
        tr(
            locale,
            "切换自动旋转",
            "切換自動旋轉",
            "自動回転を切替",
            "Toggle Auto-Rotate",
        ),
        false,
        eval("window.__glimpse3d && window.__glimpse3d.toggleAutoRotate()"),
    ));
    if !meta.animations.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "m3d-play".to_string(),
            icon: Some(IconToken::Play),
            label: Some(tr(locale, "动画", "動畫", "再生", "Anim").to_string()),
            tooltip: Some(
                tr(
                    locale,
                    "播放 / 暂停动画 (Space)",
                    "播放 / 暫停動畫 (Space)",
                    "アニメーション再生 / 一時停止 (Space)",
                    "Play / Pause Animation (Space)",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: eval("window.__glimpse3d && window.__glimpse3d.togglePlay()"),
        });
        if meta.animations.len() > 1 {
            view.header_items.push(HeaderItem::icon_btn(
                "m3d-next",
                IconToken::ChevronRight,
                tr(
                    locale,
                    "下一个动画片段",
                    "下一個動畫片段",
                    "次のアニメーションクリップ",
                    "Next Animation Clip",
                ),
                false,
                eval("window.__glimpse3d && window.__glimpse3d.nextClip()"),
            ));
        }
    }
    view.header_items.push(HeaderItem::icon_btn(
        "m3d-screenshot",
        IconToken::Camera,
        tr(
            locale,
            "保存 3D 截图 (PNG)",
            "儲存 3D 截圖 (PNG)",
            "3D スクリーンショットを保存 (PNG)",
            "Save 3D Screenshot (PNG)",
        ),
        false,
        eval("window.__glimpseSaveScreenshot && window.__glimpseSaveScreenshot()"),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "m3d-reset",
        IconToken::Refresh,
        tr(
            locale,
            "重置视角 (R)",
            "重設視角 (R)",
            "カメラをリセット (R)",
            "Reset Camera (R)",
        ),
        false,
        eval("window.__glimpse3d && window.__glimpse3d.resetCamera()"),
    ));

    populate_common_chrome(&mut view, probe, &meta, locale);
    Ok(view)
}

fn populate_common_chrome(
    view: &mut PluginView,
    probe: &FileProbe,
    meta: &Model3dMeta,
    locale: glimpse_plugin_sdk::Locale,
) {
    let mut st_fmt = StatusItem::left("m3d-fmt", meta.format_label.clone());
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if let Some(tris) = meta.triangles {
        let tris_unit = tr(locale, "三角面", "三角面", "三角", "tris");
        let mut st_tris = StatusItem::left("m3d-tris", format!("{tris} {tris_unit}"));
        st_tris.priority = 20;
        view.status_items.push(st_tris);
    }

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            meta.format_label.clone(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(m) = meta.meshes {
        kv.push((
            tr(locale, "网格数", "網格數", "メッシュ数", "Meshes").to_string(),
            m.to_string(),
        ));
    }
    if let Some(v) = meta.vertices {
        kv.push((
            tr(locale, "顶点数", "頂點數", "頂点数", "Vertices").to_string(),
            v.to_string(),
        ));
    }
    if let Some(t) = meta.triangles {
        kv.push((
            tr(locale, "三角面", "三角面", "三角形", "Triangles / Faces").to_string(),
            t.to_string(),
        ));
    }
    if let Some(mat) = meta.materials {
        kv.push((
            tr(locale, "材质数", "材質數", "マテリアル", "Materials").to_string(),
            mat.to_string(),
        ));
    }
    if !meta.animations.is_empty() {
        kv.push((
            tr(
                locale,
                "骨骼动画",
                "骨骼動畫",
                "アニメーション",
                "Animations",
            )
            .to_string(),
            meta.animations.join(", "),
        ));
    }
    if let Some((min_v, max_v)) = meta.bounds {
        kv.push((
            tr(locale, "包围盒尺寸", "包圍盒尺寸", "サイズ", "Bounding Box").to_string(),
            format!(
                "{:.2} × {:.2} × {:.2}",
                max_v[0] - min_v[0],
                max_v[1] - min_v[1],
                max_v[2] - min_v[2]
            ),
        ));
    }
    if let Some(generator) = &meta.generator {
        kv.push((
            tr(locale, "导出工具", "匯出工具", "生成ツール", "Generator").to_string(),
            generator.clone(),
        ));
    }
    for (k, v) in &meta.extra {
        kv.push((k.clone(), v.clone()));
    }

    view.inspector_sections.push(kv_section(
        "model3d-meta",
        tr(
            locale,
            "3D 模型信息",
            "3D 模型資訊",
            "3D モデル情報",
            "3D Model Info",
        ),
        20,
        kv,
    ));
}

export_open_plugin!("dev.glimpse.model3d", open_model3d);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_valid_threejs_bundle_and_opens_vrm_stl_obj_and_dxf() {
        assert!(three_viewer_js().contains("__glimpseInit3d"));

        let dir = std::env::temp_dir().join(format!("glimpse-3d-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. VRM / GLB with VRM metadata + 2 animations
        let json = r#"{"asset":{"version":"2.0","generator":"Blender"},"meshes":[{}],"materials":[{},{}],"animations":[{"name":"Idle"},{"name":"Walk"}],"extensions":{"VRM":{"meta":{"title":"Avatar","author":"Glimpse"}}}}"#;
        let mut json_bytes = json.as_bytes().to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total_len = (12 + 8 + json_bytes.len()) as u32;
        let mut glb = Vec::new();
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json_bytes);
        let vrm_path = dir.join("char.vrm");
        std::fs::write(&vrm_path, glb).unwrap();

        let vrm_probe = FileProbe::from_path(&vrm_path).unwrap();
        let vrm_view = open_model3d(
            &vrm_probe,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(
            &vrm_view.body,
            UiNode::WebFrame {
                source: WebFrameSource::Html { html },
                ..
            } if html.contains("__save_base64__") && html.contains("preserveDrawingBuffer")
        ));
        assert!(
            vrm_view
                .header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "m3d-screenshot"))
        );
        assert!(
            vrm_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("VRM 0.x")
        );
        assert!(
            vrm_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("2 anims")
        );

        // 2. Binary STL with 1 triangle
        let mut stl = vec![0u8; 84 + 50];
        stl[80..84].copy_from_slice(&1u32.to_le_bytes());
        stl[84 + 24..84 + 28].copy_from_slice(&10.0f32.to_le_bytes());
        let stl_path = dir.join("part.stl");
        std::fs::write(&stl_path, stl).unwrap();
        let stl_probe = FileProbe::from_path(&stl_path).unwrap();
        let stl_view = open_model3d(
            &stl_probe,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            stl_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 tris")
        );

        // 3. DXF -> native SVG MediaStage
        let dxf = "0\nSECTION\n2\nENTITIES\n0\nLINE\n10\n0\n20\n0\n11\n100\n21\n50\n0\nCIRCLE\n10\n50\n20\n25\n40\n10\n0\nENDSEC\n0\nEOF\n";
        let dxf_path = dir.join("plan.dxf");
        std::fs::write(&dxf_path, dxf).unwrap();
        let dxf_probe = FileProbe::from_path(&dxf_path).unwrap();
        let dxf_view = open_model3d(
            &dxf_probe,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match &dxf_view.body {
            UiNode::MediaStage {
                source: MediaSource::SvgMarkup { xml },
                ..
            } => {
                assert!(xml.contains("<line"));
                assert!(xml.contains("<circle"));
            }
            other => panic!("expected DXF SvgMarkup MediaStage, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
