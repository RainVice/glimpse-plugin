use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

use glimpse_plugin_common::{
    io::{decode_text_auto, read_bounded},
    zip_util::read_zip_entry_bounded,
};
use glimpse_plugin_sdk::CancelToken;
use quick_xml::{Reader, events::Event};
use serde_json::Value;
use zip::ZipArchive;

#[derive(Debug, Default)]
pub struct Model3dMeta {
    pub format_label: String,
    pub vertices: Option<u64>,
    pub triangles: Option<u64>,
    pub meshes: Option<usize>,
    pub materials: Option<usize>,
    pub animations: Vec<String>,
    pub generator: Option<String>,
    pub mtl_name: Option<String>,
    pub bounds: Option<([f32; 3], [f32; 3])>,
    pub extra: Vec<(String, String)>,
}

pub fn probe_model_meta(path: &Path, ext: &str, cancel: &CancelToken) -> Model3dMeta {
    match ext {
        "glb" | "vrm" => probe_glb(path, ext == "vrm"),
        "gltf" => probe_gltf(path, cancel),
        "stl" => probe_stl(path),
        "obj" => probe_obj(path),
        "ply" => probe_ply(path),
        "3mf" => probe_3mf(path),
        "fbx" => probe_fbx(path),
        "dae" => probe_dae(path, cancel),
        "dxf" => Model3dMeta {
            format_label: "AutoCAD DXF".to_string(),
            ..Default::default()
        },
        _ => Model3dMeta {
            format_label: ext.to_ascii_uppercase(),
            ..Default::default()
        },
    }
}

fn probe_glb(path: &Path, is_vrm: bool) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: if is_vrm {
            "VRM Avatar (glTF 2.0)".to_string()
        } else {
            "glTF Binary (GLB)".to_string()
        },
        ..Default::default()
    };
    let Ok(mut f) = File::open(path) else {
        return meta;
    };
    let mut hdr = [0u8; 20];
    if f.read_exact(&mut hdr).is_err() || &hdr[0..4] != b"glTF" {
        return meta;
    }
    let version = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let chunk_len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
    let chunk_type = &hdr[16..20];
    meta.extra
        .push(("glTF Version".to_string(), format!("{version}.0")));

    if chunk_type == b"JSON" && chunk_len > 0 && chunk_len <= 8 * 1024 * 1024 {
        let mut json_buf = vec![0u8; chunk_len];
        if f.read_exact(&mut json_buf).is_ok()
            && let Ok(v) = serde_json::from_slice::<Value>(&json_buf)
        {
            populate_gltf_json(&v, &mut meta);
        }
    }
    meta
}

fn probe_gltf(path: &Path, cancel: &CancelToken) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "glTF 2.0 JSON".to_string(),
        ..Default::default()
    };
    if let Ok((bytes, _)) = read_bounded(path, 8 * 1024 * 1024, cancel)
        && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
    {
        populate_gltf_json(&v, &mut meta);
    }
    meta
}

fn populate_gltf_json(v: &Value, meta: &mut Model3dMeta) {
    if let Some(generator) = v.pointer("/asset/generator").and_then(Value::as_str) {
        meta.generator = Some(generator.to_string());
    }
    if let Some(arr) = v.get("meshes").and_then(Value::as_array) {
        meta.meshes = Some(arr.len());
    }
    if let Some(arr) = v.get("materials").and_then(Value::as_array) {
        meta.materials = Some(arr.len());
    }
    if let Some(anims) = v.get("animations").and_then(Value::as_array) {
        for (i, a) in anims.iter().enumerate() {
            let name = a
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("Clip {}", i + 1));
            meta.animations.push(name);
        }
    }
    if let Some(nodes) = v.get("nodes").and_then(Value::as_array) {
        meta.extra
            .push(("Nodes".to_string(), nodes.len().to_string()));
    }

    // VRM 0.x metadata
    if let Some(vrm) = v.pointer("/extensions/VRM/meta") {
        meta.format_label = "VRM 0.x Avatar".to_string();
        for (key, lbl) in [
            ("title", "VRM Title"),
            ("author", "VRM Author"),
            ("version", "VRM Version"),
            ("licenseName", "VRM License"),
        ] {
            if let Some(val) = vrm.get(key).and_then(Value::as_str)
                && !val.trim().is_empty()
            {
                meta.extra.push((lbl.to_string(), val.to_string()));
            }
        }
    }
    // VRM 1.0 metadata
    if let Some(vrm1) = v.pointer("/extensions/VRMC_vrm/meta") {
        meta.format_label = "VRM 1.0 Avatar".to_string();
        if let Some(name) = vrm1.get("name").and_then(Value::as_str) {
            meta.extra.push(("VRM Name".to_string(), name.to_string()));
        }
        if let Some(authors) = vrm1.get("authors").and_then(Value::as_array) {
            let joined: Vec<&str> = authors.iter().filter_map(Value::as_str).collect();
            if !joined.is_empty() {
                meta.extra
                    .push(("VRM Authors".to_string(), joined.join(", ")));
            }
        }
        if let Some(lic) = vrm1.get("licenseUrl").and_then(Value::as_str) {
            meta.extra
                .push(("VRM License".to_string(), lic.to_string()));
        }
    }
}

fn probe_stl(path: &Path) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "STL Mesh".to_string(),
        ..Default::default()
    };
    let Ok(mut f) = File::open(path) else {
        return meta;
    };
    let Ok(file_len) = f.metadata().map(|m| m.len()) else {
        return meta;
    };
    if file_len < 84 {
        return meta;
    }
    let mut hdr = [0u8; 84];
    if f.read_exact(&mut hdr).is_err() {
        return meta;
    }
    let tri_count = u32::from_le_bytes([hdr[80], hdr[81], hdr[82], hdr[83]]) as u64;
    if 84 + tri_count * 50 == file_len {
        meta.format_label = "STL (Binary)".to_string();
        meta.triangles = Some(tri_count);
        meta.vertices = Some(tri_count * 3);

        // Compute bounding box for up to 200k triangles quickly
        if tri_count > 0 && tri_count <= 200_000 {
            let mut min_v = [f32::INFINITY; 3];
            let mut max_v = [f32::NEG_INFINITY; 3];
            let mut buf = [0u8; 50];
            for _ in 0..tri_count {
                if f.read_exact(&mut buf).is_err() {
                    break;
                }
                for v in 0..3 {
                    let off = 12 + v * 12;
                    let x =
                        f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
                    let y = f32::from_le_bytes([
                        buf[off + 4],
                        buf[off + 5],
                        buf[off + 6],
                        buf[off + 7],
                    ]);
                    let z = f32::from_le_bytes([
                        buf[off + 8],
                        buf[off + 9],
                        buf[off + 10],
                        buf[off + 11],
                    ]);
                    if x.is_finite() && y.is_finite() && z.is_finite() {
                        min_v[0] = min_v[0].min(x);
                        min_v[1] = min_v[1].min(y);
                        min_v[2] = min_v[2].min(z);
                        max_v[0] = max_v[0].max(x);
                        max_v[1] = max_v[1].max(y);
                        max_v[2] = max_v[2].max(z);
                    }
                }
            }
            if min_v[0].is_finite() {
                meta.bounds = Some((min_v, max_v));
            }
        }
    } else if hdr.starts_with(b"solid") {
        meta.format_label = "STL (ASCII)".to_string();
    }
    meta
}

fn probe_obj(path: &Path) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "Wavefront OBJ".to_string(),
        ..Default::default()
    };
    let Ok(file) = File::open(path) else {
        return meta;
    };
    let reader = BufReader::new(file.take(16 * 1024 * 1024));
    let mut verts = 0u64;
    let mut faces = 0u64;
    let mut groups = 0usize;
    for line in reader.lines().map_while(Result::ok) {
        let t = line.trim();
        if t.starts_with("v ") {
            verts += 1;
        } else if t.starts_with("f ") {
            faces += 1;
        } else if t.starts_with("o ") || t.starts_with("g ") {
            groups += 1;
        } else if meta.mtl_name.is_none()
            && let Some(rest) = t.strip_prefix("mtllib ")
        {
            let mtl = rest.trim();
            if !mtl.is_empty() && !mtl.contains("..") && !mtl.starts_with('/') {
                meta.mtl_name = Some(mtl.to_string());
            }
        }
    }
    if verts > 0 {
        meta.vertices = Some(verts);
    }
    if faces > 0 {
        meta.triangles = Some(faces);
    }
    if groups > 0 {
        meta.meshes = Some(groups);
    }
    meta
}

fn probe_ply(path: &Path) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "Stanford PLY".to_string(),
        ..Default::default()
    };
    let Ok(file) = File::open(path) else {
        return meta;
    };
    let reader = BufReader::new(file.take(64 * 1024));
    for line in reader.lines().take(80).map_while(Result::ok) {
        let t = line.trim();
        if t == "end_header" {
            break;
        }
        if let Some(rest) = t.strip_prefix("format ") {
            meta.extra.push(("Encoding".to_string(), rest.to_string()));
        } else if let Some(rest) = t.strip_prefix("element vertex ") {
            meta.vertices = rest.trim().parse().ok();
        } else if let Some(rest) = t.strip_prefix("element face ") {
            meta.triangles = rest.trim().parse().ok();
        }
    }
    meta
}

fn probe_3mf(path: &Path) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "3MF Manufacturing Model".to_string(),
        ..Default::default()
    };
    let Ok(file) = File::open(path) else {
        return meta;
    };
    let Ok(mut zip) = ZipArchive::new(BufReader::with_capacity(64 * 1024, file)) else {
        return meta;
    };
    if let Ok(bytes) = read_zip_entry_bounded(&mut zip, "3D/3dmodel.model", 16 * 1024 * 1024) {
        let xml = String::from_utf8_lossy(&bytes);
        let mut reader = Reader::from_str(&xml);
        let mut verts = 0u64;
        let mut tris = 0u64;
        let mut meshes = 0usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => match e.local_name().as_ref() {
                    "mesh" => meshes += 1,
                    "vertex" => verts += 1,
                    "triangle" => tris += 1,
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if meshes > 0 {
            meta.meshes = Some(meshes);
        }
        if verts > 0 {
            meta.vertices = Some(verts);
        }
        if tris > 0 {
            meta.triangles = Some(tris);
        }
    }
    meta
}

fn probe_fbx(path: &Path) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "Autodesk FBX".to_string(),
        ..Default::default()
    };
    let Ok(mut f) = File::open(path) else {
        return meta;
    };
    let mut hdr = [0u8; 27];
    if f.read_exact(&mut hdr).is_ok() && hdr.starts_with(b"Kaydara FBX Binary") {
        let ver = u32::from_le_bytes([hdr[23], hdr[24], hdr[25], hdr[26]]);
        meta.format_label = format!("Autodesk FBX Binary (v{ver})");
    } else {
        meta.format_label = "Autodesk FBX (ASCII)".to_string();
    }
    meta
}

fn probe_dae(path: &Path, cancel: &CancelToken) -> Model3dMeta {
    let mut meta = Model3dMeta {
        format_label: "COLLADA DAE".to_string(),
        ..Default::default()
    };
    if let Ok((bytes, _)) = read_bounded(path, 512 * 1024, cancel) {
        let xml = String::from_utf8_lossy(&bytes);
        let mut reader = Reader::from_str(&xml);
        let mut tag = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e)) => tag = e.local_name().as_ref().to_ascii_lowercase(),
                Ok(Event::Text(ref t)) => {
                    let s = t.as_ref().trim();
                    if s.is_empty() {
                        continue;
                    }
                    if tag == "authoring_tool" && meta.generator.is_none() {
                        meta.generator = Some(s.to_string());
                    } else if tag == "up_axis" {
                        meta.extra.push(("Up Axis".to_string(), s.to_string()));
                    }
                }
                Ok(Event::End(ref e)) if e.local_name().as_ref().eq_ignore_ascii_case("asset") => {
                    break;
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }
    meta
}

/// Pure-Rust DXF 2D/3D wireframe projector producing a crisp SVG directly for `MediaStage`.
pub fn render_dxf_to_svg(
    path: &Path,
    dark_mode: bool,
    cancel: &CancelToken,
) -> anyhow::Result<(String, Model3dMeta)> {
    let (bytes, _) = read_bounded(path, 8 * 1024 * 1024, cancel)?;
    let (text, _) = decode_text_auto(&bytes);

    let mut lines_seg: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut circles: Vec<(f64, f64, f64)> = Vec::new();

    let mut iter = text.lines().map(str::trim);
    let mut in_entities = false;
    let mut entity = String::new();

    let mut x1 = 0.0f64;
    let mut y1 = 0.0f64;
    let mut x2 = 0.0f64;
    let mut y2 = 0.0f64;
    let mut r = 0.0f64;
    let mut poly_pts: Vec<(f64, f64)> = Vec::new();
    let mut cur_px: Option<f64> = None;

    let flush_entity = |entity: &str,
                        x1: f64,
                        y1: f64,
                        x2: f64,
                        y2: f64,
                        r: f64,
                        poly_pts: &mut Vec<(f64, f64)>,
                        lines_seg: &mut Vec<(f64, f64, f64, f64)>,
                        circles: &mut Vec<(f64, f64, f64)>| {
        if lines_seg.len() + circles.len() > 25_000 {
            poly_pts.clear();
            return;
        }
        match entity {
            "LINE" => lines_seg.push((x1, y1, x2, y2)),
            "CIRCLE" | "ARC" if r > 0.0 => circles.push((x1, y1, r)),
            "LWPOLYLINE" | "POLYLINE" => {
                for w in poly_pts.windows(2) {
                    lines_seg.push((w[0].0, w[0].1, w[1].0, w[1].1));
                }
            }
            _ => {}
        }
        poly_pts.clear();
    };

    while let (Some(code_str), Some(val)) = (iter.next(), iter.next()) {
        let Ok(code) = code_str.parse::<i32>() else {
            continue;
        };
        if code == 2 && val == "ENTITIES" {
            in_entities = true;
            continue;
        }
        if !in_entities {
            continue;
        }
        if code == 0 {
            flush_entity(
                &entity,
                x1,
                y1,
                x2,
                y2,
                r,
                &mut poly_pts,
                &mut lines_seg,
                &mut circles,
            );
            if val == "ENDSEC" || val == "EOF" {
                break;
            }
            entity = val.to_string();
            x1 = 0.0;
            y1 = 0.0;
            x2 = 0.0;
            y2 = 0.0;
            r = 0.0;
            cur_px = None;
            continue;
        }
        if let Ok(num) = val.parse::<f64>()
            && num.is_finite()
        {
            match (entity.as_str(), code) {
                ("LINE", 10) => x1 = num,
                ("LINE", 20) => y1 = num,
                ("LINE", 11) => x2 = num,
                ("LINE", 21) => y2 = num,
                ("CIRCLE" | "ARC", 10) => x1 = num,
                ("CIRCLE" | "ARC", 20) => y1 = num,
                ("CIRCLE" | "ARC", 40) => r = num,
                ("LWPOLYLINE", 10) => cur_px = Some(num),
                ("LWPOLYLINE", 20) => {
                    if let Some(px) = cur_px.take() {
                        poly_pts.push((px, num));
                    }
                }
                _ => {}
            }
        }
    }
    flush_entity(
        &entity,
        x1,
        y1,
        x2,
        y2,
        r,
        &mut poly_pts,
        &mut lines_seg,
        &mut circles,
    );

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(ax, ay, bx, by) in &lines_seg {
        min_x = min_x.min(ax).min(bx);
        min_y = min_y.min(ay).min(by);
        max_x = max_x.max(ax).max(bx);
        max_y = max_y.max(ay).max(by);
    }
    for &(cx, cy, cr) in &circles {
        min_x = min_x.min(cx - cr);
        min_y = min_y.min(cy - cr);
        max_x = max_x.max(cx + cr);
        max_y = max_y.max(cy + cr);
    }

    let (w, h, ox, oy) = if min_x.is_finite() && max_x >= min_x {
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let pad = span_x.max(span_y) * 0.06;
        (
            span_x + pad * 2.0,
            span_y + pad * 2.0,
            min_x - pad,
            max_y + pad,
        )
    } else {
        (100.0, 100.0, 0.0, 100.0)
    };

    let stroke_w = (w.max(h) / 500.0).max(0.15);
    let bg = if dark_mode { "#16171b" } else { "#f7f8fa" };
    let fg = if dark_mode { "#60a5fa" } else { "#1d4ed8" };

    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.3} {h:.3}" width="960" height="680"><rect width="100%" height="100%" fill="{bg}"/><g fill="none" stroke="{fg}" stroke-width="{stroke_w:.4}" stroke-linecap="round">"#
    );
    for &(ax, ay, bx, by) in &lines_seg {
        let _ = std::fmt::Write::write_fmt(
            &mut svg,
            format_args!(
                r#"<line x1="{:.3}" y1="{:.3}" x2="{:.3}" y2="{:.3}"/>"#,
                ax - ox,
                oy - ay,
                bx - ox,
                oy - by
            ),
        );
    }
    for &(cx, cy, cr) in &circles {
        let _ = std::fmt::Write::write_fmt(
            &mut svg,
            format_args!(
                r#"<circle cx="{:.3}" cy="{:.3}" r="{:.3}"/>"#,
                cx - ox,
                oy - cy,
                cr
            ),
        );
    }
    svg.push_str("</g></svg>");

    let mut meta = Model3dMeta {
        format_label: "AutoCAD DXF".to_string(),
        ..Default::default()
    };
    meta.extra
        .push(("Line Segments".to_string(), lines_seg.len().to_string()));
    meta.extra
        .push(("Circles / Arcs".to_string(), circles.len().to_string()));
    Ok((svg, meta))
}
