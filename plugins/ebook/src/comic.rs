use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

use anyhow::{Context, Result};
use glimpse_plugin_common::{
    CommonKey, common_str,
    io::natural_cmp,
    tr,
    ui::{kv_section, notice_card, pagination_header_stepper},
    zip_util::{read_zip_index_bounded, zip_entry_name},
};
use glimpse_plugin_sdk::{
    Align, Direction, EventTarget, FileProbe, HeaderItem, HostEffect, IconToken, ImageFormatKind,
    Justify, ListItem, Locale, MediaSource, PageFitMode, PageFlowItem, PluginView, SidebarSlot,
    StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use zip::ZipArchive;

use crate::html_blocks::detect_image_format;

const COMIC_WINDOW_PAGES: usize = 20;
const MAX_PAGE_IMAGE_BYTES: usize = 16 * 1024 * 1024;

struct ComicPage {
    name: String,
    bytes: Vec<u8>,
    format: ImageFormatKind,
    width: u32,
    height: u32,
}

fn is_image_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("__macosx/") || lower.contains("/._") {
        return false;
    }
    matches!(
        lower.rsplit('.').next(),
        Some("jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
    )
}

pub fn open_comic(
    probe: &FileProbe,
    ext: &str,
    window_idx: usize,
    locale: Locale,
) -> Result<PluginView> {
    let (format_label, total_pages, pages) = match ext {
        "cbz" => load_cbz_window(&probe.path, window_idx)?,
        "cbt" => load_cbt_window(&probe.path, window_idx)?,
        "cb7" => load_cb7_window(&probe.path, window_idx)?,
        "cbr" => {
            let body = notice_card(
                IconToken::Archive,
                tr(
                    locale,
                    "CBR (RAR) 漫画受专有压缩算法限制",
                    "CBR (RAR) 漫畫受專有壓縮演算法限制",
                    "CBR (RAR) コミックは独自の圧縮形式です",
                    "CBR (RAR) Comic Archive",
                ),
                tr(
                    locale,
                    "纯 Rust 环境暂不支持解压专有 RAR4/RAR5 压缩流。建议转换为 CBZ/CB7 格式，或点击右上角用默认漫画阅读器打开。",
                    "純 Rust 環境暫不支援解壓專有 RAR4/RAR5 壓縮串流。建議轉換為 CBZ/CB7 格式，或點擊右上角以預設閱讀器開啟。",
                    "純粋な Rust 環境では RAR 圧縮ストリームの展開に対応していません。CBZ 形式に変換するか、既定のアプリで開いてください。",
                    "Proprietary RAR compression streams are not decoded in pure Rust. Convert to CBZ/CB7 or click Open in Default App.",
                ),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.ebook", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Image);
            view.subtitle = Some(format!("CBR Comic · {}", format_bytes(probe.file_size)));
            return Ok(view);
        }
        _ => anyhow::bail!("unsupported comic archive `.{ext}`"),
    };

    let window_count = total_pages.max(1).div_ceil(COMIC_WINDOW_PAGES);
    let clamped_win = window_idx.min(window_count.saturating_sub(1));
    let page_offset = clamped_win * COMIC_WINDOW_PAGES;

    let mut flow_items = Vec::with_capacity(pages.len());
    let mut thumb_items = Vec::with_capacity(pages.len());
    let mut blobs = std::collections::HashMap::with_capacity(pages.len());

    for (local_idx, page) in pages.into_iter().enumerate() {
        let abs_num = page_offset + local_idx + 1;
        let blob_id = format!("comic-p-{abs_num}");
        let label = format!("P{abs_num}");

        flow_items.push(PageFlowItem {
            id: format!("comic-page-{abs_num}"),
            source: MediaSource::Blob {
                blob_id: blob_id.clone(),
                format: page.format,
            },
            width: page.width,
            height: page.height,
            label: Some(label.clone()),
            searchable_text: page.name.clone(),
        });

        thumb_items.push(ListItem {
            id: format!("comic-thumb-{abs_num}"),
            depth: 0,
            selected: local_idx == 0,
            searchable_text: page.name,
            on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                list_id: "comic-flow".to_string(),
                index: local_idx,
            })),
            content: UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 4.0,
                align: Align::Center,
                justify: Justify::Center,
                surface: SurfaceStyle::None,
                border: false,
                rounded: true,
                fill: false,
                max_width: None,
                children: vec![
                    UiNode::MediaStage {
                        id: format!("comic-thumb-img-{abs_num}"),
                        source: MediaSource::Blob {
                            blob_id: blob_id.clone(),
                            format: page.format,
                        },
                        width: None,
                        height: None,
                        interactive: false,
                        max_height: Some(136.0),
                        caption: None,
                        on_click: None,
                    },
                    UiNode::Text {
                        text: label,
                        size: TextSize::Xs,
                        weight: TextWeight::Medium,
                        tone: UiTone::Muted,
                        monospace: true,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            },
        });

        blobs.insert(blob_id, page.bytes);
    }

    let body = UiNode::PageFlow {
        id: "comic-flow".to_string(),
        pages: flow_items,
        default_fit: PageFitMode::Auto,
        sync_thumb_list_id: Some("comic-thumbs".to_string()),
        empty_message: Some(
            tr(
                locale,
                "压缩包中未发现图片页面",
                "壓縮檔中未發現圖片頁面",
                "アーカイブ内に画像ページがありません",
                "No image pages found in comic archive",
            )
            .to_string(),
        ),
    };

    let mut view = PluginView::new("dev.glimpse.ebook", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Image);
    view.subtitle = Some(format!(
        "{format_label} · {} {} · {}",
        total_pages,
        common_str(locale, CommonKey::Pages),
        format_bytes(probe.file_size)
    ));
    view.blobs = blobs;

    if !thumb_items.is_empty() {
        view.left_sidebar = Some(SidebarSlot {
            id: "comic-sidebar".to_string(),
            title: Some(common_str(locale, CommonKey::Pages).to_string()),
            default_width: 156.0,
            min_width: 112.0,
            max_width: 240.0,
            default_open: true,
            body: Box::new(UiNode::VirtualList {
                id: "comic-thumbs".to_string(),
                items: thumb_items,
                fixed_item_height: Some(168.0),
                empty_message: None,
                max_content_width: None,
                padding_x: Some(8.0),
                padding_y: Some(8.0),
                item_gap: Some(6.0),
            }),
        });
    }

    if total_pages > 1 {
        view.header_items.push(HeaderItem::Button {
            id: "comic-dual-page".to_string(),
            icon: Some(IconToken::Columns2),
            custom_svg: None,
            label: None,
            tooltip: Some(
                tr(
                    locale,
                    "切换单页 / 双页跨页阅读",
                    "切換單頁 / 雙頁跨頁閱讀",
                    "単ページ / 見開き表示を切替",
                    "Toggle Single / Dual-Page Spread",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::PageFlowToggleDualPage {
                flow_id: "comic-flow".to_string(),
            }),
        });
    }

    if window_count > 1 {
        let range_start = page_offset + 1;
        let range_end = (page_offset + COMIC_WINDOW_PAGES).min(total_pages);
        view.header_items.push(pagination_header_stepper(
            "comic-win",
            clamped_win,
            window_count,
            format!("P{range_start}–{range_end} / {total_pages}"),
            "chapter",
            None,
        ));
    }

    let mut st_fmt = StatusItem::left("comic-fmt", format_label);
    st_fmt.priority = 10;
    let mut st_pages = StatusItem::left(
        "comic-pages",
        format!("{total_pages} {}", common_str(locale, CommonKey::Pages)),
    );
    st_pages.priority = 20;
    view.status_items.push(st_fmt);
    view.status_items.push(st_pages);

    view.inspector_sections.push(kv_section(
        "comic-meta",
        tr(
            locale,
            "漫画包信息",
            "漫畫檔資訊",
            "コミック情報",
            "Comic Archive",
        ),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format_label.to_string(),
            ),
            (
                common_str(locale, CommonKey::Pages).to_string(),
                total_pages.to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

fn measure_page(name: String, bytes: Vec<u8>) -> Option<ComicPage> {
    let format = detect_image_format(&bytes)?;
    let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .unwrap_or((1200, 1600));
    Some(ComicPage {
        name,
        bytes,
        format,
        width: width.max(1),
        height: height.max(1),
    })
}

fn load_cbz_window(
    path: &Path,
    window_idx: usize,
) -> Result<(&'static str, usize, Vec<ComicPage>)> {
    let file = File::open(path).context("failed to open CBZ archive")?;
    let mut zip = ZipArchive::new(file).context("invalid CBZ ZIP archive")?;

    let mut image_entries: Vec<(usize, String)> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index_raw(i)
            && !entry.is_dir()
        {
            let name = zip_entry_name(&entry);
            if is_image_filename(&name) {
                image_entries.push((i, name));
            }
        }
    }
    image_entries.sort_by(|a, b| natural_cmp(&a.1, &b.1));
    let total = image_entries.len();
    let start = window_idx.saturating_mul(COMIC_WINDOW_PAGES).min(total);
    let end = (start + COMIC_WINDOW_PAGES).min(total);

    let mut pages = Vec::with_capacity(end.saturating_sub(start));
    for &(idx, ref name) in &image_entries[start..end] {
        if let Ok((_, bytes)) = read_zip_index_bounded(&mut zip, idx, MAX_PAGE_IMAGE_BYTES)
            && let Some(p) = measure_page(name.clone(), bytes)
        {
            pages.push(p);
        }
    }
    Ok(("CBZ Comic", total, pages))
}

fn load_cbt_window(
    path: &Path,
    window_idx: usize,
) -> Result<(&'static str, usize, Vec<ComicPage>)> {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let file = File::open(path).context("failed to open CBT archive")?;
    let mut archive = tar::Archive::new(file);
    for entry_res in archive.entries()? {
        let Ok(mut entry) = entry_res else {
            continue;
        };
        let Ok(p) = entry.path() else {
            continue;
        };
        let name = p.to_string_lossy().into_owned();
        if !is_image_filename(&name) || entry.size() > MAX_PAGE_IMAGE_BYTES as u64 {
            continue;
        }
        let mut buf = Vec::new();
        if entry
            .by_ref()
            .take(MAX_PAGE_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .is_ok()
            && buf.len() <= MAX_PAGE_IMAGE_BYTES
        {
            entries.push((name, buf));
        }
        if entries.len() >= 400 {
            break;
        }
    }
    entries.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    let total = entries.len();
    let start = window_idx.saturating_mul(COMIC_WINDOW_PAGES).min(total);
    let end = (start + COMIC_WINDOW_PAGES).min(total);
    let pages = entries
        .into_iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .filter_map(|(name, bytes)| measure_page(name, bytes))
        .collect();
    Ok(("CBT Comic", total, pages))
}

fn load_cb7_window(
    path: &Path,
    window_idx: usize,
) -> Result<(&'static str, usize, Vec<ComicPage>)> {
    let mut file = File::open(path).context("failed to open CB7 archive")?;
    let len = file.metadata()?.len();
    let mut reader = sevenz_rust2::ArchiveReader::new(&mut file, sevenz_rust2::Password::empty())
        .map_err(|e| anyhow::anyhow!("invalid CB7 archive ({len} bytes): {e}"))?;

    let mut names: Vec<String> = reader
        .archive()
        .files
        .iter()
        .filter(|f| !f.is_directory && is_image_filename(&f.name))
        .map(|f| f.name.clone())
        .collect();
    names.sort_by(|a, b| natural_cmp(a, b));

    let total = names.len();
    let start = window_idx.saturating_mul(COMIC_WINDOW_PAGES).min(total);
    let end = (start + COMIC_WINDOW_PAGES).min(total);
    let wanted: std::collections::HashSet<String> = names[start..end].iter().cloned().collect();

    let mut extracted: Vec<(String, Vec<u8>)> = Vec::with_capacity(wanted.len());
    let _ = reader.for_each_entries(|entry, r| {
        if wanted.contains(&entry.name) && entry.size <= MAX_PAGE_IMAGE_BYTES as u64 {
            let mut buf = Vec::new();
            if r.take(MAX_PAGE_IMAGE_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .is_ok()
                && buf.len() <= MAX_PAGE_IMAGE_BYTES
            {
                extracted.push((entry.name.clone(), buf));
            }
        }
        Ok(true)
    });
    extracted.sort_by(|a, b| natural_cmp(&a.0, &b.0));

    let pages = extracted
        .into_iter()
        .filter_map(|(name, bytes)| measure_page(name, bytes))
        .collect();
    Ok(("CB7 Comic", total, pages))
}
