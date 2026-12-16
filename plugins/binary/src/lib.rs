mod cert;
mod dump;
mod exec;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin,
    io::read_bounded,
    locale_of, tr,
    ui::{filter_bar, kv_section, notice_card},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, HostBridge, IconToken, Justify, Locale, PluginView, RenderContext,
    SegmentOption, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone,
    format_bytes,
};
use serde::{Deserialize, Serialize};

const MAX_BINARY_READ: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinarySession {
    #[serde(default = "default_tab")]
    pub tab: String,
    #[serde(default)]
    pub filter: String,
}

fn default_tab() -> String {
    "sections".to_string()
}

impl Default for BinarySession {
    fn default() -> Self {
        Self {
            tab: default_tab(),
            filter: String::new(),
        }
    }
}

fn dispatch_binary(
    _probe: &FileProbe,
    session: &mut BinarySession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "tab" => {
            if let Some(t) = payload {
                session.tab = t.to_string();
                session.filter.clear();
            }
            Ok(DispatchOutcome::Render)
        }
        "filter" => {
            session.filter = payload.unwrap_or("").to_string();
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown binary event `{other}`"),
    }
}

pub fn open_binary(
    probe: &FileProbe,
    session: &BinarySession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("binary plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("binary inspect cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    let is_cert = matches!(
        ext,
        "cer" | "crt" | "pem" | "der" | "p12" | "pfx" | "mobileprovision"
    );
    let read_cap = if is_cert {
        4 * 1024 * 1024
    } else {
        MAX_BINARY_READ
    };
    let (bytes, truncated) = read_bounded(&probe.path, read_cap, cancel)?;

    if is_cert {
        return render_certificate_view(probe, &bytes, ext, locale);
    }
    if matches!(ext, "dmp" | "mdmp") {
        return render_dump_view(probe, session, &bytes, locale);
    }
    render_exec_view(probe, session, &bytes, truncated, locale)
}

fn render_exec_view(
    probe: &FileProbe,
    session: &BinarySession,
    bytes: &[u8],
    truncated: bool,
    locale: Locale,
) -> Result<PluginView> {
    let info = match exec::parse_executable(bytes, probe.file_size, truncated) {
        Ok(i) => i,
        Err(err) => {
            let body = notice_card(
                IconToken::Code,
                tr(
                    locale,
                    "无法解析此二进制文件",
                    "無法解析此二進位檔案",
                    "このバイナリを解析できません",
                    "Unable to inspect binary",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Code);
            view.subtitle = Some(format_bytes(probe.file_size));
            return Ok(view);
        }
    };

    let needle = session.filter.trim().to_ascii_lowercase();
    let active_tab = match session.tab.as_str() {
        "imports" if !info.imports.is_empty() => "imports",
        "exports" if !info.exports.is_empty() => "exports",
        _ => "sections",
    };

    let (columns, rows, summary) = match active_tab {
        "imports" => {
            let filtered: Vec<&(String, String)> = info
                .imports
                .iter()
                .filter(|(lib, sym)| {
                    needle.is_empty()
                        || lib.to_ascii_lowercase().contains(&needle)
                        || sym.to_ascii_lowercase().contains(&needle)
                })
                .collect();
            let cols = vec![
                col(
                    "lib",
                    tr(locale, "依赖库", "相依函式庫", "ライブラリ", "Library"),
                    1.5,
                    160.0,
                    TableAlignment::Left,
                ),
                col(
                    "sym",
                    tr(locale, "符号名", "符號名稱", "シンボル", "Symbol"),
                    2.5,
                    200.0,
                    TableAlignment::Left,
                ),
            ];
            let rows = filtered
                .iter()
                .enumerate()
                .map(|(i, (lib, sym))| GridRow {
                    id: format!("imp-{i}"),
                    depth: 0,
                    selected: false,
                    searchable_text: format!("{lib} {sym}"),
                    on_click: None,
                    cells: vec![
                        GridCell::Text { text: lib.clone() },
                        GridCell::Text { text: sym.clone() },
                    ],
                })
                .collect();
            (
                cols,
                rows,
                format!("{}/{}", filtered.len(), info.imports.len()),
            )
        }
        "exports" => {
            let filtered: Vec<&String> = info
                .exports
                .iter()
                .filter(|sym| needle.is_empty() || sym.to_ascii_lowercase().contains(&needle))
                .collect();
            let cols = vec![
                col("idx", "#", 0.4, 52.0, TableAlignment::Right),
                col(
                    "sym",
                    tr(
                        locale,
                        "导出符号",
                        "匯出符號",
                        "エクスポートシンボル",
                        "Exported Symbol",
                    ),
                    3.5,
                    260.0,
                    TableAlignment::Left,
                ),
            ];
            let rows = filtered
                .iter()
                .enumerate()
                .map(|(i, sym)| GridRow {
                    id: format!("exp-{i}"),
                    depth: 0,
                    selected: false,
                    searchable_text: (*sym).clone(),
                    on_click: None,
                    cells: vec![
                        GridCell::Text {
                            text: (i + 1).to_string(),
                        },
                        GridCell::Text {
                            text: (*sym).clone(),
                        },
                    ],
                })
                .collect();
            (
                cols,
                rows,
                format!("{}/{}", filtered.len(), info.exports.len()),
            )
        }
        _ => {
            let filtered: Vec<&exec::ExecSection> = info
                .sections
                .iter()
                .filter(|s| needle.is_empty() || s.name.to_ascii_lowercase().contains(&needle))
                .collect();
            let cols = vec![
                col(
                    "name",
                    tr(locale, "节区", "區段", "セクション", "Section"),
                    1.8,
                    130.0,
                    TableAlignment::Left,
                ),
                col(
                    "vaddr",
                    tr(
                        locale,
                        "虚拟地址",
                        "虛擬位址",
                        "仮想アドレス",
                        "Virtual Addr",
                    ),
                    1.2,
                    110.0,
                    TableAlignment::Left,
                ),
                col(
                    "vsize",
                    tr(locale, "虚拟大小", "虛擬大小", "仮想サイズ", "Virtual Size"),
                    1.0,
                    96.0,
                    TableAlignment::Right,
                ),
                col(
                    "raw",
                    tr(locale, "原始大小", "原始大小", "生サイズ", "Raw Size"),
                    1.0,
                    96.0,
                    TableAlignment::Right,
                ),
                col(
                    "flags",
                    tr(locale, "属性标志", "屬性旗標", "フラグ", "Flags"),
                    0.8,
                    72.0,
                    TableAlignment::Center,
                ),
            ];
            let rows = filtered
                .iter()
                .enumerate()
                .map(|(i, s)| GridRow {
                    id: format!("sec-{i}"),
                    depth: 0,
                    selected: false,
                    searchable_text: format!("{} {} {}", s.name, s.vaddr, s.flags),
                    on_click: None,
                    cells: vec![
                        GridCell::Text {
                            text: s.name.clone(),
                        },
                        GridCell::Text {
                            text: s.vaddr.clone(),
                        },
                        GridCell::Text {
                            text: format_bytes(s.vsize),
                        },
                        GridCell::Text {
                            text: format_bytes(s.raw_size),
                        },
                        GridCell::Text {
                            text: s.flags.clone(),
                        },
                    ],
                })
                .collect();
            (
                cols,
                rows,
                format!("{}/{}", filtered.len(), info.sections.len()),
            )
        }
    };

    let mut top_badges = vec![
        UiNode::Badge {
            text: info.format.clone(),
            tone: UiTone::Accent,
        },
        UiNode::Badge {
            text: info.arch.clone(),
            tone: UiTone::Default,
        },
    ];
    for fl in &info.security_flags {
        top_badges.push(UiNode::Badge {
            text: fl.clone(),
            tone: UiTone::Muted,
        });
    }

    let body = UiNode::Stack {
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
        children: vec![
            UiNode::Stack {
                direction: Direction::Row,
                gap: 8.0,
                padding: 10.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::PanelHeader,
                border: true,
                rounded: false,
                fill: false,
                max_width: None,
                children: top_badges,
            },
            filter_bar(
                "bin-filter",
                session.filter.clone(),
                common_str(locale, CommonKey::FilterPlaceholder),
                "filter",
                Some(summary),
            ),
            UiNode::DataGrid {
                id: "bin-grid".to_string(),
                columns,
                rows,
                sort_col: None,
                sort_asc: true,
                striped: true,
                compact: false,
                show_header: true,
                on_sort: None,
                empty_message: Some(common_str(locale, CommonKey::Empty).to_string()),
            },
        ],
    };

    let sections_lbl = tr(locale, "节区", "區段", "セクション", "Sections");
    let imports_lbl = tr(locale, "导入", "匯入", "インポート", "Imports");
    let exports_lbl = tr(locale, "导出", "匯出", "エクスポート", "Exports");

    let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Code);
    view.subtitle = Some(format!(
        "{} · {} · {} {} · {}",
        info.format,
        info.arch,
        info.sections.len(),
        tr(locale, "个节区", "個區段", "セクション", "sections"),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    let mut options = vec![SegmentOption {
        value: "sections".into(),
        icon: Some(IconToken::Table),
        label: format!("{sections_lbl} ({})", info.sections.len()),
        tooltip: None,
        action: EventTarget::plugin_with("tab", "sections"),
    }];
    if !info.imports.is_empty() {
        options.push(SegmentOption {
            value: "imports".into(),
            icon: Some(IconToken::Download),
            label: format!("{imports_lbl} ({})", info.imports.len()),
            tooltip: None,
            action: EventTarget::plugin_with("tab", "imports"),
        });
    }
    if !info.exports.is_empty() {
        options.push(SegmentOption {
            value: "exports".into(),
            icon: Some(IconToken::ExternalLink),
            label: format!("{exports_lbl} ({})", info.exports.len()),
            tooltip: None,
            action: EventTarget::plugin_with("tab", "exports"),
        });
    }
    if options.len() > 1 {
        view.header_items.push(HeaderItem::Segmented {
            id: "bin-tab".into(),
            selected: active_tab.to_string(),
            options,
        });
    }

    let mut st_fmt = StatusItem::left("bin-fmt", info.format.clone());
    st_fmt.priority = 10;
    let mut st_arch = StatusItem::left("bin-arch", info.arch.clone());
    st_arch.priority = 20;
    view.status_items.extend([st_fmt, st_arch]);

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            info.format,
        ),
        (
            tr(locale, "架构", "架構", "アーキテクチャ", "Architecture").to_string(),
            info.arch,
        ),
        (
            tr(
                locale,
                "入口点",
                "進入點",
                "エントリポイント",
                "Entry Point",
            )
            .to_string(),
            info.entry_point,
        ),
        (sections_lbl.to_string(), info.sections.len().to_string()),
        (imports_lbl.to_string(), info.imports.len().to_string()),
        (exports_lbl.to_string(), info.exports.len().to_string()),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if !info.security_flags.is_empty() {
        kv.push((
            tr(locale, "安全特性", "安全特性", "セキュリティ", "Security").to_string(),
            info.security_flags.join(", "),
        ));
    }
    kv.extend(info.details);
    view.inspector_sections.push(kv_section(
        "bin-meta",
        tr(
            locale,
            "二进制信息",
            "二進位資訊",
            "バイナリ情報",
            "Binary Info",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn render_certificate_view(
    probe: &FileProbe,
    bytes: &[u8],
    ext: &str,
    locale: Locale,
) -> Result<PluginView> {
    let bundle = match cert::parse_cert_or_profile(bytes, ext, locale) {
        Ok(b) => b,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无法解析证书文件",
                    "無法解析憑證檔案",
                    "証明書を解析できません",
                    "Unable to parse certificate",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Info);
            return Ok(view);
        }
    };

    let mut cards = Vec::new();
    let mut copy_summary = String::new();

    if !bundle.extra_fields.is_empty() {
        let mut rows = vec![UiNode::Badge {
            text: bundle.format_label.clone(),
            tone: UiTone::Accent,
        }];
        for (k, v) in &bundle.extra_fields {
            copy_summary.push_str(&format!("{k}: {v}\n"));
            rows.push(kv_row(k, v));
        }
        cards.push(card_box(rows));
    }

    for (idx, c) in bundle.certs.iter().enumerate() {
        copy_summary.push_str(&format!(
            "Subject: {}\nIssuer: {}\nValid: {} -> {}\nSHA-256: {}\n\n",
            c.subject, c.issuer, c.not_before, c.not_after, c.sha256_fp
        ));
        let mut badges = vec![
            UiNode::Badge {
                text: c.status_label.clone(),
                tone: c.status_tone,
            },
            UiNode::Badge {
                text: if c.is_ca {
                    tr(
                        locale,
                        "CA 根/中间证书",
                        "CA 根/中繼憑證",
                        "CA 証明書",
                        "CA",
                    )
                } else {
                    tr(
                        locale,
                        "终端实体证书",
                        "終端實體憑證",
                        "エンドエンティティ証明書",
                        "Leaf / End-Entity",
                    )
                }
                .to_string(),
                tone: UiTone::Muted,
            },
        ];
        if bundle.certs.len() > 1 {
            badges.insert(
                0,
                UiNode::Badge {
                    text: format!(
                        "{} #{}/{}",
                        tr(locale, "证书", "憑證", "証明書", "Cert"),
                        idx + 1,
                        bundle.certs.len()
                    ),
                    tone: UiTone::Default,
                },
            );
        }
        let mut rows = vec![
            UiNode::row(8.0, badges),
            kv_row(
                tr(locale, "使用者", "主體", "サブジェクト", "Subject"),
                &c.subject,
            ),
            kv_row(
                tr(locale, "颁发者", "簽發者", "発行者", "Issuer"),
                &c.issuer,
            ),
            kv_row(
                tr(locale, "生效时间", "生效時間", "有効開始", "Not Before"),
                &c.not_before,
            ),
            kv_row(
                tr(locale, "过期时间", "過期時間", "有効期限", "Not After"),
                &c.not_after,
            ),
            kv_row(
                tr(locale, "序列号", "序號", "シリアル番号", "Serial"),
                &c.serial,
            ),
            kv_row(
                tr(locale, "公钥", "公鑰", "公開鍵", "Public Key"),
                &c.pubkey_info,
            ),
            kv_row(
                tr(
                    locale,
                    "签名算法",
                    "簽章演算法",
                    "署名アルゴリズム",
                    "Signature",
                ),
                &c.sig_alg,
            ),
            kv_row("SHA-256", &c.sha256_fp),
        ];
        if !c.sans.is_empty() {
            rows.push(kv_row(
                tr(locale, "备用名称 (SAN)", "備用名稱 (SAN)", "SANs", "SANs"),
                &c.sans.join(", "),
            ));
        }
        cards.push(card_box(rows));
    }

    let body = UiNode::Scroll {
        id: "cert-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 14.0,
            padding: 22.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: Some(860.0),
            children: cards,
        }),
    };

    let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Info);
    view.subtitle = Some(format!(
        "{} · {}",
        bundle.format_label,
        format_bytes(probe.file_size)
    ));
    if !copy_summary.is_empty() {
        view.default_copy = Some(DefaultCopy::Text {
            text: copy_summary,
            toast: None,
        });
    }

    let mut st_fmt = StatusItem::left("cert-fmt", bundle.format_label.clone());
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if let Some(first) = bundle.certs.first() {
        let mut st_stat = StatusItem::left("cert-stat", first.status_label.clone());
        st_stat.tone = first.status_tone;
        st_stat.priority = 20;
        view.status_items.push(st_stat);
    }

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            bundle.format_label,
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(first) = bundle.certs.first() {
        kv.push((
            tr(locale, "状态", "狀態", "状態", "Status").to_string(),
            first.status_label.clone(),
        ));
        kv.push(("SHA-256".to_string(), first.sha256_fp.clone()));
    }
    kv.extend(bundle.extra_fields);
    view.inspector_sections.push(kv_section(
        "cert-meta",
        tr(
            locale,
            "证书信息",
            "憑證資訊",
            "証明書情報",
            "Certificate Info",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn render_dump_view(
    probe: &FileProbe,
    session: &BinarySession,
    bytes: &[u8],
    locale: Locale,
) -> Result<PluginView> {
    let info = match dump::parse_minidump(bytes) {
        Ok(i) => i,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无效的崩溃转储文件",
                    "無效的當機傾印檔案",
                    "無効なクラッシュダンプ",
                    "Invalid Crash Dump",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Code);
            return Ok(view);
        }
    };

    let needle = session.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&dump::DumpModule> = info
        .modules
        .iter()
        .filter(|m| needle.is_empty() || m.name.to_ascii_lowercase().contains(&needle))
        .collect();

    let columns = vec![
        col(
            "mod",
            tr(
                locale,
                "已加载模块",
                "已載入模組",
                "モジュール",
                "Loaded Module",
            ),
            2.8,
            220.0,
            TableAlignment::Left,
        ),
        col(
            "base",
            tr(locale, "基址", "基底位址", "ベースアドレス", "Base Address"),
            1.4,
            140.0,
            TableAlignment::Left,
        ),
        col(
            "size",
            tr(locale, "大小", "大小", "サイズ", "Size"),
            0.9,
            88.0,
            TableAlignment::Right,
        ),
        col(
            "ver",
            tr(locale, "版本", "版本", "バージョン", "Version"),
            1.1,
            110.0,
            TableAlignment::Left,
        ),
    ];
    let rows: Vec<GridRow> = filtered
        .iter()
        .enumerate()
        .map(|(i, m)| GridRow {
            id: format!("dmp-mod-{i}"),
            depth: 0,
            selected: false,
            searchable_text: format!("{} {}", m.name, m.version),
            on_click: None,
            cells: vec![
                GridCell::Text {
                    text: m.name.clone(),
                },
                GridCell::Text {
                    text: m.base_addr.clone(),
                },
                GridCell::Text {
                    text: format_bytes(m.size),
                },
                GridCell::Text {
                    text: m.version.clone(),
                },
            ],
        })
        .collect();

    let mut badges = vec![UiNode::Badge {
        text: format!("Windows Minidump ({})", info.architecture),
        tone: UiTone::Accent,
    }];
    if let Some(exc) = &info.exception_code {
        badges.push(UiNode::Badge {
            text: exc.clone(),
            tone: UiTone::Danger,
        });
    }
    if !info.os_version.is_empty() {
        badges.push(UiNode::Badge {
            text: info.os_version.clone(),
            tone: UiTone::Muted,
        });
    }

    let modules_unit = tr(locale, "个模块", "個模組", "モジュール", "modules");
    let body = UiNode::Stack {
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
        children: vec![
            UiNode::Stack {
                direction: Direction::Row,
                gap: 8.0,
                padding: 10.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::PanelHeader,
                border: true,
                rounded: false,
                fill: false,
                max_width: None,
                children: badges,
            },
            filter_bar(
                "dmp-filter",
                session.filter.clone(),
                common_str(locale, CommonKey::FilterPlaceholder),
                "filter",
                Some(format!(
                    "{}/{} {modules_unit}",
                    filtered.len(),
                    info.modules.len()
                )),
            ),
            UiNode::DataGrid {
                id: "dmp-modules".to_string(),
                columns,
                rows,
                sort_col: None,
                sort_asc: true,
                striped: true,
                compact: false,
                show_header: true,
                on_sort: None,
                empty_message: Some(
                    tr(
                        locale,
                        "无已加载模块",
                        "無已載入模組",
                        "読み込まれたモジュールはありません",
                        "No loaded modules",
                    )
                    .to_string(),
                ),
            },
        ],
    };

    let mut view = PluginView::new("dev.glimpse.binary", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Code);
    view.subtitle = Some(format!(
        "Minidump · {} · {} {modules_unit} · {}",
        info.architecture,
        info.modules.len(),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            format!("Windows Minidump ({})", info.version),
        ),
        (
            tr(locale, "架构", "架構", "アーキテクチャ", "Architecture").to_string(),
            info.architecture,
        ),
        (
            tr(locale, "操作系统", "作業系統", "OS", "OS").to_string(),
            info.os_version,
        ),
        (
            tr(locale, "数据流数", "串流數", "ストリーム数", "Streams").to_string(),
            info.stream_count.to_string(),
        ),
        (
            tr(locale, "模块数", "模組數", "モジュール数", "Modules").to_string(),
            info.modules.len().to_string(),
        ),
    ];
    if info.processors > 0 {
        kv.push((
            tr(locale, "CPU 核心数", "CPU 核心數", "CPU 数", "CPUs").to_string(),
            info.processors.to_string(),
        ));
    }
    if let Some(t) = info.thread_count {
        kv.push((
            tr(locale, "线程数", "執行緒數", "スレッド数", "Threads").to_string(),
            t.to_string(),
        ));
    }
    if let Some(ec) = info.exception_code {
        kv.push((
            tr(locale, "异常代码", "例外代碼", "例外コード", "Exception").to_string(),
            ec,
        ));
    }
    if let Some(ea) = info.exception_addr {
        kv.push((
            tr(
                locale,
                "异常地址",
                "例外位址",
                "例外アドレス",
                "Fault Address",
            )
            .to_string(),
            ea,
        ));
    }
    view.inspector_sections.push(kv_section(
        "dmp-meta",
        tr(
            locale,
            "崩溃转储",
            "當機傾印",
            "クラッシュダンプ",
            "Crash Dump",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn col(id: &str, label: &str, weight: f32, min_width: f32, align: TableAlignment) -> GridColumn {
    GridColumn {
        id: id.to_string(),
        label: label.to_string(),
        width_weight: weight,
        min_width,
        max_width: None,
        align,
        sortable: false,
    }
}

fn kv_row(key: &str, value: &str) -> UiNode {
    UiNode::Stack {
        direction: Direction::Row,
        gap: 10.0,
        padding: 2.0,
        align: Align::Start,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            UiNode::Text {
                text: format!("{key}:"),
                size: TextSize::Xs,
                weight: TextWeight::Semibold,
                tone: UiTone::Muted,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: false,
            },
            UiNode::Text {
                text: value.to_string(),
                size: TextSize::Xs,
                weight: TextWeight::Normal,
                tone: UiTone::Default,
                monospace: true,
                font_family: None,
                selectable: true,
                truncate: false,
            },
        ],
    }
}

fn card_box(children: Vec<UiNode>) -> UiNode {
    UiNode::Stack {
        direction: Direction::Column,
        gap: 8.0,
        padding: 16.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: true,
        rounded: true,
        fill: false,
        max_width: None,
        children,
    }
}

export_stateful_plugin!(
    "dev.glimpse.binary",
    BinarySession,
    open_binary,
    dispatch_binary
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_wasm_minidump_and_mobileprovision() {
        let dir = std::env::temp_dir().join(format!("glimpse-bin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Minimal valid WebAssembly module with an export "add"
        let wasm_path = dir.join("calc.wasm");
        let wasm: Vec<u8> = vec![
            0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00, // magic + v1
            0x07, 0x07, // Export section (id=7, len=7)
            0x01, // 1 export
            0x03, b'a', b'd', b'd', // name "add"
            0x00, 0x00, // kind=func, idx=0
        ];
        std::fs::write(&wasm_path, wasm).unwrap();
        let w_view = open_binary(
            &FileProbe::from_path(&wasm_path).unwrap(),
            &BinarySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            w_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("WebAssembly")
        );
        assert!(!w_view.header_items.is_empty());

        // 2. Minimal valid Windows Minidump (MDMP) with SystemInfo + Exception streams
        let dmp_path = dir.join("crash.dmp");
        let mut dmp = vec![0u8; 128];
        dmp[0..4].copy_from_slice(b"MDMP");
        dmp[4..6].copy_from_slice(&0xA793u16.to_le_bytes());
        dmp[8..12].copy_from_slice(&2u32.to_le_bytes()); // 2 streams
        dmp[12..16].copy_from_slice(&32u32.to_le_bytes()); // dir RVA = 32
        // Stream 0: SystemInfo (type=7, size=24, rva=56)
        dmp[32..36].copy_from_slice(&7u32.to_le_bytes());
        dmp[36..40].copy_from_slice(&24u32.to_le_bytes());
        dmp[40..44].copy_from_slice(&56u32.to_le_bytes());
        // Stream 1: Exception (type=6, size=32, rva=80)
        dmp[44..48].copy_from_slice(&6u32.to_le_bytes());
        dmp[48..52].copy_from_slice(&32u32.to_le_bytes());
        dmp[52..56].copy_from_slice(&80u32.to_le_bytes());
        // SystemInfo payload: arch=9 (AMD64), cpus=8, Windows 10.0 Build 22631
        dmp[56..58].copy_from_slice(&9u16.to_le_bytes());
        dmp[62] = 8;
        dmp[64..68].copy_from_slice(&10u32.to_le_bytes());
        dmp[72..76].copy_from_slice(&22631u32.to_le_bytes());
        // Exception payload: STATUS_ACCESS_VIOLATION (0xC0000005)
        dmp[88..92].copy_from_slice(&0xC000_0005u32.to_le_bytes());
        std::fs::write(&dmp_path, dmp).unwrap();
        let d_view = open_binary(
            &FileProbe::from_path(&dmp_path).unwrap(),
            &BinarySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(d_view.subtitle.as_deref().unwrap_or("").contains("AMD64"));

        // 3. Apple mobileprovision
        let mp_path = dir.join("dev.mobileprovision");
        let mp = b"CMS_WRAPPER<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>Name</key><string>Glimpse Dev Profile</string><key>TeamName</key><string>RainVice</string></dict></plist>TRAILER";
        std::fs::write(&mp_path, mp).unwrap();
        let m_view = open_binary(
            &FileProbe::from_path(&mp_path).unwrap(),
            &BinarySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            m_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("Provisioning Profile")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
