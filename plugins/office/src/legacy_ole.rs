//! Pure-Rust OLE2 / Compound File Binary (CFB) metadata fallback for legacy `.doc` and `.ppt`
//! files when no native OS Office preview engine is available.

use std::{io::Read, path::Path};

use glimpse_plugin_common::{
    CommonKey, common_str,
    io::decode_text_auto,
    tr,
    ui::{kv_section, notice_card},
};
use glimpse_plugin_sdk::{
    Align, DefaultCopy, Direction, FileProbe, IconToken, Justify, Locale, PluginView, StatusItem,
    SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

#[derive(Debug, Default)]
struct OleSummary {
    title: Option<String>,
    subject: Option<String>,
    author: Option<String>,
    last_author: Option<String>,
    app_name: Option<String>,
    comments: Option<String>,
    page_count: Option<u32>,
    word_count: Option<u32>,
    streams: Vec<(String, u64)>,
}

pub fn render_legacy_ole_view(
    probe: &FileProbe,
    ext: &str,
    locale: Locale,
    banner: Option<UiNode>,
) -> PluginView {
    let is_ppt = ext.eq_ignore_ascii_case("ppt");
    let format_label = if is_ppt {
        "PowerPoint 97-2003 (PPT)"
    } else {
        "Word 97-2003 (DOC)"
    };

    let summary = parse_ole_summary(&probe.path).unwrap_or_default();

    let mut kv_rows: Vec<(String, String)> = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            format_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(v) = &summary.title {
        kv_rows.push((
            tr(locale, "标题", "標題", "タイトル", "Title").to_string(),
            v.clone(),
        ));
    }
    if let Some(v) = &summary.author {
        kv_rows.push((
            tr(locale, "作者", "作者", "作成者", "Author").to_string(),
            v.clone(),
        ));
    }
    if let Some(v) = &summary.last_author
        && summary.author.as_deref() != Some(v.as_str())
    {
        kv_rows.push((
            tr(
                locale,
                "最后修改者",
                "最後修改者",
                "最終更新者",
                "Last Modified By",
            )
            .to_string(),
            v.clone(),
        ));
    }
    if let Some(v) = &summary.subject {
        kv_rows.push((
            tr(locale, "主题", "主題", "件名", "Subject").to_string(),
            v.clone(),
        ));
    }
    if let Some(v) = &summary.app_name {
        kv_rows.push((
            tr(locale, "创建程序", "建立程式", "作成アプリ", "Application").to_string(),
            v.clone(),
        ));
    }
    if let Some(v) = &summary.comments {
        kv_rows.push((
            tr(locale, "备注", "備註", "コメント", "Comments").to_string(),
            v.clone(),
        ));
    }
    if let Some(pages) = summary.page_count
        && pages > 0
    {
        kv_rows.push((
            tr(locale, "页数", "頁數", "ページ数", "Pages").to_string(),
            pages.to_string(),
        ));
    }
    if let Some(words) = summary.word_count
        && words > 0
    {
        kv_rows.push((
            tr(locale, "字数", "字數", "文字数", "Words").to_string(),
            words.to_string(),
        ));
    }
    if !summary.streams.is_empty() {
        kv_rows.push((
            tr(
                locale,
                "内部流数量",
                "內部串流數",
                "内部ストリーム数",
                "OLE2 Streams",
            )
            .to_string(),
            summary.streams.len().to_string(),
        ));
    }

    let hint_title = tr(
        locale,
        "旧版二进制 Office 文档（属性摘要模式）",
        "舊版二進位 Office 文件（屬性摘要模式）",
        "旧バイナリ Office 文書（メタデータ概要）",
        "Legacy Binary Office Document (Summary Mode)",
    );
    let hint_desc = tr(
        locale,
        "当前环境未检测到可用的系统原生 Office 预览引擎。安装 Microsoft Office（或开启支持预览窗格的套件）后可自动以原版排版渲染，或点击右上角用默认应用打开。",
        "目前環境未偵測到可用的系統原生 Office 預覽引擎。安裝 Microsoft Office 後可自動以原版排版顯示，或點擊右上角以預設應用開啟。",
        "ネイティブ Office プレビューエンジンが見つかりません。Microsoft Office をインストールするか、右上の既定アプリで開いてください。",
        "No native OS Office preview engine is available here. Install Microsoft Office for full layout rendering, or click Open in Default App.",
    );

    let mut card_children = vec![notice_card(
        IconToken::File,
        hint_title,
        hint_desc,
        UiTone::Accent,
    )];

    let mut meta_rows: Vec<UiNode> = Vec::new();
    for (k, v) in &kv_rows {
        meta_rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 12.0,
            padding: 6.0,
            align: Align::Center,
            justify: Justify::Between,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Text {
                    text: k.clone(),
                    size: TextSize::Xs,
                    weight: TextWeight::Medium,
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
                    truncate: true,
                },
            ],
        });
    }
    card_children.push(UiNode::Stack {
        direction: Direction::Column,
        gap: 2.0,
        padding: 14.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::Card,
        border: true,
        rounded: true,
        fill: false,
        max_width: Some(680.0),
        children: meta_rows,
    });

    let scroll_body = UiNode::Scroll {
        id: "office-ole-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 14.0,
            padding: 24.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: card_children,
        }),
    };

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
            children: vec![top_banner, scroll_body],
        }
    } else {
        scroll_body
    };

    let copy_summary = kv_rows
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut view = PluginView::new("dev.glimpse.office", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format!(
        "{format_label} · {}",
        format_bytes(probe.file_size)
    ));
    view.default_copy = Some(DefaultCopy::Text {
        text: copy_summary,
        toast: None,
    });

    let mut st_fmt = StatusItem::left("office-fmt", format_label);
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);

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
        kv_rows,
    ));

    view
}

fn parse_ole_summary(path: &Path) -> Option<OleSummary> {
    let mut comp = cfb::open(path).ok()?;
    let streams = comp
        .walk()
        .filter(|e| e.is_stream())
        .take(64)
        .map(|e| (e.path().to_string_lossy().into_owned(), e.len()))
        .collect();
    let mut out = OleSummary {
        streams,
        ..Default::default()
    };

    if let Ok(mut stream) = comp.open_stream("/\x05SummaryInformation") {
        let mut buf = Vec::new();
        let _ = stream.by_ref().take(256 * 1024).read_to_end(&mut buf);
        parse_property_set(&buf, &mut out);
    }

    Some(out)
}

fn parse_property_set(buf: &[u8], out: &mut OleSummary) {
    if buf.len() < 48 {
        return;
    }
    let section_off = u32::from_le_bytes([buf[44], buf[45], buf[46], buf[47]]) as usize;
    if section_off + 8 > buf.len() {
        return;
    }
    let prop_count = u32::from_le_bytes([
        buf[section_off + 4],
        buf[section_off + 5],
        buf[section_off + 6],
        buf[section_off + 7],
    ])
    .min(64) as usize;

    for i in 0..prop_count {
        let off = section_off + 8 + i * 8;
        if off + 8 > buf.len() {
            break;
        }
        let pid = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
        let rel =
            u32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]) as usize;
        let v_off = section_off.saturating_add(rel);
        if v_off + 8 > buf.len() {
            continue;
        }
        let vt = u32::from_le_bytes([buf[v_off], buf[v_off + 1], buf[v_off + 2], buf[v_off + 3]]);
        match vt {
            // VT_I4 / VT_UI4
            3 | 19 => {
                let n = u32::from_le_bytes([
                    buf[v_off + 4],
                    buf[v_off + 5],
                    buf[v_off + 6],
                    buf[v_off + 7],
                ]);
                match pid {
                    14 => out.page_count = Some(n),
                    15 => out.word_count = Some(n),
                    _ => {}
                }
            }
            // VT_LPSTR (ANSI / UTF-8 / CJK codepage)
            30 => {
                let len = u32::from_le_bytes([
                    buf[v_off + 4],
                    buf[v_off + 5],
                    buf[v_off + 6],
                    buf[v_off + 7],
                ])
                .min(4096) as usize;
                let end = (v_off + 8 + len).min(buf.len());
                let raw = &buf[v_off + 8..end];
                let trimmed_bytes = raw.split(|&b| b == 0).next().unwrap_or(raw);
                let (decoded, _) = decode_text_auto(trimmed_bytes);
                assign_string_prop(pid, decoded.trim().to_string(), out);
            }
            // VT_LPWSTR (UTF-16LE character count)
            31 => {
                let chars = u32::from_le_bytes([
                    buf[v_off + 4],
                    buf[v_off + 5],
                    buf[v_off + 6],
                    buf[v_off + 7],
                ])
                .min(2048) as usize;
                let end = (v_off + 8 + chars * 2).min(buf.len());
                let units: Vec<u16> = buf[v_off + 8..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c))
                    .take_while(|&u| u != 0)
                    .collect();
                let s = String::from_utf16_lossy(&units).trim().to_string();
                assign_string_prop(pid, s, out);
            }
            _ => {}
        }
    }
}

fn assign_string_prop(pid: u32, s: String, out: &mut OleSummary) {
    if s.is_empty() {
        return;
    }
    match pid {
        2 => out.title = Some(s),
        3 => out.subject = Some(s),
        4 => out.author = Some(s),
        6 => out.comments = Some(s),
        8 => out.last_author = Some(s),
        18 => out.app_name = Some(s),
        _ => {}
    }
}
