//! Unified dual-engine Office & Spreadsheet plugin (`dev.glimpse.office`).
//!
//! Combines Word (`doc`/`docx`/`docm`/`odt`/`rtf`), PowerPoint (`ppt`/`pptx`/`pptm`/`odp`),
//! Excel (`xlsx`/`xlsm`/`xlsb`/`xls`/`ods`), and delimited tables (`csv`/`tsv`) into a single
//! plugin with:
//! - **Native OS layout engine** (`glimpse_surface_v1`: Windows `IPreviewHandler` with automatic
//!   MS Office rescue when WPS overrides associations; macOS Quartz `QLPreviewView`);
//! - **Pure-Rust engine** (instant zero-dependency document/slide reader, paginated sortable
//!   `DataGrid`, and OLE2 metadata inspector) for automatic fallback and 1-click mode switching;
//! - **Safe Protected View handling** on Windows: Internet-downloaded files (`:Zone.Identifier`)
//!   automatically fall back to pure Rust without mutating the file, plus an explicit manual
//!   "Unblock & View Native" button.

mod doc_ir;
mod doc_view;
mod legacy_ole;
mod native_probe;
mod odf;
mod ooxml_ppt;
mod ooxml_word;
mod rtf;
mod surface;
mod table;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin, locale_of, tr,
    ui::{kv_section, notice_card},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, HeaderItem, HostBridge, IconToken,
    Justify, Locale, PluginView, RenderContext, SegmentOption, StatusItem, SurfaceStyle, TextSize,
    TextWeight, UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    native_probe::{
        NativeProbeResult, is_zone_blocked, probe_native_engine, unblock_zone_identifier,
    },
    table::{TableKind, detect_table_kind},
};

pub const SURFACE_ID: &str = "office";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineMode {
    #[default]
    Auto,
    Native,
    PureRust,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficeSession {
    #[serde(default)]
    pub mode: EngineMode,
    #[serde(default)]
    pub page: usize,
    #[serde(default)]
    pub active_sheet: usize,
    #[serde(default)]
    pub sort_col: Option<usize>,
    #[serde(default = "default_true")]
    pub sort_asc: bool,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub native_failed_reason: Option<String>,
    #[serde(default)]
    pub zone_blocked: bool,
    #[serde(default)]
    pub attempt: u32,
}

const fn default_true() -> bool {
    true
}

impl Default for OfficeSession {
    fn default() -> Self {
        Self {
            mode: EngineMode::Auto,
            page: 0,
            active_sheet: 0,
            sort_col: None,
            sort_asc: true,
            filter: String::new(),
            native_failed_reason: None,
            zone_blocked: false,
            attempt: 0,
        }
    }
}

fn dispatch_office(
    probe: &FileProbe,
    session: &mut OfficeSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "mode" => {
            match payload.unwrap_or("rust") {
                "native" => {
                    session.mode = EngineMode::Native;
                    session.native_failed_reason = None;
                    session.attempt = session.attempt.wrapping_add(1);
                }
                _ => {
                    session.mode = EngineMode::PureRust;
                }
            }
            Ok(DispatchOutcome::Render)
        }
        "fallback_rust" => {
            session.mode = EngineMode::PureRust;
            session.zone_blocked = is_zone_blocked(&probe.path);
            let reason = payload.unwrap_or("").trim();
            session.native_failed_reason = if reason.is_empty() {
                Some("native preview unavailable".to_string())
            } else {
                Some(reason.to_string())
            };
            Ok(DispatchOutcome::Render)
        }
        "unblock_and_native" => {
            match unblock_zone_identifier(&probe.path) {
                Ok(()) => {
                    session.zone_blocked = false;
                    session.native_failed_reason = None;
                    session.mode = EngineMode::Native;
                    session.attempt = session.attempt.wrapping_add(1);
                }
                Err(err) => {
                    session.mode = EngineMode::PureRust;
                    session.native_failed_reason = Some(err);
                }
            }
            Ok(DispatchOutcome::Render)
        }
        "page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.page = p;
            }
            Ok(DispatchOutcome::Render)
        }
        "sheet" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.active_sheet = idx;
                session.sort_col = None;
                session.sort_asc = true;
                session.page = 0;
            }
            Ok(DispatchOutcome::Render)
        }
        "sort" => {
            if let Some(col) = payload.and_then(|s| s.parse::<usize>().ok()) {
                if session.sort_col == Some(col) {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col = Some(col);
                    session.sort_asc = true;
                }
                session.page = 0;
            }
            Ok(DispatchOutcome::Render)
        }
        "filter" => {
            session.filter = payload.unwrap_or_default().to_string();
            session.page = 0;
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown office event `{other}`"),
    }
}

pub fn open_office(
    probe: &FileProbe,
    session: &OfficeSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("office plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("office preview cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe
        .extension
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let native_info = probe_native_engine(&ext);

    let wants_native = native_info.available
        && match session.mode {
            EngineMode::Native => true,
            EngineMode::PureRust => false,
            EngineMode::Auto => native_info.default_prefer_native,
        };

    if wants_native {
        // Proactively detect Windows Internet Mark-of-the-Web (Protected View) so we show
        // pure-Rust content instantaneously instead of letting MS Office show a grey error box,
        // while giving the user an explicit 1-click "Unblock & View Native" button.
        if is_zone_blocked(&probe.path) {
            let mut blocked_session = session.clone();
            blocked_session.mode = EngineMode::PureRust;
            blocked_session.zone_blocked = true;
            return open_pure_rust_view(
                probe,
                &ext,
                &blocked_session,
                &native_info,
                locale,
                cancel,
            );
        }
        return Ok(build_native_office_view(
            probe,
            &ext,
            session,
            &native_info,
            locale,
        ));
    }

    open_pure_rust_view(probe, &ext, session, &native_info, locale, cancel)
}

fn open_pure_rust_view(
    probe: &FileProbe,
    ext: &str,
    session: &OfficeSession,
    native_info: &NativeProbeResult,
    locale: Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let banner = build_fallback_banner(session, locale);

    let mut view = if let Some(kind) = detect_table_kind(ext) {
        match table::render_table_view(probe, kind, session, locale, cancel, banner.clone()) {
            Ok(v) => v,
            Err(err) => render_parse_error_view(probe, ext, &err.to_string(), banner, locale),
        }
    } else if matches!(ext, "doc" | "ppt") {
        legacy_ole::render_legacy_ole_view(probe, ext, locale, banner)
    } else {
        let parsed = match ext {
            "docx" | "docm" => ooxml_word::parse_docx(&probe.path),
            "pptx" | "pptm" => ooxml_ppt::parse_pptx(&probe.path),
            "odt" => odf::parse_odf(&probe.path, false),
            "odp" => odf::parse_odf(&probe.path, true),
            "rtf" => rtf::parse_rtf(&probe.path, cancel),
            _ => bail!("unsupported office extension `.{ext}`"),
        };
        match parsed {
            Ok(doc) => doc_view::build_doc_view(probe, session, doc, locale, banner)?,
            Err(err) => render_parse_error_view(probe, ext, &err.to_string(), banner, locale),
        }
    };

    view.session_state = serde_json::to_string(session).ok();
    attach_engine_switcher(&mut view, ext, native_info, false, locale);
    Ok(view)
}

fn build_native_office_view(
    probe: &FileProbe,
    ext: &str,
    session: &OfficeSession,
    native_info: &NativeProbeResult,
    locale: Locale,
) -> PluginView {
    let format_label = format_label_for_ext(ext);
    let is_spreadsheet = matches!(ext, "xlsx" | "xlsm" | "xlsb" | "xls" | "ods");
    let config_json = json!({
        "path": probe.path.to_string_lossy(),
        "clsid": native_info.clsid,
        "activate_32bit": native_info.activate_32bit,
        "attempt": session.attempt,
    })
    .to_string();

    let body = UiNode::NativeSurface {
        id: SURFACE_ID.to_string(),
        plugin_path: None,
        config_json,
        visible: true,
        poll_ms: 0,
        dark_backdrop: false,
        on_fail: Some(Box::new(EventTarget::plugin("fallback_rust"))),
        fallback: None,
    };

    let mut view = PluginView::new("dev.glimpse.office", probe.file_name.clone(), body);
    view.title_icon = Some(if is_spreadsheet {
        IconToken::Table
    } else {
        IconToken::File
    });
    view.subtitle = Some(format!(
        "{format_label} · {} · {}",
        tr(
            locale,
            "原版排版",
            "原版排版",
            "ネイティブ表示",
            "Native Layout"
        ),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    attach_engine_switcher(&mut view, ext, native_info, true, locale);

    let mut st_fmt = StatusItem::left("office-fmt", format_label);
    st_fmt.priority = 10;
    let mut st_eng = StatusItem::left("office-engine", native_info.provider_label);
    st_eng.priority = 20;
    view.status_items.push(st_fmt);
    view.status_items.push(st_eng);

    view.inspector_sections.push(kv_section(
        "office-meta",
        tr(
            locale,
            "Office 文档信息",
            "Office 文件資訊",
            "Office ドキュメント情報",
            "Office Document",
        ),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format_label.to_string(),
            ),
            (
                tr(
                    locale,
                    "渲染引擎",
                    "算繪引擎",
                    "描画エンジン",
                    "Render Engine",
                )
                .to_string(),
                native_info.provider_label.to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    view
}

fn attach_engine_switcher(
    view: &mut PluginView,
    ext: &str,
    native_info: &NativeProbeResult,
    native_active: bool,
    locale: Locale,
) {
    if !native_info.available {
        return;
    }

    let is_spreadsheet = matches!(detect_table_kind(ext), Some(TableKind::Workbook));
    let is_legacy_ole = matches!(ext, "doc" | "ppt");

    let native_label = tr(locale, "原版排版", "原版排版", "原版レイアウト", "Native");
    let rust_label = if is_spreadsheet {
        tr(locale, "数据表格", "資料表格", "テーブル", "Data Grid")
    } else if is_legacy_ole {
        tr(locale, "属性摘要", "屬性摘要", "概要", "Summary")
    } else {
        tr(locale, "纯净速览", "純淨速覽", "軽量表示", "Fast View")
    };

    let seg = HeaderItem::Segmented {
        id: "office-engine-mode".to_string(),
        selected: if native_active { "native" } else { "rust" }.to_string(),
        options: vec![
            SegmentOption {
                value: "native".to_string(),
                icon: Some(IconToken::Eye),
                label: native_label.to_string(),
                tooltip: Some(native_info.provider_label.to_string()),
                action: EventTarget::plugin_with("mode", "native"),
            },
            SegmentOption {
                value: "rust".to_string(),
                icon: Some(if is_spreadsheet {
                    IconToken::Table
                } else {
                    IconToken::File
                }),
                label: rust_label.to_string(),
                tooltip: Some(
                    tr(
                        locale,
                        "纯 Rust 零依赖高速解析视图",
                        "純 Rust 零相依高速解析檢視",
                        "純 Rust 高速プレビュー",
                        "Pure-Rust instant preview",
                    )
                    .to_string(),
                ),
                action: EventTarget::plugin_with("mode", "rust"),
            },
        ],
    };
    view.header_items.insert(0, seg);
}

fn build_fallback_banner(session: &OfficeSession, locale: Locale) -> Option<UiNode> {
    if session.zone_blocked {
        let msg = tr(
            locale,
            "此文件来自网络（Windows 受保护视图会拦截 Office 原生预览），已自动切换为纯 Rust 速览。",
            "此檔案來自網路（Windows 受保護檢視會攔截 Office 原生預覽），已自動切換為純 Rust 速覽。",
            "インターネット由来のファイルのため保護ビューにより自動フォールバックしました。",
            "Downloaded file blocked by Windows Protected View — showing pure-Rust preview.",
        );
        let btn_label = tr(
            locale,
            "解除锁定并看原版",
            "解除鎖定並看原版",
            "ロック解除して原版表示",
            "Unblock & View Native",
        );
        let btn_tip = tr(
            locale,
            "清除此文件的 Windows“来自网络”标记并切换为原版排版预览",
            "清除此檔案的 Windows「來自網路」標記並切換為原版排版預覽",
            "Zone.Identifier を解除してネイティブ表示に切り替えます",
            "Remove Windows Zone.Identifier mark and reload native layout",
        );
        return Some(UiNode::Stack {
            direction: Direction::Row,
            gap: 10.0,
            padding: 8.0,
            align: Align::Center,
            justify: Justify::Between,
            surface: SurfaceStyle::PanelHeader,
            border: true,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 8.0,
                    padding: 0.0,
                    align: Align::Center,
                    justify: Justify::Start,
                    surface: SurfaceStyle::None,
                    border: false,
                    rounded: false,
                    fill: true,
                    max_width: None,
                    children: vec![
                        UiNode::Icon {
                            icon: IconToken::Info,
                            size: 14.0,
                            tone: UiTone::Warning,
                        },
                        UiNode::Text {
                            text: msg.to_string(),
                            size: TextSize::Xs,
                            weight: TextWeight::Medium,
                            tone: UiTone::Default,
                            monospace: false,
                            font_family: None,
                            selectable: false,
                            truncate: true,
                        },
                    ],
                },
                UiNode::Button {
                    id: "office-unblock-native".to_string(),
                    label: Some(btn_label.to_string()),
                    icon: Some(IconToken::Eye),
                    tooltip: Some(btn_tip.to_string()),
                    primary: true,
                    active: false,
                    ghost: false,
                    disabled: false,
                    binding: None,
                    action: EventTarget::plugin("unblock_and_native"),
                },
            ],
        });
    }

    if let Some(reason) = &session.native_failed_reason {
        let msg = format!(
            "{} ({reason})",
            tr(
                locale,
                "系统原生 Office 预览暂不可用，已自动切换为纯 Rust 速览",
                "系統原生 Office 預覽暫不可用，已自動切換為純 Rust 速覽",
                "ネイティブ Office プレビューに失敗したため純 Rust 表示に切替えました",
                "Native Office preview failed — switched to pure-Rust fallback",
            )
        );
        return Some(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 8.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::PanelHeader,
            border: true,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Icon {
                    icon: IconToken::Info,
                    size: 14.0,
                    tone: UiTone::Muted,
                },
                UiNode::Text {
                    text: msg,
                    size: TextSize::Xs,
                    weight: TextWeight::Normal,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            ],
        });
    }

    None
}

fn render_parse_error_view(
    probe: &FileProbe,
    ext: &str,
    err: &str,
    banner: Option<UiNode>,
    locale: Locale,
) -> PluginView {
    let card = notice_card(
        IconToken::Info,
        tr(
            locale,
            "无法解析此 Office 文档",
            "無法解析此 Office 文件",
            "この Office ドキュメントを解析できません",
            "Unable to parse this Office document",
        ),
        format!(
            "{}\n({err})",
            tr(
                locale,
                "文档可能已加密、损坏或使用不受支持的格式，请点击右上角用默认应用打开。",
                "文件可能已加密、損毀或使用不受支援的格式，請點擊右上角以預設應用開啟。",
                "暗号化・破損、または未対応形式の可能性があります。既定のアプリで開いてください。",
                "The file may be encrypted, corrupted, or unsupported. Use Open in Default App.",
            )
        ),
        UiTone::Warning,
    );
    let body = if let Some(top_banner) = banner {
        UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![top_banner, card],
        }
    } else {
        card
    };
    let mut view = PluginView::new("dev.glimpse.office", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format!(
        "{} · {}",
        ext.to_ascii_uppercase(),
        format_bytes(probe.file_size)
    ));
    view
}

fn format_label_for_ext(ext: &str) -> &'static str {
    match ext {
        "doc" => "Word 97-2003 (DOC)",
        "docx" => "Word Document (DOCX)",
        "docm" => "Word Macro Document (DOCM)",
        "odt" => "OpenDocument Text (ODT)",
        "rtf" => "Rich Text Format (RTF)",
        "ppt" => "PowerPoint 97-2003 (PPT)",
        "pptx" => "PowerPoint Presentation (PPTX)",
        "pptm" => "PowerPoint Macro Deck (PPTM)",
        "odp" => "OpenDocument Presentation (ODP)",
        "xlsx" => "Excel Workbook (XLSX)",
        "xlsm" => "Excel Macro Workbook (XLSM)",
        "xlsb" => "Excel Binary Workbook (XLSB)",
        "xls" => "Excel 97-2003 (XLS)",
        "ods" => "OpenDocument Spreadsheet (ODS)",
        "csv" => "CSV Table",
        "tsv" => "TSV Table",
        _ => "Office Document",
    }
}

export_stateful_plugin!(
    "dev.glimpse.office",
    OfficeSession,
    open_office,
    dispatch_office
);

glimpse_plugin_sdk::export_native_surface!(surface::OfficeSurface, surface::OfficeSurface::create);

#[cfg(test)]
mod tests {
    use std::io::Write;

    use glimpse_plugin_sdk::DefaultCopy;

    use super::*;

    fn write_zip(path: &std::path::Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn parses_docx_pptx_odt_rtf_and_csv_in_unified_office_plugin() {
        let dir = std::env::temp_dir().join(format!("glimpse-office-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rust_session = OfficeSession {
            mode: EngineMode::PureRust,
            ..Default::default()
        };

        // 1. DOCX
        let docx_path = dir.join("spec.docx");
        let docx_xml = r#"<?xml version="1.0"?>
        <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
          <w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Architecture</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Glimpse</w:t></w:r><w:r><w:t> rocks.</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Val</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          </w:body>
        </w:document>"#;
        let core_xml = r#"<cp:coreProperties xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Design Spec</dc:title><dc:creator>RainVice</dc:creator></cp:coreProperties>"#;
        write_zip(
            &docx_path,
            &[
                ("word/document.xml", docx_xml.as_bytes()),
                ("docProps/core.xml", core_xml.as_bytes()),
            ],
        );
        let probe = FileProbe::from_path(&docx_path).unwrap();
        let view = open_office(
            &probe,
            &rust_session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(view.plugin_id, "dev.glimpse.office");
        assert!(view.left_sidebar.is_some());
        assert!(
            view.subtitle
                .as_deref()
                .unwrap_or("")
                .contains("Word Document")
        );

        // 2. PPTX
        let pptx_path = dir.join("deck.pptx");
        let slide1 = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <p:cSld><p:spTree>
            <p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Hello Slides</a:t></a:r></a:p></p:txBody></p:sp>
            <p:sp><p:txBody><a:p><a:r><a:t>First bullet point</a:t></a:r></a:p></p:txBody></p:sp>
          </p:spTree></p:cSld>
        </p:sld>"#;
        let slide1_rels = r#"<Relationships><Relationship Id="rId1" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#;
        let notes1 = r#"<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:p><a:r><a:t>Remember to smile</a:t></a:r></a:p></p:notes>"#;
        write_zip(
            &pptx_path,
            &[
                ("ppt/slides/slide1.xml", slide1.as_bytes()),
                ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
                ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
            ],
        );
        let p_probe = FileProbe::from_path(&pptx_path).unwrap();
        let p_view = open_office(
            &p_probe,
            &rust_session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            p_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 slides")
        );

        // 3. ODT
        let odt_path = dir.join("memo.odt");
        let odt_xml = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
          <office:body><office:text><text:h text:outline-level="1">Memo</text:h><text:p>Body paragraph.</text:p></office:text></office:body>
        </office:document-content>"#;
        write_zip(&odt_path, &[("content.xml", odt_xml.as_bytes())]);
        let o_probe = FileProbe::from_path(&odt_path).unwrap();
        let o_view = open_office(
            &o_probe,
            &rust_session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(o_view.left_sidebar.is_some());

        // 4. RTF
        let rtf_path = dir.join("note.rtf");
        std::fs::write(
            &rtf_path,
            r"{\rtf1\ansi{\fonttbl\f0 Arial;}\b Hello \b0 Glimpse \u20013? \par Second line}",
        )
        .unwrap();
        let r_probe = FileProbe::from_path(&rtf_path).unwrap();
        let r_view = open_office(
            &r_probe,
            &rust_session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match r_view.default_copy {
            Some(DefaultCopy::Text { text, .. }) => {
                assert!(text.contains("Hello Glimpse 中"));
                assert!(text.contains("Second line"));
            }
            other => panic!("expected RTF copy text, got {other:?}"),
        }

        // 5. Large CSV pagination & filtering (unified table support)
        let csv_path = dir.join("big.csv");
        let mut csv_data = String::from("ID,Name,Score\n");
        for i in 1..=650 {
            csv_data.push_str(&format!("{i},item-{i},{}\n", 1000 - i));
        }
        std::fs::write(&csv_path, csv_data).unwrap();
        let c_probe = FileProbe::from_path(&csv_path).unwrap();
        let c_view = open_office(
            &c_probe,
            &OfficeSession {
                page: 3,
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(c_view.plugin_id, "dev.glimpse.office");
        let rows_len = c_view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(rows_len, 50);

        let f_view = open_office(
            &c_probe,
            &OfficeSession {
                filter: "item-649".into(),
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let f_len = f_view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(f_len, 1);

        // 6. Legacy .doc OLE2 fallback + Protected View manual unblock button banner
        let doc_path = dir.join("legacy.doc");
        {
            let mut comp = cfb::create(&doc_path).unwrap();
            let mut st = comp.create_stream("/WordDocument").unwrap();
            st.write_all(b"dummy").unwrap();
        }
        let d_probe = FileProbe::from_path(&doc_path).unwrap();
        let zone_session = OfficeSession {
            mode: EngineMode::PureRust,
            zone_blocked: true,
            ..Default::default()
        };
        let d_view = open_office(
            &d_probe,
            &zone_session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let has_unblock_btn = d_view.body.find_map(&mut |n| match n {
            UiNode::Button { id, .. } if id == "office-unblock-native" => Some(true),
            _ => None,
        });
        assert_eq!(has_unblock_btn, Some(true));

        // 7. Dispatch fallback_rust and mode switch transitions
        let mut sess = OfficeSession::default();
        dispatch_office(
            &probe,
            &mut sess,
            "fallback_rust",
            Some("COM E_FAIL"),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(sess.mode, EngineMode::PureRust);
        assert_eq!(sess.native_failed_reason.as_deref(), Some("COM E_FAIL"));

        dispatch_office(
            &probe,
            &mut sess,
            "mode",
            Some("native"),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(sess.mode, EngineMode::Native);
        assert!(sess.native_failed_reason.is_none());
        assert_eq!(sess.attempt, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
