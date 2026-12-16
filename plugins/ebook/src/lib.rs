mod comic;
mod epub;
mod html_blocks;
mod mobi_fb2;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin, locale_of, tr,
    ui::{kv_section, notice_card, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, HostBridge, IconToken, InlineSpan, ListItem,
    Locale, MediaSource, PluginView, RenderContext, StatusItem, TextSize, TextWeight, UiNode,
    UiTone, format_bytes, spans_plain_text,
};
use html_blocks::{BookBlock, BookRenderData};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EbookSession {
    #[serde(default)]
    pub chapter_idx: usize,
}

fn dispatch_ebook(
    _probe: &FileProbe,
    session: &mut EbookSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "chapter" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.chapter_idx = idx;
            }
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown ebook event `{other}`"),
    }
}

pub fn open_ebook(
    probe: &FileProbe,
    session: &EbookSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("ebook plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("ebook decode cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");

    if matches!(ext, "cbz" | "cbr" | "cb7" | "cbt") {
        let mut view = comic::open_comic(probe, ext, session.chapter_idx, locale)?;
        view.session_state = serde_json::to_string(session).ok();
        return Ok(view);
    }

    let parsed = match ext {
        "epub" => epub::parse_epub(&probe.path, session.chapter_idx),
        "fb2" => mobi_fb2::parse_fb2(&probe.path, session.chapter_idx, cancel),
        "mobi" | "azw3" => mobi_fb2::parse_mobi(&probe.path, session.chapter_idx),
        _ => bail!("unsupported ebook format `.{ext}`"),
    };

    match parsed {
        Ok(data) => build_book_view(probe, session, data, locale),
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无法解析此电子书",
                    "無法解析此電子書",
                    "この電子書籍を読み込めません",
                    "Unable to open this eBook",
                ),
                format!(
                    "{}\n({err})",
                    tr(
                        locale,
                        "文件可能受 DRM 加密或结构损坏，可点击右上角用默认应用打开。",
                        "檔案可能受 DRM 加密或結構損毀，可點擊右上角以預設應用開啟。",
                        "DRM で保護されているか破損している可能性があります。",
                        "The book may be DRM-protected or corrupted. Use Open in Default App.",
                    )
                ),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.ebook", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::File);
            view.subtitle = Some(format!(
                "{} · {}",
                ext.to_ascii_uppercase(),
                format_bytes(probe.file_size)
            ));
            Ok(view)
        }
    }
}

fn build_book_view(
    probe: &FileProbe,
    session: &EbookSession,
    data: BookRenderData,
    locale: Locale,
) -> Result<PluginView> {
    let mut items = Vec::with_capacity(data.blocks.len() + 2);
    let mut plain_copy = String::new();

    if let Some(cover_id) = &data.cover_blob
        && let Some((_, fmt)) = data.blobs.get(cover_id)
    {
        items.push(ListItem {
            id: "book-cover".to_string(),
            depth: 0,
            selected: false,
            searchable_text: data.title.clone().unwrap_or_default(),
            on_click: None,
            content: UiNode::MediaStage {
                id: "book-cover-img".to_string(),
                source: MediaSource::Blob {
                    blob_id: cover_id.clone(),
                    format: *fmt,
                },
                width: None,
                height: None,
                interactive: false,
                max_height: Some(360.0),
                caption: data.title.clone(),
                on_click: None,
                expandable: false,
            },
        });
    }

    for (idx, blk) in data.blocks.iter().enumerate() {
        match blk {
            BookBlock::Heading { level, text } => {
                plain_copy.push_str(text);
                plain_copy.push_str("\n\n");
                let size = match level {
                    1 => TextSize::H1,
                    2 => TextSize::H2,
                    3 => TextSize::H3,
                    _ => TextSize::Lg,
                };
                items.push(ListItem {
                    id: format!("book-blk-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: text.clone(),
                    on_click: None,
                    content: UiNode::RichText {
                        spans: vec![InlineSpan::Bold { text: text.clone() }],
                        size,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: if idx == 0 { 0.0 } else { 18.0 },
                        margin_bottom: 8.0,
                        line_height: None,
                        bottom_divider: *level <= 2,
                    },
                });
            }
            BookBlock::Paragraph { spans } => {
                let p = spans_plain_text(spans);
                plain_copy.push_str(&p);
                plain_copy.push_str("\n\n");
                items.push(ListItem {
                    id: format!("book-blk-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: p,
                    on_click: None,
                    content: UiNode::RichText {
                        spans: spans.clone(),
                        size: TextSize::Md,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: 0.0,
                        margin_bottom: 8.0,
                        line_height: Some(1.75),
                        bottom_divider: false,
                    },
                });
            }
            BookBlock::Quote { text } => {
                plain_copy.push_str(text);
                plain_copy.push_str("\n\n");
                items.push(ListItem {
                    id: format!("book-blk-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: text.clone(),
                    on_click: None,
                    content: UiNode::RichText {
                        spans: vec![InlineSpan::Italic { text: text.clone() }],
                        size: TextSize::Md,
                        quote_bar: true,
                        indent_level: 0,
                        prefix: None,
                        checked: None,
                        monospace: false,
                        margin_top: 4.0,
                        margin_bottom: 8.0,
                        line_height: Some(1.65),
                        bottom_divider: false,
                    },
                });
            }
            BookBlock::ListItem { spans } => {
                let p = spans_plain_text(spans);
                plain_copy.push_str("• ");
                plain_copy.push_str(&p);
                plain_copy.push('\n');
                items.push(ListItem {
                    id: format!("book-blk-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: p,
                    on_click: None,
                    content: UiNode::RichText {
                        spans: spans.clone(),
                        size: TextSize::Md,
                        quote_bar: false,
                        indent_level: 0,
                        prefix: Some("•".to_string()),
                        checked: None,
                        monospace: false,
                        margin_top: 0.0,
                        margin_bottom: 4.0,
                        line_height: Some(1.62),
                        bottom_divider: false,
                    },
                });
            }
            BookBlock::Image { blob_id, alt } => {
                if let Some((_, fmt)) = data.blobs.get(blob_id) {
                    items.push(ListItem {
                        id: format!("book-blk-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: alt.clone(),
                        on_click: None,
                        content: UiNode::MediaStage {
                            id: format!("book-img-{idx}"),
                            source: MediaSource::Blob {
                                blob_id: blob_id.clone(),
                                format: *fmt,
                            },
                            width: None,
                            height: None,
                            interactive: false,
                            max_height: Some(460.0),
                            caption: (!alt.is_empty()).then(|| alt.clone()),
                            on_click: None,
                            expandable: false,
                        },
                    });
                }
            }
            BookBlock::Rule => {
                items.push(ListItem {
                    id: format!("book-blk-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: String::new(),
                    on_click: None,
                    content: UiNode::Divider,
                });
            }
        }
    }

    let body = UiNode::VirtualList {
        id: "ebook-body".to_string(),
        items,
        fixed_item_height: None,
        empty_message: Some(
            tr(
                locale,
                "此章节暂无文本内容",
                "此章節暫無文字內容",
                "この章にテキストはありません",
                "No text content in this chapter",
            )
            .to_string(),
        ),
        max_content_width: Some(740.0),
        padding_x: Some(40.0),
        padding_y: Some(28.0),
        item_gap: Some(6.0),
    };

    let chapter_count = data.chapters.len().max(1);
    let display_title = data
        .title
        .clone()
        .unwrap_or_else(|| probe.file_name.clone());

    let mut sub_parts = vec![data.format_label.to_string()];
    if let Some(a) = &data.author {
        sub_parts.push(a.clone());
    }
    sub_parts.push(format!("{}/{}", data.active_chapter + 1, chapter_count));
    sub_parts.push(format_bytes(probe.file_size));

    let mut view = PluginView::new("dev.glimpse.ebook", display_title, body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(sub_parts.join(" · "));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = (!plain_copy.trim().is_empty()).then_some(DefaultCopy::Text {
        text: plain_copy,
        toast: None,
    });

    if !data.chapters.is_empty() {
        let toc_items: Vec<ListItem> = data
            .chapters
            .iter()
            .enumerate()
            .map(|(i, ch)| ListItem {
                id: format!("book-ch-{i}"),
                depth: ch.depth,
                selected: i == data.active_chapter,
                searchable_text: ch.title.clone(),
                on_click: Some(EventTarget::plugin_with("chapter", i.to_string())),
                content: UiNode::Text {
                    text: ch.title.clone(),
                    size: TextSize::Xs,
                    weight: if i == data.active_chapter {
                        TextWeight::Semibold
                    } else {
                        TextWeight::Normal
                    },
                    tone: if i == data.active_chapter {
                        UiTone::Accent
                    } else {
                        UiTone::Default
                    },
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            })
            .collect();
        view.left_sidebar = Some(glimpse_plugin_common::ui::outline_sidebar(
            "ebook-toc",
            "ebook-toc-list",
            tr(locale, "章节目录", "章節目錄", "目次", "Chapters"),
            228.0,
            340.0,
            toc_items,
            None,
        ));
    }

    if chapter_count > 1 {
        let ch_label = match locale {
            Locale::ZhCn | Locale::ZhTw => {
                format!("第 {}/{chapter_count} 章", data.active_chapter + 1)
            }
            Locale::Ja => format!("第{}/{chapter_count}章", data.active_chapter + 1),
            Locale::En => format!("Ch {}/{chapter_count}", data.active_chapter + 1),
        };
        view.header_items.push(pagination_header_stepper(
            "ebook-chapter",
            data.active_chapter,
            chapter_count,
            ch_label,
            "chapter",
            None,
        ));
    }

    let mut st_fmt = StatusItem::left("ebook-fmt", data.format_label);
    st_fmt.priority = 10;
    let mut st_ch = StatusItem::left(
        "ebook-ch",
        format!("{}/{chapter_count}", data.active_chapter + 1),
    );
    st_ch.priority = 20;
    view.status_items.push(st_fmt);
    view.status_items.push(st_ch);

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            data.format_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(t) = data.title {
        kv.push((
            tr(locale, "书名", "書名", "タイトル", "Title").to_string(),
            t,
        ));
    }
    if let Some(a) = data.author {
        kv.push((tr(locale, "作者", "作者", "著者", "Author").to_string(), a));
    }
    if let Some(p) = data.publisher {
        kv.push((
            tr(locale, "出版社", "出版社", "出版社", "Publisher").to_string(),
            p,
        ));
    }
    if let Some(l) = data.language {
        kv.push((
            tr(locale, "语言", "語言", "言語", "Language").to_string(),
            l,
        ));
    }
    kv.push((
        tr(locale, "章节数", "章節數", "章数", "Chapters").to_string(),
        chapter_count.to_string(),
    ));
    view.inspector_sections.push(kv_section(
        "ebook-meta",
        tr(
            locale,
            "电子书信息",
            "電子書資訊",
            "電子書籍情報",
            "eBook Info",
        ),
        20,
        kv,
    ));

    for (blob_id, (bytes, _)) in data.blobs {
        view.blobs.insert(blob_id, bytes);
    }

    Ok(view)
}

export_stateful_plugin!(
    "dev.glimpse.ebook",
    EbookSession,
    open_ebook,
    dispatch_ebook
);

#[cfg(test)]
mod tests {
    use std::io::Write;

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
    fn opens_epub_fb2_and_cbz_comic_pageflow() {
        let dir = std::env::temp_dir().join(format!("glimpse-ebook-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Minimal EPUB
        let epub_path = dir.join("book.epub");
        let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let opf = r#"<package><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:title>Rust Journey</dc:title><dc:creator>Ada</dc:creator>
        </metadata><manifest>
            <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
        </manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
        let ch1 = "<html><body><h1>Chapter One</h1><p>Welcome to <b>Glimpse</b>.</p></body></html>";
        let ch2 = "<html><body><h1>Chapter Two</h1><p>Second chapter body.</p></body></html>";
        write_zip(
            &epub_path,
            &[
                ("META-INF/container.xml", container.as_bytes()),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("OEBPS/ch1.xhtml", ch1.as_bytes()),
                ("OEBPS/ch2.xhtml", ch2.as_bytes()),
            ],
        );
        let e_probe = FileProbe::from_path(&epub_path).unwrap();
        let e_view = open_ebook(
            &e_probe,
            &EbookSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(e_view.title, "Rust Journey");
        assert!(e_view.left_sidebar.is_some());
        assert!(!e_view.header_items.is_empty());

        // 2. FB2
        let fb2_path = dir.join("story.fb2");
        let fb2 = r#"<FictionBook><description><title-info><book-title>Starlight</book-title></title-info></description>
            <body><section><title><p>Prologue</p></title><p>Once upon a time.</p></section></body></FictionBook>"#;
        std::fs::write(&fb2_path, fb2).unwrap();
        let f_probe = FileProbe::from_path(&fb2_path).unwrap();
        let f_view = open_ebook(
            &f_probe,
            &EbookSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(f_view.title, "Starlight");

        // 3. CBZ Comic -> PageFlow (minimal 4×6 PNG signature + IHDR)
        let cbz_path = dir.join("issue01.cbz");
        let mut png_bytes = vec![0u8; 33];
        png_bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png_bytes[8..12].copy_from_slice(&13u32.to_be_bytes());
        png_bytes[12..16].copy_from_slice(b"IHDR");
        png_bytes[16..20].copy_from_slice(&4u32.to_be_bytes());
        png_bytes[20..24].copy_from_slice(&6u32.to_be_bytes());
        png_bytes[24] = 8; // bit depth
        png_bytes[25] = 6; // RGBA
        write_zip(
            &cbz_path,
            &[
                ("page_10.png", &png_bytes),
                ("page_2.png", &png_bytes),
                ("page_1.png", &png_bytes),
            ],
        );
        let c_probe = FileProbe::from_path(&cbz_path).unwrap();
        let c_view = open_ebook(
            &c_probe,
            &EbookSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        match &c_view.body {
            UiNode::PageFlow { pages, .. } => {
                assert_eq!(pages.len(), 3);
                // Verify natural sorting (page_1, page_2, page_10)
                assert_eq!(pages[0].searchable_text, "page_1.png");
                assert_eq!(pages[1].searchable_text, "page_2.png");
                assert_eq!(pages[2].searchable_text, "page_10.png");
                assert_eq!(pages[0].width, 4);
                assert_eq!(pages[0].height, 6);
            }
            other => panic!("expected PageFlow for CBZ, got {other:?}"),
        }
        assert!(c_view.header_items.iter().any(|h| matches!(
            h,
            glimpse_plugin_sdk::HeaderItem::Button {
                id,
                action: EventTarget::Host {
                    effect: glimpse_plugin_sdk::HostEffect::PageFlowToggleDualPage { flow_id }
                },
                ..
            } if id == "comic-dual-page" && flow_id == "comic-flow"
        )));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
