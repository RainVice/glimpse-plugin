use std::{collections::HashMap, io::Read};

use flate2::read::DeflateDecoder;
use glimpse_plugin_common::ui::base64_decode;
use glimpse_plugin_sdk::ImageFormatKind;
use quick_xml::{Reader, events::Event as XmlEvent};
use serde_json::Value;

const MAX_INFLATED_DRAWIO_BYTES: usize = 2 * 1024 * 1024;
const MAX_NOTEBOOK_IMAGE_BYTES: usize = 8 * 1024 * 1024;

pub struct ConvertedDocument {
    pub format_label: &'static str,
    pub source_language: &'static str,
    pub markdown: String,
    pub blobs: HashMap<String, (Vec<u8>, ImageFormatKind)>,
    pub inline_svgs: HashMap<String, String>,
    pub extra_inspector: Vec<(String, String)>,
}

pub fn convert_to_markdown(ext: &str, raw: &str) -> ConvertedDocument {
    match ext {
        "mmd" | "mermaid" => ConvertedDocument {
            format_label: "Mermaid",
            source_language: "mermaid",
            markdown: format!("```mermaid\n{}\n```\n", raw.trim()),
            blobs: HashMap::new(),
            inline_svgs: HashMap::new(),
            extra_inspector: Vec::new(),
        },
        "drawio" => convert_drawio(raw),
        "dot" | "gv" => convert_graphviz_dot(raw),
        "puml" | "plantuml" => convert_plantuml(raw),
        "ipynb" => convert_ipynb(raw),
        "adoc" | "asciidoc" => ConvertedDocument {
            format_label: "AsciiDoc",
            source_language: "asciidoc",
            markdown: convert_asciidoc_to_md(raw),
            blobs: HashMap::new(),
            inline_svgs: HashMap::new(),
            extra_inspector: Vec::new(),
        },
        "rst" => ConvertedDocument {
            format_label: "reStructuredText",
            source_language: "rst",
            markdown: convert_rst_to_md(raw),
            blobs: HashMap::new(),
            inline_svgs: HashMap::new(),
            extra_inspector: Vec::new(),
        },
        _ => ConvertedDocument {
            format_label: "Markdown",
            source_language: "md",
            markdown: raw.to_string(),
            blobs: HashMap::new(),
            inline_svgs: HashMap::new(),
            extra_inspector: Vec::new(),
        },
    }
}

fn sanitize_mermaid_id(raw: &str, fallback_idx: usize) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        format!("n{fallback_idx}_{out}")
    } else {
        out
    }
}

fn escape_mermaid_label(raw: &str) -> String {
    strip_html_tags(raw)
        .replace(['\r', '\n'], " ")
        .replace('"', "'")
        .replace(['[', ']', '(', ')', '{', '}', '|', '<', '>'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct DrawioCell {
    id: String,
    label: String,
    vertex: bool,
    edge: bool,
    source: Option<String>,
    target: Option<String>,
}

fn parse_mx_cells(xml: &str) -> Vec<DrawioCell> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut cells = Vec::new();

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(ref e) | XmlEvent::Empty(ref e))
                if e.local_name().as_ref().eq_ignore_ascii_case("mxCell") =>
            {
                let mut id = String::new();
                let mut label = String::new();
                let mut vertex = false;
                let mut edge = false;
                let mut source = None;
                let mut target = None;
                for attr in e.attributes().flatten() {
                    let key = attr.key.local_name();
                    let val = attr
                        .normalized_value(quick_xml::XmlVersion::default())
                        .map(|c| c.into_owned())
                        .unwrap_or_default();
                    if key.as_ref().eq_ignore_ascii_case("id") {
                        id = val;
                    } else if key.as_ref().eq_ignore_ascii_case("value") {
                        label = val;
                    } else if key.as_ref().eq_ignore_ascii_case("vertex") {
                        vertex = val == "1";
                    } else if key.as_ref().eq_ignore_ascii_case("edge") {
                        edge = val == "1";
                    } else if key.as_ref().eq_ignore_ascii_case("source") && !val.is_empty() {
                        source = Some(val);
                    } else if key.as_ref().eq_ignore_ascii_case("target") && !val.is_empty() {
                        target = Some(val);
                    }
                }
                if !id.is_empty() && (vertex || edge) {
                    cells.push(DrawioCell {
                        id,
                        label,
                        vertex,
                        edge,
                        source,
                        target,
                    });
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
    }
    cells
}

fn inflate_drawio_diagram(encoded: &str) -> Option<String> {
    let compressed = base64_decode(encoded, MAX_INFLATED_DRAWIO_BYTES)?;
    let mut decoder = DeflateDecoder::new(&compressed[..]);
    let mut out = Vec::new();
    decoder
        .by_ref()
        .take((MAX_INFLATED_DRAWIO_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() > MAX_INFLATED_DRAWIO_BYTES {
        return None;
    }
    let decoded = String::from_utf8_lossy(&out);
    Some(percent_decode(&decoded))
}

fn convert_drawio(raw: &str) -> ConvertedDocument {
    let mut reader = Reader::from_str(raw);
    reader.config_mut().trim_text(true);
    let mut pages: Vec<(String, Vec<DrawioCell>)> = Vec::new();
    let mut current_page_name = String::new();
    let mut current_text = String::new();
    let mut in_diagram = false;
    let mut has_inline_cells = false;

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(ref e)) => {
                if e.local_name().as_ref().eq_ignore_ascii_case("diagram") {
                    in_diagram = true;
                    current_text.clear();
                    current_page_name = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref().eq_ignore_ascii_case("name"))
                        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::default()).ok())
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|| format!("Page {}", pages.len() + 1));
                } else if e.local_name().as_ref().eq_ignore_ascii_case("mxCell") {
                    has_inline_cells = true;
                }
            }
            Ok(XmlEvent::Empty(ref e))
                if e.local_name().as_ref().eq_ignore_ascii_case("mxCell") =>
            {
                has_inline_cells = true;
            }
            Ok(XmlEvent::Text(ref t)) if in_diagram && !has_inline_cells => {
                current_text.push_str(t.as_ref());
            }
            Ok(XmlEvent::End(ref e)) if e.local_name().as_ref().eq_ignore_ascii_case("diagram") => {
                in_diagram = false;
                if !current_text.trim().is_empty()
                    && let Some(inflated) = inflate_drawio_diagram(current_text.trim())
                {
                    let cells = parse_mx_cells(&inflated);
                    pages.push((current_page_name.clone(), cells));
                }
                current_text.clear();
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
    }

    if pages.is_empty() {
        let cells = parse_mx_cells(raw);
        if !cells.is_empty() {
            pages.push(("Diagram".to_string(), cells));
        }
    }

    let mut total_nodes = 0usize;
    let mut total_edges = 0usize;
    let mut md = String::new();

    for (page_idx, (title, cells)) in pages.iter().enumerate() {
        if pages.len() > 1 || !title.is_empty() {
            md.push_str(&format!("# {title}\n\n"));
        }

        let mut id_map: HashMap<&str, String> = HashMap::new();
        let mut vertices = Vec::new();
        let mut edges = Vec::new();

        for (idx, cell) in cells.iter().enumerate() {
            if cell.vertex {
                let mid = sanitize_mermaid_id(&cell.id, page_idx * 1000 + idx);
                let label = escape_mermaid_label(&cell.label);
                let display = if label.is_empty() {
                    cell.id.clone()
                } else {
                    label
                };
                id_map.insert(&cell.id, mid.clone());
                vertices.push((mid, display));
            } else if cell.edge
                && let (Some(src), Some(dst)) = (&cell.source, &cell.target)
            {
                edges.push((
                    src.as_str(),
                    dst.as_str(),
                    escape_mermaid_label(&cell.label),
                ));
            }
        }

        total_nodes += vertices.len();
        total_edges += edges.len();

        if !vertices.is_empty() || !edges.is_empty() {
            md.push_str("```mermaid\nflowchart TD\n");
            for (mid, label) in vertices.iter().take(80) {
                md.push_str(&format!("    {mid}[\"{label}\"]\n"));
            }
            for (src, dst, label) in edges.iter().take(120) {
                let Some(s_id) = id_map.get(src) else {
                    continue;
                };
                let Some(t_id) = id_map.get(dst) else {
                    continue;
                };
                if label.is_empty() {
                    md.push_str(&format!("    {s_id} --> {t_id}\n"));
                } else {
                    md.push_str(&format!("    {s_id} -->|\"{label}\"| {t_id}\n"));
                }
            }
            md.push_str("```\n\n");
        }
    }

    if md.is_empty() {
        md = format!("```xml\n{}\n```\n", raw.trim());
    }

    ConvertedDocument {
        format_label: "Draw.io",
        source_language: "xml",
        markdown: md,
        blobs: HashMap::new(),
        inline_svgs: HashMap::new(),
        extra_inspector: vec![
            ("Pages".to_string(), pages.len().max(1).to_string()),
            ("Nodes".to_string(), total_nodes.to_string()),
            ("Edges".to_string(), total_edges.to_string()),
        ],
    }
}

fn convert_graphviz_dot(raw: &str) -> ConvertedDocument {
    let mut direction = "TD";
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut edges: Vec<(String, String, Option<String>, bool)> = Vec::new();

    // Strip outer `digraph Name { ... }` wrapper if present so single-line DOT works too.
    let body = if let (Some(open), Some(close)) = (raw.find('{'), raw.rfind('}'))
        && close > open
    {
        &raw[open + 1..close]
    } else {
        raw
    };

    for raw_stmt in body.split(['\n', ';']) {
        let line = raw_stmt.split("//").next().unwrap_or("").trim();
        if line.is_empty()
            || line.starts_with("/*")
            || line.starts_with('*')
            || line.starts_with('#')
            || line == "{"
            || line == "}"
        {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("rankdir") && (lower.contains("lr") || lower.contains("rl")) {
            direction = "LR";
            continue;
        }
        if lower.starts_with("digraph ")
            || lower.starts_with("graph ")
            || lower.starts_with("strict ")
            || lower.starts_with("subgraph ")
            || lower.starts_with("node ")
            || lower.starts_with("edge ")
            || lower.starts_with("graph[")
            || lower.starts_with("node[")
            || lower.starts_with("edge[")
        {
            continue;
        }

        let (stmt, attr_label) = split_dot_attrs(line);
        let arrow = if stmt.contains("->") {
            Some(("->", true))
        } else if stmt.contains("--") {
            Some(("--", false))
        } else {
            None
        };

        if let Some((sep, directed)) = arrow {
            let parts: Vec<String> = stmt
                .split(sep)
                .map(|p| p.trim().trim_matches('"').to_string())
                .filter(|p| !p.is_empty())
                .collect();
            for pair in parts.windows(2) {
                edges.push((
                    pair[0].clone(),
                    pair[1].clone(),
                    attr_label.clone(),
                    directed,
                ));
            }
        } else if let Some(lbl) = attr_label {
            let id = stmt.trim().trim_matches('"').to_string();
            if !id.is_empty() && !id.contains(' ') {
                labels.insert(id, lbl);
            }
        }
    }

    let md = if !edges.is_empty() || !labels.is_empty() {
        let mut out = format!("```mermaid\nflowchart {direction}\n");
        let mut id_counter = 0usize;
        let mut norm_id = |name: &str| -> String {
            id_counter += 1;
            sanitize_mermaid_id(name, id_counter)
        };
        let mut id_map: HashMap<String, String> = HashMap::new();
        for (id, lbl) in &labels {
            let mid = norm_id(id);
            out.push_str(&format!("    {mid}[\"{}\"]\n", escape_mermaid_label(lbl)));
            id_map.insert(id.clone(), mid);
        }
        for (src, dst, lbl, directed) in edges.iter().take(120) {
            let s_id = id_map
                .entry(src.clone())
                .or_insert_with(|| sanitize_mermaid_id(src, 1))
                .clone();
            let t_id = id_map
                .entry(dst.clone())
                .or_insert_with(|| sanitize_mermaid_id(dst, 2))
                .clone();
            let s_expr = if labels.contains_key(src) {
                s_id.clone()
            } else {
                format!("{s_id}[\"{}\"]", escape_mermaid_label(src))
            };
            let t_expr = if labels.contains_key(dst) {
                t_id.clone()
            } else {
                format!("{t_id}[\"{}\"]", escape_mermaid_label(dst))
            };
            let link = if *directed { "-->" } else { "---" };
            if let Some(l) = lbl {
                out.push_str(&format!(
                    "    {s_expr} {link}|\"{}\"| {t_expr}\n",
                    escape_mermaid_label(l)
                ));
            } else {
                out.push_str(&format!("    {s_expr} {link} {t_expr}\n"));
            }
        }
        out.push_str("```\n");
        out
    } else {
        format!("```dot\n{}\n```\n", raw.trim())
    };

    ConvertedDocument {
        format_label: "Graphviz DOT",
        source_language: "dot",
        markdown: md,
        blobs: HashMap::new(),
        inline_svgs: HashMap::new(),
        extra_inspector: vec![("Edges".to_string(), edges.len().to_string())],
    }
}

fn split_dot_attrs(line: &str) -> (&str, Option<String>) {
    let Some(start) = line.find('[') else {
        return (line, None);
    };
    let Some(end) = line.rfind(']') else {
        return (line, None);
    };
    if end <= start {
        return (line, None);
    }
    let attrs = &line[start + 1..end];
    let mut label = None;
    let lower = attrs.to_ascii_lowercase();
    if let Some(pos) = lower.find("label") {
        let rest = attrs[pos + 5..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let val = after_eq.trim_start();
            if let Some(quoted) = val.strip_prefix('"') {
                if let Some(q_end) = quoted.find('"') {
                    label = Some(quoted[..q_end].to_string());
                }
            } else {
                let end_tok = val
                    .find(|c: char| c == ',' || c == ';' || c.is_whitespace())
                    .unwrap_or(val.len());
                if end_tok > 0 {
                    label = Some(val[..end_tok].to_string());
                }
            }
        }
    }
    (&line[..start], label)
}

fn convert_plantuml(raw: &str) -> ConvertedDocument {
    let mut is_sequence = false;
    let mut seq_lines = Vec::new();
    let mut flow_edges: Vec<(String, String, String)> = Vec::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('\'')
            || line.starts_with("@start")
            || line.starts_with("@end")
            || line.starts_with("skinparam")
            || line.starts_with("title ")
        {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("participant ") || lower.starts_with("actor ") {
            is_sequence = true;
            seq_lines.push(format!("    {line}"));
            continue;
        }

        if let Some((lhs, rhs, arrow)) = split_puml_arrow(line) {
            let (target, label) = match rhs.split_once(':') {
                Some((t, msg)) => (t.trim(), msg.trim()),
                None => (rhs.trim(), ""),
            };
            let source = lhs.trim().trim_matches('"');
            let target = target.trim_matches('"');
            if !source.is_empty() && !target.is_empty() {
                if !label.is_empty() && (arrow.contains("->") || arrow.contains("-->")) {
                    is_sequence = true;
                    let m_arrow = if arrow.contains("--") { "-->>" } else { "->>" };
                    seq_lines.push(format!(
                        "    {} {m_arrow} {}: {}",
                        sanitize_mermaid_id(source, 1),
                        sanitize_mermaid_id(target, 2),
                        escape_mermaid_label(label)
                    ));
                }
                flow_edges.push((source.to_string(), target.to_string(), label.to_string()));
            }
        }
    }

    let md = if is_sequence && !seq_lines.is_empty() {
        format!(
            "```mermaid\nsequenceDiagram\n{}\n```\n",
            seq_lines.join("\n")
        )
    } else if !flow_edges.is_empty() {
        let mut out = String::from("```mermaid\nflowchart TD\n");
        for (i, (src, dst, lbl)) in flow_edges.iter().take(120).enumerate() {
            let s_id = sanitize_mermaid_id(src, i * 2);
            let t_id = sanitize_mermaid_id(dst, i * 2 + 1);
            let s_lbl = escape_mermaid_label(src);
            let t_lbl = escape_mermaid_label(dst);
            if lbl.is_empty() {
                out.push_str(&format!(
                    "    {s_id}[\"{s_lbl}\"] --> {t_id}[\"{t_lbl}\"]\n"
                ));
            } else {
                out.push_str(&format!(
                    "    {s_id}[\"{s_lbl}\"] -->|\"{}\"| {t_id}[\"{t_lbl}\"]\n",
                    escape_mermaid_label(lbl)
                ));
            }
        }
        out.push_str("```\n");
        out
    } else {
        format!("```plantuml\n{}\n```\n", raw.trim())
    };

    ConvertedDocument {
        format_label: "PlantUML",
        source_language: "plantuml",
        markdown: md,
        blobs: HashMap::new(),
        inline_svgs: HashMap::new(),
        extra_inspector: Vec::new(),
    }
}

fn split_puml_arrow(line: &str) -> Option<(&str, &str, &'static str)> {
    for arrow in ["-->", "->", "<--", "<-", "..>", "<..", "--"] {
        if let Some((lhs, rhs)) = line.split_once(arrow) {
            return Some((lhs, rhs, arrow));
        }
    }
    None
}

fn json_string_or_lines(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn convert_ipynb(raw: &str) -> ConvertedDocument {
    let mut blobs = HashMap::new();
    let mut inline_svgs = HashMap::new();
    let mut extra_inspector = Vec::new();

    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return ConvertedDocument {
            format_label: "Jupyter Notebook",
            source_language: "json",
            markdown: format!("```json\n{}\n```\n", raw.trim()),
            blobs,
            inline_svgs,
            extra_inspector,
        };
    };

    let lang = root
        .pointer("/metadata/kernelspec/language")
        .or_else(|| root.pointer("/metadata/language_info/name"))
        .and_then(Value::as_str)
        .unwrap_or("python");
    if let Some(kernel) = root
        .pointer("/metadata/kernelspec/display_name")
        .and_then(Value::as_str)
    {
        extra_inspector.push(("Kernel".to_string(), kernel.to_string()));
    }

    let cells = root
        .get("cells")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    extra_inspector.push(("Cells".to_string(), cells.len().to_string()));

    let mut md = String::new();
    let mut media_idx = 0usize;

    for (idx, cell) in cells.iter().enumerate() {
        let cell_type = cell
            .get("cell_type")
            .and_then(Value::as_str)
            .unwrap_or("code");
        let source = cell
            .get("source")
            .map(json_string_or_lines)
            .unwrap_or_default();

        match cell_type {
            "markdown" => {
                md.push_str(source.trim_end());
                md.push_str("\n\n");
            }
            "raw" => {
                if !source.trim().is_empty() {
                    md.push_str("```text\n");
                    md.push_str(source.trim_end());
                    md.push_str("\n```\n\n");
                }
            }
            _ => {
                let exec = cell
                    .get("execution_count")
                    .and_then(Value::as_i64)
                    .map(|n| format!("In [{n}]"))
                    .unwrap_or_else(|| format!("Cell {}", idx + 1));
                md.push_str(&format!("`{exec}`\n\n"));
                md.push_str(&format!("```{lang}\n{}\n```\n\n", source.trim_end()));

                if let Some(outputs) = cell.get("outputs").and_then(Value::as_array) {
                    for out in outputs {
                        let out_type = out.get("output_type").and_then(Value::as_str).unwrap_or("");
                        match out_type {
                            "stream" => {
                                let text = out
                                    .get("text")
                                    .map(json_string_or_lines)
                                    .unwrap_or_default();
                                if !text.trim().is_empty() {
                                    md.push_str("```text\n");
                                    md.push_str(text.trim_end());
                                    md.push_str("\n```\n\n");
                                }
                            }
                            "error" => {
                                let ename =
                                    out.get("ename").and_then(Value::as_str).unwrap_or("Error");
                                let evalue =
                                    out.get("evalue").and_then(Value::as_str).unwrap_or("");
                                md.push_str(&format!("> **{ename}**: {evalue}\n\n"));
                            }
                            "display_data" | "execute_result" => {
                                let Some(data) = out.get("data").and_then(Value::as_object) else {
                                    continue;
                                };
                                let mut emitted_media = false;
                                if let Some(svg_val) = data.get("image/svg+xml") {
                                    let svg = json_string_or_lines(svg_val);
                                    if svg.contains("<svg") {
                                        media_idx += 1;
                                        let key = format!("nb-svg-{media_idx}");
                                        inline_svgs.insert(key.clone(), svg);
                                        md.push_str(&format!("![Output](glimpse-svg://{key})\n\n"));
                                        emitted_media = true;
                                    }
                                } else if let Some(png_val) = data.get("image/png") {
                                    let b64 = json_string_or_lines(png_val);
                                    if let Some(bytes) =
                                        base64_decode(&b64, MAX_NOTEBOOK_IMAGE_BYTES)
                                    {
                                        media_idx += 1;
                                        let key = format!("nb-img-{media_idx}");
                                        blobs.insert(key.clone(), (bytes, ImageFormatKind::Png));
                                        md.push_str(&format!(
                                            "![Output](glimpse-blob://{key})\n\n"
                                        ));
                                        emitted_media = true;
                                    }
                                } else if let Some(jpg_val) = data.get("image/jpeg") {
                                    let b64 = json_string_or_lines(jpg_val);
                                    if let Some(bytes) =
                                        base64_decode(&b64, MAX_NOTEBOOK_IMAGE_BYTES)
                                    {
                                        media_idx += 1;
                                        let key = format!("nb-img-{media_idx}");
                                        blobs.insert(key.clone(), (bytes, ImageFormatKind::Jpeg));
                                        md.push_str(&format!(
                                            "![Output](glimpse-blob://{key})\n\n"
                                        ));
                                        emitted_media = true;
                                    }
                                }
                                if !emitted_media && let Some(plain) = data.get("text/plain") {
                                    let text = json_string_or_lines(plain);
                                    if !text.trim().is_empty() {
                                        md.push_str("```text\n");
                                        md.push_str(text.trim_end());
                                        md.push_str("\n```\n\n");
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    ConvertedDocument {
        format_label: "Jupyter Notebook",
        source_language: "json",
        markdown: md,
        blobs,
        inline_svgs,
        extra_inspector,
    }
}

fn convert_asciidoc_to_md(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 64);
    let mut in_listing = false;
    let mut pending_lang: Option<String> = None;
    let mut in_table = false;
    let mut table_rows: Vec<Vec<String>> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();

        if trimmed == "----" || trimmed == "...." {
            if in_listing {
                out.push_str("```\n\n");
                in_listing = false;
            } else {
                let lang = pending_lang.take().unwrap_or_default();
                out.push_str(&format!("```{lang}\n"));
                in_listing = true;
            }
            continue;
        }
        if in_listing {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        if trimmed == "|===" {
            if in_table {
                emit_md_table(&mut out, &table_rows);
                table_rows.clear();
                in_table = false;
            } else {
                in_table = true;
            }
            continue;
        }
        if in_table {
            if let Some(rest) = trimmed.strip_prefix('|') {
                let cells: Vec<String> = rest.split('|').map(|c| c.trim().to_string()).collect();
                if !cells.is_empty() {
                    table_rows.push(cells);
                }
            }
            continue;
        }

        if let Some(inner) = trimmed
            .strip_prefix("[source,")
            .and_then(|s| s.strip_suffix(']'))
        {
            pending_lang = Some(inner.split(',').next().unwrap_or("").trim().to_string());
            continue;
        }
        if trimmed == "[source]" {
            pending_lang = Some(String::new());
            continue;
        }
        if trimmed.starts_with("//") || (trimmed.starts_with(':') && trimmed.ends_with(':')) {
            continue;
        }

        // Headings: = H1, == H2, ..., ====== H6
        let eq_count = trimmed.bytes().take_while(|&b| b == b'=').count();
        if (1..=6).contains(&eq_count) && trimmed.as_bytes().get(eq_count) == Some(&b' ') {
            out.push_str(&"#".repeat(eq_count));
            out.push_str(&trimmed[eq_count..]);
            out.push_str("\n\n");
            continue;
        }

        // Unordered lists (*, **, ***)
        let star_count = trimmed.bytes().take_while(|&b| b == b'*').count();
        if (1..=5).contains(&star_count) && trimmed.as_bytes().get(star_count) == Some(&b' ') {
            out.push_str(&"  ".repeat(star_count - 1));
            out.push_str("- ");
            out.push_str(trimmed[star_count + 1..].trim());
            out.push('\n');
            continue;
        }

        // Ordered lists (., ..)
        let dot_count = trimmed.bytes().take_while(|&b| b == b'.').count();
        if (1..=5).contains(&dot_count) && trimmed.as_bytes().get(dot_count) == Some(&b' ') {
            out.push_str(&"  ".repeat(dot_count - 1));
            out.push_str("1. ");
            out.push_str(trimmed[dot_count + 1..].trim());
            out.push('\n');
            continue;
        }

        // Image macro: image::path[alt]
        if let Some(rest) = trimmed.strip_prefix("image::")
            && let Some(bracket) = rest.find('[')
        {
            let src = rest[..bracket].trim();
            let alt = rest[bracket + 1..].trim_end_matches(']').trim();
            out.push_str(&format!("![{alt}]({src})\n\n"));
            continue;
        }

        // Admonitions: NOTE: / TIP: / WARNING: / IMPORTANT: / CAUTION:
        if let Some((tag, body)) = ["NOTE:", "TIP:", "IMPORTANT:", "WARNING:", "CAUTION:"]
            .iter()
            .find_map(|prefix| trimmed.strip_prefix(prefix).map(|b| (*prefix, b.trim())))
        {
            out.push_str(&format!("> **{tag}** {body}\n\n"));
            continue;
        }

        out.push_str(&convert_asciidoc_inline(line));
        out.push('\n');
    }

    if in_listing {
        out.push_str("```\n");
    }
    if in_table && !table_rows.is_empty() {
        emit_md_table(&mut out, &table_rows);
    }
    out
}

fn convert_asciidoc_inline(line: &str) -> String {
    // Convert link:url[label] -> [label](url)
    let mut s = line.to_string();
    while let Some(pos) = s.find("link:") {
        let rest = &s[pos + 5..];
        let Some(open) = rest.find('[') else {
            break;
        };
        let Some(close) = rest[open + 1..].find(']') else {
            break;
        };
        let url = &rest[..open];
        let label = &rest[open + 1..open + 1 + close];
        let label = if label.is_empty() { url } else { label };
        let replacement = format!("[{label}]({url})");
        s.replace_range(pos..pos + 5 + open + 1 + close + 1, &replacement);
    }
    s
}

fn emit_md_table(out: &mut String, rows: &[Vec<String>]) {
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
    for (r_idx, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..cols {
            let cell = row.get(c).map(String::as_str).unwrap_or("");
            out.push_str(&format!(" {cell} |"));
        }
        out.push('\n');
        if r_idx == 0 {
            out.push('|');
            for _ in 0..cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out.push('\n');
}

fn is_rst_underline(line: &str) -> Option<char> {
    let t = line.trim();
    if t.len() < 3 {
        return None;
    }
    let first = t.chars().next()?;
    if matches!(first, '=' | '-' | '~' | '^' | '"' | '\'' | '#' | '*' | '+')
        && t.chars().all(|c| c == first)
    {
        Some(first)
    } else {
        None
    }
}

fn convert_rst_to_md(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let mut out = String::with_capacity(raw.len() + 64);
    let mut heading_chars: Vec<char> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Check overline + title + underline OR title + underline
        if i + 2 < lines.len()
            && is_rst_underline(trimmed).is_some()
            && !lines[i + 1].trim().is_empty()
            && is_rst_underline(lines[i + 2]) == is_rst_underline(trimmed)
        {
            let ch = is_rst_underline(trimmed).unwrap();
            let level = rst_heading_level(&mut heading_chars, ch);
            out.push_str(&format!(
                "{} {}\n\n",
                "#".repeat(level),
                lines[i + 1].trim()
            ));
            i += 3;
            continue;
        }
        if i + 1 < lines.len()
            && !trimmed.is_empty()
            && !trimmed.starts_with(".. ")
            && let Some(ch) = is_rst_underline(lines[i + 1])
            && lines[i + 1].trim().len() >= trimmed.chars().count().min(3)
        {
            let level = rst_heading_level(&mut heading_chars, ch);
            out.push_str(&format!("{} {}\n\n", "#".repeat(level), trimmed));
            i += 2;
            continue;
        }

        // Directives: .. code-block:: lang, .. image:: path, .. note::
        if let Some(dir) = trimmed.strip_prefix(".. ") {
            if let Some(lang) = dir
                .strip_prefix("code-block::")
                .or_else(|| dir.strip_prefix("sourcecode::"))
                .or_else(|| dir.strip_prefix("code::"))
            {
                let lang = lang.trim();
                i += 1;
                while i < lines.len()
                    && (lines[i].trim().is_empty() || lines[i].trim_start().starts_with(':'))
                {
                    i += 1;
                }
                let mut code_lines = Vec::new();
                while i < lines.len()
                    && (lines[i].starts_with(' ')
                        || lines[i].starts_with('\t')
                        || lines[i].trim().is_empty())
                {
                    code_lines.push(lines[i]);
                    i += 1;
                }
                let min_indent = code_lines
                    .iter()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| l.len() - l.trim_start().len())
                    .min()
                    .unwrap_or(0);
                out.push_str(&format!("```{lang}\n"));
                for cl in code_lines {
                    if cl.len() >= min_indent {
                        out.push_str(&cl[min_indent..]);
                    }
                    out.push('\n');
                }
                out.push_str("```\n\n");
                continue;
            }
            if let Some(path) = dir
                .strip_prefix("image::")
                .or_else(|| dir.strip_prefix("figure::"))
            {
                out.push_str(&format!("![]({})\n\n", path.trim()));
                i += 1;
                continue;
            }
            if let Some(admon) = ["note::", "warning::", "tip::", "important::", "caution::"]
                .iter()
                .find(|p| dir.to_ascii_lowercase().starts_with(*p))
            {
                let label = admon.trim_end_matches("::").to_ascii_uppercase();
                let inline_rest = dir[admon.len()..].trim();
                if !inline_rest.is_empty() {
                    out.push_str(&format!("> **{label}:** {inline_rest}\n"));
                } else {
                    out.push_str(&format!("> **{label}**\n"));
                }
                i += 1;
                while i < lines.len()
                    && (lines[i].starts_with(' ')
                        || lines[i].starts_with('\t')
                        || lines[i].trim().is_empty())
                {
                    if !lines[i].trim().is_empty() {
                        out.push_str(&format!("> {}\n", lines[i].trim()));
                    }
                    i += 1;
                }
                out.push('\n');
                continue;
            }
        }

        // Convert ``inline code`` -> `inline code` and `text <url>`_ -> [text](url)
        let converted = convert_rst_inline(line);
        out.push_str(&converted);
        out.push('\n');
        i += 1;
    }

    out
}

fn rst_heading_level(seen: &mut Vec<char>, ch: char) -> usize {
    if let Some(pos) = seen.iter().position(|&c| c == ch) {
        (pos + 1).min(6)
    } else {
        seen.push(ch);
        seen.len().min(6)
    }
}

fn convert_rst_inline(line: &str) -> String {
    let mut s = line.replace("``", "`");
    while let Some(end_idx) = s.find(">`_") {
        let prefix = &s[..end_idx];
        let Some(lt_idx) = prefix.rfind('<') else {
            break;
        };
        let Some(tick_idx) = prefix[..lt_idx].rfind('`') else {
            break;
        };
        let label = prefix[tick_idx + 1..lt_idx].trim();
        let url = prefix[lt_idx + 1..].trim();
        let replacement = format!("[{label}]({url})");
        s.replace_range(tick_idx..end_idx + 3, &replacement);
    }
    s
}
