mod chm;
mod pim;
mod postscript;
mod subtitle;
mod torrent;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin,
    io::{decode_text_auto, read_bounded},
    locale_of, tr,
    ui::{filter_bar, kv_section, notice_card},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, HostBridge, HostEffect, IconToken, Justify, Locale, MediaSource,
    PluginView, RenderContext, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight,
    UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};

const MAX_UTILITY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UtilitySession {
    #[serde(default)]
    pub filter: String,
}

fn dispatch_utility(
    _probe: &FileProbe,
    session: &mut UtilitySession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    if event_id == "filter" {
        session.filter = payload.unwrap_or("").to_string();
        return Ok(DispatchOutcome::Render);
    }
    bail!("unknown utility event `{event_id}`")
}

pub fn open_utility(
    probe: &FileProbe,
    session: &UtilitySession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("utility plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("utility open cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    let (bytes, _) = read_bounded(&probe.path, MAX_UTILITY_BYTES, cancel)?;

    match ext {
        "torrent" => render_torrent(probe, session, &bytes, locale),
        "srt" | "ass" | "ssa" | "vtt" => render_subtitles(probe, session, &bytes, ext, locale),
        "ics" | "vcf" => render_pim(probe, &bytes, ext, locale),
        "eps" | "ps" => render_postscript(probe, &bytes, ext, locale),
        "chm" => render_chm(probe, session, &bytes, locale),
        _ => bail!("unsupported utility format `.{ext}`"),
    }
}

fn render_torrent(
    probe: &FileProbe,
    session: &UtilitySession,
    bytes: &[u8],
    locale: Locale,
) -> Result<PluginView> {
    let info = match torrent::parse_torrent(bytes) {
        Ok(i) => i,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无效的种子文件",
                    "無效的種子檔案",
                    "無効な Torrent ファイル",
                    "Invalid Torrent File",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            return Ok(PluginView::new(
                "dev.glimpse.utility",
                probe.file_name.clone(),
                body,
            ));
        }
    };

    let needle = session.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&(String, u64)> = info
        .files
        .iter()
        .filter(|(p, _)| needle.is_empty() || p.to_ascii_lowercase().contains(&needle))
        .collect();

    let columns = vec![
        col(
            "path",
            tr(locale, "文件路径", "檔案路徑", "パス", "File Path"),
            3.5,
            240.0,
            TableAlignment::Left,
        ),
        col(
            "size",
            common_str(locale, CommonKey::FileSize),
            1.0,
            100.0,
            TableAlignment::Right,
        ),
    ];
    let rows: Vec<GridRow> = filtered
        .iter()
        .enumerate()
        .map(|(i, (path, sz))| GridRow {
            id: format!("tor-f-{i}"),
            depth: 0,
            selected: false,
            searchable_text: path.clone(),
            on_click: None,
            cells: vec![
                GridCell::Text { text: path.clone() },
                GridCell::Text {
                    text: format_bytes(*sz),
                },
            ],
        })
        .collect();

    let files_unit = tr(locale, "个文件", "個檔案", "ファイル", "files");
    let mut badges = vec![
        UiNode::Badge {
            text: format!("BitTorrent · {}", format_bytes(info.total_size)),
            tone: UiTone::Accent,
        },
        UiNode::Badge {
            text: format!("{} {files_unit}", info.files.len()),
            tone: UiTone::Default,
        },
    ];
    if info.is_private {
        badges.push(UiNode::Badge {
            text: tr(locale, "私有种子", "私有種子", "プライベート", "Private").to_string(),
            tone: UiTone::Warning,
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
                children: badges,
            },
            filter_bar(
                "tor-filter",
                session.filter.clone(),
                common_str(locale, CommonKey::FilterPlaceholder),
                "filter",
                Some(format!("{}/{}", filtered.len(), info.files.len())),
            ),
            UiNode::DataGrid {
                id: "tor-files".to_string(),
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

    let mut view = PluginView::new("dev.glimpse.utility", info.name.clone(), body);
    view.title_icon = Some(IconToken::Download);
    view.subtitle = Some(format!(
        "BitTorrent · {} · {} {files_unit} · {}",
        format_bytes(info.total_size),
        info.files.len(),
        &info.info_hash[..12.min(info.info_hash.len())]
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = Some(DefaultCopy::Text {
        text: info.magnet_uri.clone(),
        toast: Some(
            tr(
                locale,
                "已复制磁力链接",
                "已複製磁力連結",
                "マグネットリンクをコピーしました",
                "Magnet link copied",
            )
            .to_string(),
        ),
    });

    view.header_items.push(HeaderItem::Button {
        id: "tor-magnet".to_string(),
        icon: Some(IconToken::Copy),
        label: Some(
            tr(
                locale,
                "复制磁力链",
                "複製磁力鏈",
                "マグネットコピー",
                "Copy Magnet",
            )
            .to_string(),
        ),
        tooltip: Some(info.magnet_uri.clone()),
        active: false,
        primary: true,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::CopyText {
            text: info.magnet_uri,
            toast: Some(
                tr(
                    locale,
                    "已复制磁力链接",
                    "已複製磁力連結",
                    "マグネットリンクをコピーしました",
                    "Magnet link copied",
                )
                .to_string(),
            ),
        }),
    });

    let mut st = StatusItem::left("tor-sz", format_bytes(info.total_size));
    st.priority = 10;
    view.status_items.push(st);

    let pieces_unit = tr(locale, "块", "塊", "ピース", "pieces");
    let mut kv = vec![
        (
            tr(locale, "名称", "名稱", "名前", "Name").to_string(),
            info.name,
        ),
        ("InfoHash (SHA-1)".to_string(), info.info_hash),
        (
            tr(locale, "总大小", "總大小", "合計サイズ", "Total Size").to_string(),
            format_bytes(info.total_size),
        ),
        (
            tr(locale, "文件数", "檔案數", "ファイル数", "Files").to_string(),
            info.files.len().to_string(),
        ),
        (
            tr(locale, "分块大小", "分塊大小", "ピースサイズ", "Piece Size").to_string(),
            format!(
                "{} × {} {pieces_unit}",
                format_bytes(info.piece_length),
                info.piece_count
            ),
        ),
        (
            tr(
                locale,
                "Tracker 服务器",
                "Tracker 伺服器",
                "トラッカー",
                "Trackers",
            )
            .to_string(),
            info.trackers.len().to_string(),
        ),
    ];
    if let Some(c) = info.comment {
        kv.push((
            tr(locale, "备注", "備註", "コメント", "Comment").to_string(),
            c,
        ));
    }
    if let Some(cb) = info.created_by {
        kv.push((
            tr(locale, "创建工具", "建立工具", "作成ツール", "Created By").to_string(),
            cb,
        ));
    }
    view.inspector_sections.push(kv_section(
        "tor-meta",
        tr(
            locale,
            "BitTorrent 信息",
            "BitTorrent 資訊",
            "BitTorrent 情報",
            "BitTorrent Info",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn render_subtitles(
    probe: &FileProbe,
    session: &UtilitySession,
    bytes: &[u8],
    ext: &str,
    locale: Locale,
) -> Result<PluginView> {
    let (raw, encoding) = decode_text_auto(bytes);
    let (format_label, cues) = subtitle::parse_subtitles(&raw, ext);

    let needle = session.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&subtitle::SubtitleCue> = cues
        .iter()
        .filter(|c| {
            needle.is_empty()
                || c.text.to_ascii_lowercase().contains(&needle)
                || c.style.to_ascii_lowercase().contains(&needle)
                || c.start.contains(&needle)
        })
        .collect();

    let columns = vec![
        col("idx", "#", 0.4, 48.0, TableAlignment::Right),
        col(
            "start",
            tr(locale, "开始", "開始", "開始", "Start"),
            1.0,
            108.0,
            TableAlignment::Left,
        ),
        col(
            "end",
            tr(locale, "结束", "結束", "終了", "End"),
            1.0,
            108.0,
            TableAlignment::Left,
        ),
        col(
            "style",
            tr(locale, "样式", "樣式", "スタイル", "Style"),
            0.9,
            88.0,
            TableAlignment::Left,
        ),
        col(
            "text",
            tr(locale, "字幕文本", "字幕文字", "テキスト", "Dialogue"),
            3.8,
            260.0,
            TableAlignment::Left,
        ),
    ];

    let rows: Vec<GridRow> = filtered
        .iter()
        .map(|c| GridRow {
            id: format!("sub-{}", c.index),
            depth: 0,
            selected: false,
            searchable_text: format!("{} {}", c.start, c.text),
            on_click: None,
            cells: vec![
                GridCell::Text {
                    text: c.index.to_string(),
                },
                GridCell::Text {
                    text: c.start.clone(),
                },
                GridCell::Text {
                    text: c.end.clone(),
                },
                GridCell::Text {
                    text: c.style.clone(),
                },
                GridCell::Text {
                    text: c.text.clone(),
                },
            ],
        })
        .collect();

    let last_ts = cues.last().map(|c| c.end.clone()).unwrap_or_default();
    let plain_copy = cues
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let cues_unit = tr(locale, "条字幕", "條字幕", "件の字幕", "cues");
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
            filter_bar(
                "sub-filter",
                session.filter.clone(),
                common_str(locale, CommonKey::FilterPlaceholder),
                "filter",
                Some(format!("{}/{} {cues_unit}", filtered.len(), cues.len())),
            ),
            UiNode::DataGrid {
                id: "sub-grid".to_string(),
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

    let mut view = PluginView::new("dev.glimpse.utility", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Type);
    view.subtitle = Some(format!(
        "{format_label} · {} {cues_unit} · {encoding} · {}",
        cues.len(),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = (!plain_copy.is_empty()).then_some(DefaultCopy::Text {
        text: plain_copy,
        toast: None,
    });

    let mut st = StatusItem::left("sub-cnt", format!("{} {cues_unit}", cues.len()));
    st.priority = 10;
    view.status_items.push(st);
    if !last_ts.is_empty() {
        let mut st_dur = StatusItem::left("sub-end", last_ts.clone());
        st_dur.priority = 20;
        view.status_items.push(st_dur);
    }

    view.inspector_sections.push(kv_section(
        "sub-meta",
        tr(locale, "字幕信息", "字幕資訊", "字幕情報", "Subtitle Info"),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format_label.to_string(),
            ),
            (
                tr(locale, "字幕条数", "字幕條數", "字幕数", "Cues").to_string(),
                cues.len().to_string(),
            ),
            (
                tr(
                    locale,
                    "结束时间",
                    "結束時間",
                    "終了タイムスタンプ",
                    "End Timestamp",
                )
                .to_string(),
                last_ts,
            ),
            (
                common_str(locale, CommonKey::Encoding).to_string(),
                encoding.to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

fn render_pim(probe: &FileProbe, bytes: &[u8], ext: &str, locale: Locale) -> Result<PluginView> {
    let (raw, _) = decode_text_auto(bytes);
    let (format_label, cards) = if ext == "ics" {
        (
            tr(
                locale,
                "iCalendar 日历 (ICS)",
                "iCalendar 行事曆 (ICS)",
                "iCalendar カレンダー (ICS)",
                "iCalendar (ICS)",
            ),
            pim::parse_ics(&raw),
        )
    } else {
        (
            tr(
                locale,
                "vCard 联系人 (VCF)",
                "vCard 聯絡人 (VCF)",
                "vCard 連絡先 (VCF)",
                "vCard Contact (VCF)",
            ),
            pim::parse_vcf(&raw),
        )
    };

    let mut card_nodes = Vec::new();
    let mut copy_text = String::new();

    for (idx, c) in cards.iter().take(200).enumerate() {
        copy_text.push_str(&c.title);
        copy_text.push('\n');
        let mut rows = vec![UiNode::Text {
            text: c.title.clone(),
            size: TextSize::Lg,
            weight: TextWeight::Semibold,
            tone: UiTone::Default,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        }];
        for (f_idx, (k, v)) in c.fields.iter().enumerate() {
            copy_text.push_str(&format!("{k}: {v}\n"));
            let mut row_children = vec![
                UiNode::Text {
                    text: format!("{k}:"),
                    size: TextSize::Xs,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
                UiNode::Text {
                    text: v.clone(),
                    size: TextSize::Sm,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: true,
                    truncate: false,
                },
            ];
            if matches!(
                k.as_str(),
                "Phone" | "Email" | "Location" | "URL" | "Website"
            ) {
                row_children.push(UiNode::Button {
                    id: format!("pim-cp-{idx}-{f_idx}"),
                    label: None,
                    icon: Some(IconToken::Copy),
                    tooltip: Some(common_str(locale, CommonKey::Copy).to_string()),
                    primary: false,
                    active: false,
                    ghost: true,
                    disabled: false,
                    binding: None,
                    action: EventTarget::host(HostEffect::CopyText {
                        text: v.clone(),
                        toast: Some(common_str(locale, CommonKey::Copied).to_string()),
                    }),
                });
            }
            rows.push(UiNode::Stack {
                direction: Direction::Row,
                gap: 8.0,
                padding: 2.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: row_children,
            });
        }
        copy_text.push('\n');

        card_nodes.push(UiNode::card(16.0, 6.0, rows));
    }

    let body = if card_nodes.is_empty() {
        notice_card(
            IconToken::Info,
            format_label,
            common_str(locale, CommonKey::Empty),
            UiTone::Muted,
        )
    } else {
        UiNode::Scroll {
            id: "pim-scroll".to_string(),
            horizontal: false,
            child: Box::new(UiNode::Stack {
                direction: Direction::Column,
                gap: 12.0,
                padding: 22.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: Some(780.0),
                children: card_nodes,
            }),
        }
    };

    let entries_unit = tr(locale, "条记录", "筆記錄", "件", "entries");
    let mut view = PluginView::new("dev.glimpse.utility", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format!(
        "{format_label} · {} {entries_unit} · {}",
        cards.len(),
        format_bytes(probe.file_size)
    ));
    view.default_copy = (!copy_text.is_empty()).then_some(DefaultCopy::Text {
        text: copy_text,
        toast: None,
    });
    view.inspector_sections.push(kv_section(
        "pim-meta",
        format_label,
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format_label.to_string(),
            ),
            (
                tr(locale, "条目数", "項目數", "件数", "Entries").to_string(),
                cards.len().to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

fn render_postscript(
    probe: &FileProbe,
    bytes: &[u8],
    ext: &str,
    locale: Locale,
) -> Result<PluginView> {
    let info = postscript::parse_postscript(bytes, ext);
    let mut blobs = std::collections::HashMap::new();

    let body = if let Some((img_bytes, w, h, fmt)) = info.preview_image {
        blobs.insert("eps-preview".to_string(), img_bytes);
        UiNode::MediaStage {
            id: "eps-stage".to_string(),
            source: MediaSource::Blob {
                blob_id: "eps-preview".to_string(),
                format: fmt,
            },
            width: Some(w),
            height: Some(h),
            interactive: true,
            max_height: None,
            caption: info.title.clone(),
            on_click: None,
            expandable: false,
        }
    } else {
        notice_card(
            IconToken::File,
            info.title.as_deref().unwrap_or(info.format_label),
            tr(
                locale,
                "此 PostScript/EPS 文件不包含内嵌 TIFF 预览图，已提取 DSC 文档元数据至右侧信息面板。",
                "此 PostScript/EPS 檔案不包含內嵌 TIFF 預覽圖，已提取 DSC 文件中繼資料至右側面板。",
                "埋め込み TIFF プレビューがありません。DSC メタデータを右パネルに表示しています。",
                "No embedded DOS EPS TIFF preview image found. DSC metadata has been extracted into the Inspector.",
            ),
            UiTone::Default,
        )
    };

    let mut view = PluginView::new("dev.glimpse.utility", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{} · {}",
        info.format_label,
        format_bytes(probe.file_size)
    ));
    view.blobs = blobs;

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            info.format_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(t) = info.title {
        kv.push((
            tr(locale, "标题", "標題", "タイトル", "Title").to_string(),
            t,
        ));
    }
    if let Some(c) = info.creator {
        kv.push((
            tr(locale, "创建程序", "建立程式", "作成アプリ", "Creator").to_string(),
            c,
        ));
    }
    if let Some(d) = info.creation_date {
        kv.push((
            tr(locale, "创建日期", "建立日期", "作成日", "Created").to_string(),
            d,
        ));
    }
    if let Some(bb) = info.bounding_box {
        kv.push((
            tr(
                locale,
                "边界框",
                "邊界框",
                "バウンディングボックス",
                "BoundingBox",
            )
            .to_string(),
            bb,
        ));
    }
    if let Some(p) = info.pages {
        kv.push((common_str(locale, CommonKey::Pages).to_string(), p));
    }
    if let Some(l) = info.language_level {
        kv.push((
            tr(
                locale,
                "PS 语言级别",
                "PS 語言級別",
                "PS レベル",
                "PS Level",
            )
            .to_string(),
            l,
        ));
    }
    view.inspector_sections.push(kv_section(
        "ps-meta",
        tr(
            locale,
            "PostScript 元数据",
            "PostScript 中繼資料",
            "PostScript メタデータ",
            "PostScript Metadata",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn render_chm(
    probe: &FileProbe,
    session: &UtilitySession,
    bytes: &[u8],
    locale: Locale,
) -> Result<PluginView> {
    let info = match chm::parse_chm(bytes) {
        Ok(i) => i,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无效的 CHM 帮助文件",
                    "無效的 CHM 說明檔案",
                    "無効な CHM ヘルプファイル",
                    "Invalid CHM Help File",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            return Ok(PluginView::new(
                "dev.glimpse.utility",
                probe.file_name.clone(),
                body,
            ));
        }
    };

    let needle = session.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&(String, u64)> = info
        .entries
        .iter()
        .filter(|(p, _)| needle.is_empty() || p.to_ascii_lowercase().contains(&needle))
        .collect();

    let columns = vec![
        col(
            "path",
            tr(locale, "内部条目", "內部項目", "エントリ", "Help Entry"),
            3.5,
            240.0,
            TableAlignment::Left,
        ),
        col(
            "size",
            common_str(locale, CommonKey::FileSize),
            1.0,
            100.0,
            TableAlignment::Right,
        ),
    ];
    let rows: Vec<GridRow> = filtered
        .iter()
        .enumerate()
        .map(|(i, (path, sz))| GridRow {
            id: format!("chm-{i}"),
            depth: 0,
            selected: false,
            searchable_text: path.clone(),
            on_click: None,
            cells: vec![
                GridCell::Text { text: path.clone() },
                GridCell::Text {
                    text: format_bytes(*sz),
                },
            ],
        })
        .collect();

    let entries_unit = tr(locale, "个条目", "個項目", "件", "entries");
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
            filter_bar(
                "chm-filter",
                session.filter.clone(),
                common_str(locale, CommonKey::FilterPlaceholder),
                "filter",
                Some(format!(
                    "{}/{} {entries_unit}",
                    filtered.len(),
                    info.entries.len()
                )),
            ),
            UiNode::DataGrid {
                id: "chm-grid".to_string(),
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

    let mut view = PluginView::new("dev.glimpse.utility", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Archive);
    view.subtitle = Some(format!(
        "HTML Help (CHM v{}) · {} {entries_unit} · {}",
        info.version,
        info.entries.len(),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.inspector_sections.push(kv_section(
        "chm-meta",
        tr(
            locale,
            "CHM 帮助文档",
            "CHM 說明文件",
            "CHM アーカイブ",
            "CHM Archive",
        ),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format!("Microsoft CHM (ITSF v{})", info.version),
            ),
            (
                tr(locale, "语言 ID", "語言 ID", "言語 ID", "Language ID").to_string(),
                format!("0x{:04X}", info.language_id),
            ),
            (
                tr(locale, "条目数", "項目數", "エントリ数", "Entries").to_string(),
                info.entries.len().to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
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

export_stateful_plugin!(
    "dev.glimpse.utility",
    UtilitySession,
    open_utility,
    dispatch_utility
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_all_five_utility_formats_end_to_end() {
        let dir = std::env::temp_dir().join(format!("glimpse-util-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Torrent with SHA-1 magnet link
        let tor_path = dir.join("ubuntu.torrent");
        let bencode = b"d8:announce24:http://tracker.local/ann4:infod6:lengthi1048576e4:name10:ubuntu.iso12:piece lengthi262144e6:pieces20:01234567890123456789ee";
        std::fs::write(&tor_path, bencode).unwrap();
        let t_view = open_utility(
            &FileProbe::from_path(&tor_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(t_view.title, "ubuntu.iso");
        match t_view.default_copy {
            Some(DefaultCopy::Text { text, .. }) => {
                assert!(text.starts_with("magnet:?xt=urn:btih:"))
            }
            other => panic!("expected magnet URI copy, got {other:?}"),
        }

        // 2. SRT & ASS subtitles
        let srt_path = dir.join("movie.srt");
        std::fs::write(
            &srt_path,
            "1\n00:00:01,000 --> 00:00:04,000\nHello <i>Glimpse</i>!\n\n2\n00:00:05,000 --> 00:00:08,000\nSecond line.\n",
        )
        .unwrap();
        let s_view = open_utility(
            &FileProbe::from_path(&srt_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(s_view.subtitle.as_deref().unwrap_or("").contains("2 cues"));

        let ass_path = dir.join("anime.ass");
        std::fs::write(
            &ass_path,
            "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\\an8}Opening\\NLine 2\n",
        )
        .unwrap();
        let a_view = open_utility(
            &FileProbe::from_path(&ass_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(a_view.subtitle.as_deref().unwrap_or("").contains("1 cues"));

        // 3. ICS & VCF
        let ics_path = dir.join("meeting.ics");
        std::fs::write(
            &ics_path,
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:Release Sync\r\nDTSTART:20261205T100000Z\r\nLOCATION:Room A\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .unwrap();
        let i_view = open_utility(
            &FileProbe::from_path(&ics_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            i_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 entries")
        );

        let vcf_path = dir.join("alice.vcf");
        std::fs::write(
            &vcf_path,
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Alice Dev\r\nEMAIL:alice@example.com\r\nTEL:+1-555-0100\r\nEND:VCARD\r\n",
        )
        .unwrap();
        let v_view = open_utility(
            &FileProbe::from_path(&vcf_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            v_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 entries")
        );

        // 4. EPS with DSC comments
        let eps_path = dir.join("logo.eps");
        std::fs::write(
            &eps_path,
            "%!PS-Adobe-3.0 EPSF-3.0\n%%Title: Glimpse Logo\n%%BoundingBox: 0 0 200 100\n%%EndComments\n",
        )
        .unwrap();
        let e_view = open_utility(
            &FileProbe::from_path(&eps_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(e_view.subtitle.as_deref().unwrap_or("").contains("EPS"));

        // 5. Synthetic CHM (ITSF + ITSP + PMGL with /index.html)
        let chm_path = dir.join("manual.chm");
        let mut chm_buf = vec![0u8; 96 + 84 + 128];
        chm_buf[0..4].copy_from_slice(b"ITSF");
        chm_buf[4..8].copy_from_slice(&3u32.to_le_bytes());
        chm_buf[72..80].copy_from_slice(&96u64.to_le_bytes()); // ITSP offset
        chm_buf[80..88].copy_from_slice(&(84u64 + 128).to_le_bytes()); // ITSP len
        // ITSP header at 96
        chm_buf[96..100].copy_from_slice(b"ITSP");
        chm_buf[96 + 8..96 + 12].copy_from_slice(&84u32.to_le_bytes()); // header_len
        chm_buf[96 + 16..96 + 20].copy_from_slice(&128u32.to_le_bytes()); // chunk_size
        chm_buf[96 + 36..96 + 40].copy_from_slice(&1u32.to_le_bytes()); // 1 chunk
        // PMGL chunk at 180
        let c = 180;
        chm_buf[c..c + 4].copy_from_slice(b"PMGL");
        chm_buf[c + 4..c + 8].copy_from_slice(&80u32.to_le_bytes()); // free space
        let entry_name = b"/index.html";
        let mut p = c + 20;
        chm_buf[p] = entry_name.len() as u8;
        p += 1;
        chm_buf[p..p + entry_name.len()].copy_from_slice(entry_name);
        p += entry_name.len();
        chm_buf[p] = 0; // section
        chm_buf[p + 1] = 0; // offset
        chm_buf[p + 2] = 64; // length = 64
        std::fs::write(&chm_path, chm_buf).unwrap();
        let c_view = open_utility(
            &FileProbe::from_path(&chm_path).unwrap(),
            &UtilitySession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            c_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 entries")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
