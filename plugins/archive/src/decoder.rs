use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use bzip2_rs::DecoderReader as Bz2Decoder;
use flate2::read::GzDecoder;
use glimpse_core::configure_no_window;
use glimpse_plugin_common::{CommonKey, common_str, locale_of, tr, ui::filter_bar};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EmbeddedTarget, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, HostBridge, HostEffect, IconToken, InspectorField, InspectorSection,
    Justify, PluginView, RenderContext, SaveSource, StatusItem, SurfaceStyle, TableAlignment,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use ruzstd::decoding::StreamingDecoder as ZstdDecoder;
use serde::{Deserialize, Serialize};
use sevenz_rust2::{ArchiveReader as SevenZReader, Password};

use crate::iso_asar::{extract_asar_entry, extract_iso_entry, read_asar, read_iso};

const MAX_ARCHIVE_ENTRIES: usize = 2_000;
const MAX_NESTED_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STREAM_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RAR_HEADER_BYTES: usize = 64 * 1024;
const MAX_RAR_BLOCKS: usize = 200_000;

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveSession {
    #[serde(default)]
    pub expanded_dirs: Vec<String>,
    #[serde(default = "default_true")]
    pub expand_all: bool,
    #[serde(default)]
    pub selected_entry: Option<String>,
    #[serde(default)]
    pub extracted_temp: Option<String>,
    #[serde(default)]
    pub filter: String,
}

const fn default_true() -> bool {
    true
}

impl Default for ArchiveSession {
    fn default() -> Self {
        Self {
            expanded_dirs: Vec::new(),
            expand_all: true,
            selected_entry: None,
            extracted_temp: None,
            filter: String::new(),
        }
    }
}

pub struct ArchiveDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SingleGz,
    SingleBz2,
    SingleXz,
    SingleZst,
    Rar,
    Iso,
    Asar,
}

impl ArchiveDecoder {
    fn detect(probe: &FileProbe) -> Option<ArchiveKind> {
        let lower_name = probe.file_name.to_ascii_lowercase();
        if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
            return Some(ArchiveKind::TarGz);
        }
        if lower_name.ends_with(".tar.bz2")
            || lower_name.ends_with(".tbz2")
            || lower_name.ends_with(".tbz")
        {
            return Some(ArchiveKind::TarBz2);
        }
        if lower_name.ends_with(".tar.xz") || lower_name.ends_with(".txz") {
            return Some(ArchiveKind::TarXz);
        }
        if lower_name.ends_with(".tar.zst") || lower_name.ends_with(".tzst") {
            return Some(ArchiveKind::TarZst);
        }

        if let Some(mime) = probe.mime.as_deref() {
            match mime {
                "application/zip" => return Some(ArchiveKind::Zip),
                "application/x-7z-compressed" => return Some(ArchiveKind::SevenZ),
                "application/x-tar" => return Some(ArchiveKind::Tar),
                "application/vnd.rar" | "application/x-rar-compressed" => {
                    return Some(ArchiveKind::Rar);
                }
                "application/x-iso9660-image" => return Some(ArchiveKind::Iso),
                _ => {}
            }
        }

        match probe.extension.as_deref()? {
            "zip" | "jar" | "whl" | "epub" | "apk" | "ipa" | "nupkg" | "glimpseplugin"
            | "qlplugin" => Some(ArchiveKind::Zip),
            "7z" => Some(ArchiveKind::SevenZ),
            "tar" => Some(ArchiveKind::Tar),
            "gz" => Some(ArchiveKind::SingleGz),
            "bz2" => Some(ArchiveKind::SingleBz2),
            "xz" => Some(ArchiveKind::SingleXz),
            "zst" | "zstd" => Some(ArchiveKind::SingleZst),
            "rar" => Some(ArchiveKind::Rar),
            "iso" => Some(ArchiveKind::Iso),
            "asar" => Some(ArchiveKind::Asar),
            _ => None,
        }
    }
}

#[derive(Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<(String, ArchiveEntry)>,
}

fn build_archive_tree(entries: &[ArchiveEntry]) -> TreeNode {
    let mut root = TreeNode::default();
    for entry in entries {
        let normalized = entry
            .path
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_matches('/')
            .to_string();
        if normalized.is_empty() {
            continue;
        }
        let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let mut cursor = &mut root;
        if entry.is_dir {
            for part in parts {
                cursor = cursor.dirs.entry(part.to_string()).or_default();
            }
        } else {
            for part in &parts[..parts.len() - 1] {
                cursor = cursor.dirs.entry((*part).to_string()).or_default();
            }
            let leaf = parts[parts.len() - 1].to_string();
            cursor.files.push((leaf, entry.clone()));
        }
    }
    root
}

#[allow(clippy::too_many_arguments)]
fn flatten_tree(
    node: &TreeNode,
    prefix: &str,
    depth: u8,
    expand_all: bool,
    expanded: &HashSet<&str>,
    selected_entry: Option<&str>,
    compact_split: bool,
    locale: glimpse_plugin_sdk::Locale,
    rows: &mut Vec<GridRow>,
) {
    use glimpse_plugin_sdk::Locale;
    for (dir_name, child) in &node.dirs {
        let key = if prefix.is_empty() {
            dir_name.clone()
        } else {
            format!("{prefix}/{dir_name}")
        };
        let is_open = expand_all || expanded.contains(key.as_str());
        let child_count = child.dirs.len() + child.files.len();

        let name_node = UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Icon {
                    icon: if is_open {
                        IconToken::ChevronDown
                    } else {
                        IconToken::ChevronRight
                    },
                    size: 12.0,
                    tone: UiTone::Muted,
                },
                UiNode::Icon {
                    icon: if is_open {
                        IconToken::FolderOpen
                    } else {
                        IconToken::Folder
                    },
                    size: 14.0,
                    tone: UiTone::Accent,
                },
                UiNode::Text {
                    text: dir_name.clone(),
                    size: TextSize::Xs,
                    weight: TextWeight::Medium,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            ],
        };

        let count_label = match locale {
            Locale::ZhCn => format!("{child_count} 项"),
            Locale::ZhTw => format!("{child_count} 項"),
            Locale::Ja => format!("{child_count} 件"),
            Locale::En => format!(
                "{child_count} {}",
                if child_count == 1 { "item" } else { "items" }
            ),
        };
        let dir_cells = if compact_split {
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text { text: count_label },
            ]
        } else {
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text { text: count_label },
                GridCell::Text {
                    text: "—".to_string(),
                },
            ]
        };

        rows.push(GridRow {
            id: format!("dir:{key}"),
            depth,
            selected: false,
            searchable_text: key.clone(),
            cells: dir_cells,
            on_click: Some(EventTarget::plugin_with("toggle_dir", key.clone())),
        });

        if is_open {
            flatten_tree(
                child,
                &key,
                depth.saturating_add(1),
                expand_all,
                expanded,
                selected_entry,
                compact_split,
                locale,
                rows,
            );
        }
    }

    let mut files = node.files.clone();
    files.sort_by_key(|a| a.0.to_ascii_lowercase());
    for (leaf, entry) in files {
        let is_selected = selected_entry == Some(entry.path.as_str());
        let name_node = UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Icon {
                    icon: IconToken::File,
                    size: 13.0,
                    tone: UiTone::Muted,
                },
                UiNode::Text {
                    text: leaf.clone(),
                    size: TextSize::Xs,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            ],
        };

        let file_cells = if compact_split {
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text {
                    text: format_bytes(entry.uncompressed_size),
                },
            ]
        } else {
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text {
                    text: format_bytes(entry.uncompressed_size),
                },
                GridCell::Text {
                    text: if entry.compressed_size > 0 {
                        format_bytes(entry.compressed_size)
                    } else {
                        "—".to_string()
                    },
                },
            ]
        };

        rows.push(GridRow {
            id: format!("file:{}", entry.path),
            depth,
            selected: is_selected,
            searchable_text: entry.path.clone(),
            cells: file_cells,
            on_click: Some(EventTarget::plugin_with(
                "preview_entry",
                entry.path.clone(),
            )),
        });
    }
}

struct ArchiveStrings {
    col_entry: &'static str,
    col_uncompressed: &'static str,
    col_compressed: &'static str,
    empty_archive: &'static str,
    collapse_all: &'static str,
    expand_all: &'static str,
    toggle_tree_tip: &'static str,
    inspector_title: &'static str,
    prop_format: &'static str,
    prop_entries: &'static str,
    prop_archive_size: &'static str,
    prop_uncompressed: &'static str,
    prop_ratio: &'static str,
}

fn archive_strings(locale: glimpse_plugin_sdk::Locale) -> ArchiveStrings {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => ArchiveStrings {
            col_entry: "条目",
            col_uncompressed: "解压大小",
            col_compressed: "压缩大小",
            empty_archive: "此压缩包为空",
            collapse_all: "全部折叠",
            expand_all: "全部展开",
            toggle_tree_tip: "展开或折叠压缩包目录树",
            inspector_title: "压缩包",
            prop_format: "格式",
            prop_entries: "条目数",
            prop_archive_size: "压缩包大小",
            prop_uncompressed: "解压后大小",
            prop_ratio: "压缩率",
        },
        Locale::ZhTw => ArchiveStrings {
            col_entry: "項目",
            col_uncompressed: "解壓大小",
            col_compressed: "壓縮大小",
            empty_archive: "此壓縮檔為空",
            collapse_all: "全部摺疊",
            expand_all: "全部展開",
            toggle_tree_tip: "展開或摺疊壓縮檔目錄樹",
            inspector_title: "壓縮檔",
            prop_format: "格式",
            prop_entries: "項目數",
            prop_archive_size: "壓縮檔大小",
            prop_uncompressed: "解壓後大小",
            prop_ratio: "壓縮率",
        },
        Locale::Ja => ArchiveStrings {
            col_entry: "エントリ",
            col_uncompressed: "展開後サイズ",
            col_compressed: "圧縮サイズ",
            empty_archive: "このアーカイブは空です",
            collapse_all: "すべて折りたたむ",
            expand_all: "すべて展開",
            toggle_tree_tip: "アーカイブのフォルダツリーを切替",
            inspector_title: "アーカイブ",
            prop_format: "形式",
            prop_entries: "エントリ数",
            prop_archive_size: "アーカイブサイズ",
            prop_uncompressed: "展開後サイズ",
            prop_ratio: "圧縮率",
        },
        Locale::En => ArchiveStrings {
            col_entry: "Entry",
            col_uncompressed: "Uncompressed",
            col_compressed: "Compressed",
            empty_archive: "This archive is empty",
            collapse_all: "Collapse All",
            expand_all: "Expand All",
            toggle_tree_tip: "Toggle archive folder tree expansion",
            inspector_title: "Archive",
            prop_format: "Format",
            prop_entries: "Entries",
            prop_archive_size: "Archive Size",
            prop_uncompressed: "Uncompressed",
            prop_ratio: "Compressed Ratio",
        },
    }
}

pub fn open_archive(
    probe: &FileProbe,
    session: &ArchiveSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    use glimpse_plugin_sdk::Locale;
    if probe.is_dir {
        bail!("archive plugin does not open directories");
    }
    let locale = locale_of(ctx);
    let kind = ArchiveDecoder::detect(probe)
        .ok_or_else(|| anyhow::anyhow!("unsupported archive format"))?;
    let s = archive_strings(locale);

    let mut is_encrypted = false;
    let (format_label, entries, total_entries, total_uncompressed, total_compressed, truncated) =
        match kind {
            ArchiveKind::Zip => {
                let (res, enc) = read_zip(probe, cancel)?;
                is_encrypted = enc;
                res
            }
            ArchiveKind::SevenZ => read_7z(probe, cancel)?,
            ArchiveKind::Tar => read_tar(File::open(&probe.path)?, "TAR", cancel)?,
            ArchiveKind::TarGz => {
                read_tar(GzDecoder::new(File::open(&probe.path)?), "TAR.GZ", cancel)?
            }
            ArchiveKind::TarBz2 => {
                read_tar(Bz2Decoder::new(File::open(&probe.path)?), "TAR.BZ2", cancel)?
            }
            ArchiveKind::TarXz => {
                let raw = decompress_xz_bounded(&probe.path, MAX_STREAM_SCAN_BYTES)?;
                read_tar(Cursor::new(raw), "TAR.XZ", cancel)?
            }
            ArchiveKind::TarZst => {
                let dec = ZstdDecoder::new(File::open(&probe.path)?)
                    .map_err(|e| anyhow::anyhow!("zstd header error: {e}"))?;
                read_tar(dec, "TAR.ZST", cancel)?
            }
            ArchiveKind::SingleGz => read_single_compressed(probe, "GZIP", ".gz"),
            ArchiveKind::SingleBz2 => read_single_compressed(probe, "BZIP2", ".bz2"),
            ArchiveKind::SingleXz => read_single_compressed(probe, "XZ", ".xz"),
            ArchiveKind::SingleZst => read_single_compressed(probe, "ZSTD", ".zst"),
            ArchiveKind::Rar => read_rar(probe, cancel)?,
            ArchiveKind::Iso => {
                let (mut entries, total, bytes) =
                    read_iso(&probe.path, MAX_ARCHIVE_ENTRIES, cancel)?;
                sort_archive_entries(&mut entries);
                (
                    "ISO 9660".to_string(),
                    entries,
                    total,
                    bytes,
                    probe.file_size,
                    total > MAX_ARCHIVE_ENTRIES,
                )
            }
            ArchiveKind::Asar => {
                let (mut entries, total, bytes) =
                    read_asar(&probe.path, MAX_ARCHIVE_ENTRIES, cancel)?;
                sort_archive_entries(&mut entries);
                (
                    "Electron ASAR".to_string(),
                    entries,
                    total,
                    bytes,
                    probe.file_size,
                    total > MAX_ARCHIVE_ENTRIES,
                )
            }
        };

    let ratio = if total_uncompressed > 0 && total_compressed > 0 {
        let pct = (total_compressed as f64 / total_uncompressed as f64) * 100.0;
        format!("{pct:.1}%")
    } else {
        "—".to_string()
    };

    let filter_q = session.filter.trim().to_ascii_lowercase();
    let visible_entries: Vec<ArchiveEntry> = if filter_q.is_empty() {
        entries
    } else {
        entries
            .into_iter()
            .filter(|e| e.path.to_ascii_lowercase().contains(&filter_q))
            .collect()
    };

    let compact_split = session.selected_entry.is_some() && session.extracted_temp.is_some();
    let tree = build_archive_tree(&visible_entries);
    let expanded_set: HashSet<&str> = session.expanded_dirs.iter().map(String::as_str).collect();
    let mut rows = Vec::new();
    flatten_tree(
        &tree,
        "",
        0,
        session.expand_all || !filter_q.is_empty(),
        &expanded_set,
        session.selected_entry.as_deref(),
        compact_split,
        locale,
        &mut rows,
    );

    let columns = if compact_split {
        vec![
            GridColumn {
                id: "name".to_string(),
                label: s.col_entry.to_string(),
                width_weight: 1.0,
                min_width: 110.0,
                max_width: None,
                align: TableAlignment::Left,
                sortable: false,
            },
            GridColumn {
                id: "uncompressed".to_string(),
                label: s.col_uncompressed.to_string(),
                width_weight: 0.0,
                min_width: 80.0,
                max_width: Some(104.0),
                align: TableAlignment::Right,
                sortable: false,
            },
        ]
    } else {
        vec![
            GridColumn {
                id: "name".to_string(),
                label: s.col_entry.to_string(),
                width_weight: 1.0,
                min_width: 160.0,
                max_width: None,
                align: TableAlignment::Left,
                sortable: false,
            },
            GridColumn {
                id: "uncompressed".to_string(),
                label: s.col_uncompressed.to_string(),
                width_weight: 0.0,
                min_width: 100.0,
                max_width: Some(130.0),
                align: TableAlignment::Right,
                sortable: false,
            },
            GridColumn {
                id: "compressed".to_string(),
                label: s.col_compressed.to_string(),
                width_weight: 0.0,
                min_width: 96.0,
                max_width: Some(124.0),
                align: TableAlignment::Right,
                sortable: false,
            },
        ]
    };

    let grid = UiNode::DataGrid {
        id: "archive-grid".to_string(),
        columns,
        rows,
        sort_col: None,
        sort_asc: true,
        striped: false,
        compact: false,
        show_header: !compact_split,
        empty_message: Some(s.empty_archive.to_string()),
        on_sort: None,
    };

    let body = if let (Some(sel_entry), Some(temp_path)) =
        (&session.selected_entry, &session.extracted_temp)
    {
        let leaf = Path::new(sel_entry)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| sel_entry.clone());

        let tree_header = UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Between,
            surface: SurfaceStyle::PanelHeader,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 6.0,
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
                            icon: IconToken::Archive,
                            size: 13.0,
                            tone: UiTone::Accent,
                        },
                        UiNode::Text {
                            text: probe.file_name.clone(),
                            size: TextSize::Xs,
                            weight: TextWeight::Semibold,
                            tone: UiTone::Default,
                            monospace: false,
                            font_family: None,
                            selectable: false,
                            truncate: true,
                        },
                    ],
                },
                UiNode::Button {
                    id: "archive-tree-toggle".to_string(),
                    label: None,
                    icon: Some(if session.expand_all {
                        IconToken::ChevronsDownUp
                    } else {
                        IconToken::FolderOpen
                    }),
                    custom_svg: None,
                    tooltip: Some(s.toggle_tree_tip.to_string()),
                    primary: false,
                    active: false,
                    ghost: true,
                    disabled: false,
                    binding: None,
                    action: EventTarget::plugin(if session.expand_all {
                        "collapse_all"
                    } else {
                        "expand_all"
                    }),
                },
            ],
        };

        let left_pane = UiNode::Stack {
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
            children: vec![tree_header, grid],
        };

        UiNode::Split {
            id: "archive-split".to_string(),
            left_width: 300.0,
            min_left_width: 200.0,
            max_left_width: 560.0,
            left: Box::new(left_pane),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "archive-entry".to_string(),
                target: EmbeddedTarget::TempFile {
                    path: PathBuf::from(temp_path),
                    display_name: sel_entry.clone(),
                },
                title_override: Some(leaf),
                on_close: Some(EventTarget::plugin("close_preview")),
            }),
        }
    } else {
        let bar = filter_bar(
            "archive-filter",
            &session.filter,
            common_str(locale, CommonKey::FilterPlaceholder),
            "filter",
            Some(format!("{}", visible_entries.len())),
        );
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
            children: vec![bar, grid],
        }
    };

    let mut view = PluginView::new("dev.glimpse.archive", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Archive);
    let sz_arc = format_bytes(probe.file_size);
    let sz_unp = format_bytes(total_uncompressed);
    view.subtitle = Some(match locale {
        Locale::ZhCn => format!("{format_label} · {total_entries} 项 · {sz_arc}（解压 {sz_unp}）"),
        Locale::ZhTw => format!("{format_label} · {total_entries} 項 · {sz_arc}（解壓 {sz_unp}）"),
        Locale::Ja => {
            format!("{format_label} · {total_entries} 項目 · {sz_arc}（展開後 {sz_unp}）")
        }
        Locale::En => {
            format!("{format_label} · {total_entries} items · {sz_arc} (uncompressed {sz_unp})")
        }
    });
    view.session_state = serde_json::to_string(session).ok();

    if is_encrypted {
        view.header_items.push(HeaderItem::Badge {
            text: common_str(locale, CommonKey::Encrypted).to_string(),
            tone: UiTone::Warning,
        });
    }
    if let (Some(sel_entry), Some(temp_path)) = (
        session.selected_entry.as_ref(),
        session.extracted_temp.as_ref(),
    ) {
        let suggested = sel_entry
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("extracted.bin")
            .to_string();
        view.header_items.push(HeaderItem::Button {
            id: "archive-save-entry".to_string(),
            icon: Some(IconToken::Download),
            custom_svg: None,
            label: Some(
                tr(locale, "另存为", "另存新檔", "名前を付けて保存", "Save As").to_string(),
            ),
            tooltip: Some(suggested.clone()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::SaveFile {
                suggested_name: suggested,
                source: SaveSource::Path {
                    path: temp_path.clone(),
                },
            }),
        });
    }
    view.header_items.push(HeaderItem::Button {
        id: "expand-toggle".to_string(),
        icon: Some(if session.expand_all {
            IconToken::Folder
        } else {
            IconToken::FolderOpen
        }),
        custom_svg: None,
        label: Some(if session.expand_all {
            s.collapse_all.to_string()
        } else {
            s.expand_all.to_string()
        }),
        tooltip: Some(s.toggle_tree_tip.to_string()),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::plugin(if session.expand_all {
            "collapse_all"
        } else {
            "expand_all"
        }),
    });

    let mut fmt_item = StatusItem::left("archive-fmt", format_label.clone());
    fmt_item.priority = 10;
    let cnt_text = match locale {
        Locale::ZhCn => format!("{total_entries} 个条目"),
        Locale::ZhTw => format!("{total_entries} 個項目"),
        Locale::Ja => format!("{total_entries} エントリ"),
        Locale::En => format!("{total_entries} entries"),
    };
    let mut cnt_item = StatusItem::left("archive-count", cnt_text);
    cnt_item.priority = 20;
    let unp_text = match locale {
        Locale::ZhCn => format!("解压后 {sz_unp}"),
        Locale::ZhTw => format!("解壓後 {sz_unp}"),
        Locale::Ja => format!("展開後 {sz_unp}"),
        Locale::En => format!("Uncompressed {sz_unp}"),
    };
    let mut unp_item = StatusItem::left("archive-unp", unp_text);
    unp_item.priority = 30;
    view.status_items.push(fmt_item);
    view.status_items.push(cnt_item);
    view.status_items.push(unp_item);
    if truncated {
        let trunc_text = match locale {
            Locale::ZhCn => format!("仅显示前 {MAX_ARCHIVE_ENTRIES} 个条目"),
            Locale::ZhTw => format!("僅顯示前 {MAX_ARCHIVE_ENTRIES} 個項目"),
            Locale::Ja => format!("最初の {MAX_ARCHIVE_ENTRIES} 件を表示中"),
            Locale::En => format!("Showing first {MAX_ARCHIVE_ENTRIES} entries"),
        };
        let mut trunc = StatusItem::left("archive-trunc", trunc_text);
        trunc.tone = UiTone::Warning;
        trunc.priority = 40;
        view.status_items.push(trunc);
    }

    let mut fields = vec![
        InspectorField::kv(s.prop_format, format_label),
        InspectorField::kv(s.prop_entries, total_entries.to_string()),
        InspectorField::kv(s.prop_archive_size, sz_arc),
        InspectorField::kv(s.prop_uncompressed, sz_unp),
        InspectorField::kv(s.prop_ratio, ratio),
    ];
    if is_encrypted {
        fields.push(InspectorField::kv(
            common_str(locale, CommonKey::Encrypted),
            "Yes",
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "archive-details".to_string(),
        title: s.inspector_title.to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
}

type ArchiveScanResult = (String, Vec<ArchiveEntry>, usize, u64, u64, bool);

fn sort_archive_entries(entries: &mut [ArchiveEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.path
                .to_ascii_lowercase()
                .cmp(&b.path.to_ascii_lowercase())
        })
    });
}

fn read_single_compressed(probe: &FileProbe, label: &str, suffix: &str) -> ArchiveScanResult {
    let inner_name = probe
        .file_name
        .strip_suffix(suffix)
        .or_else(|| {
            let lower = probe.file_name.to_ascii_lowercase();
            lower
                .strip_suffix(suffix)
                .map(|s| &probe.file_name[..s.len()])
        })
        .filter(|s| !s.is_empty())
        .unwrap_or("payload.bin")
        .to_string();

    let entries = vec![ArchiveEntry {
        path: inner_name,
        is_dir: false,
        uncompressed_size: probe.file_size,
        compressed_size: probe.file_size,
    }];
    (
        label.to_string(),
        entries,
        1,
        probe.file_size,
        probe.file_size,
        false,
    )
}

fn read_zip(probe: &FileProbe, cancel: &CancelToken) -> Result<(ArchiveScanResult, bool)> {
    let file = File::open(&probe.path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let total_entries = archive.len();
    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut any_encrypted = false;

    for i in 0..total_entries {
        if cancel.is_cancelled() {
            bail!("zip scan cancelled");
        }
        let item = archive.by_index_raw(i)?;
        if item.encrypted() {
            any_encrypted = true;
        }
        let is_dir = item.is_dir();
        let uncompressed = item.size();
        let compressed = item.compressed_size();
        total_uncompressed = total_uncompressed.saturating_add(uncompressed);
        total_compressed = total_compressed.saturating_add(compressed);

        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path: item.name()?.into_owned(),
                is_dir,
                uncompressed_size: uncompressed,
                compressed_size: compressed,
            });
        }
    }

    sort_archive_entries(&mut entries);
    Ok((
        (
            "ZIP".to_string(),
            entries,
            total_entries,
            total_uncompressed,
            total_compressed,
            total_entries > MAX_ARCHIVE_ENTRIES,
        ),
        any_encrypted,
    ))
}

fn read_7z(probe: &FileProbe, cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let reader = SevenZReader::open(&probe.path, Password::empty())
        .map_err(|err| anyhow::anyhow!("failed to open 7z archive: {err}"))?;
    let files = &reader.archive().files;
    let total_entries = files.len();
    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    let mut total_uncompressed = 0u64;

    for item in files {
        if cancel.is_cancelled() {
            bail!("7z scan cancelled");
        }
        let size = item.size;
        total_uncompressed = total_uncompressed.saturating_add(size);
        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path: item.name.clone(),
                is_dir: item.is_directory,
                uncompressed_size: size,
                compressed_size: 0,
            });
        }
    }

    sort_archive_entries(&mut entries);
    Ok((
        "7Z".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        probe.file_size,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn read_tar<R: Read>(
    reader: R,
    format_label: &str,
    cancel: &CancelToken,
) -> Result<ArchiveScanResult> {
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;

    for entry in archive.entries()? {
        if cancel.is_cancelled() {
            bail!("tar scan cancelled");
        }
        let entry = entry?;
        let header = entry.header();
        let is_dir = header.entry_type().is_dir();
        let size = header.size().unwrap_or(0);
        let path = entry.path()?.to_string_lossy().into_owned();
        total_entries += 1;
        total_uncompressed = total_uncompressed.saturating_add(size);

        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path,
                is_dir,
                uncompressed_size: size,
                compressed_size: 0,
            });
        }
    }

    sort_archive_entries(&mut entries);
    Ok((
        format_label.to_string(),
        entries,
        total_entries,
        total_uncompressed,
        0,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

/// Pure-Rust streaming RAR4 & RAR5 header scanner reading file/directory entries directly
/// via `Seek` without loading compressed payloads into RAM or requiring proprietary UnRAR.
fn read_rar(probe: &FileProbe, cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let file = File::open(&probe.path)?;
    let file_len = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(16 * 1024, file);
    let mut sig = [0u8; 8];
    let n = read_up_to(&mut reader, &mut sig)?;
    if n >= 8 && sig == *b"Rar!\x1A\x07\x01\x00" {
        parse_rar5_entries(&mut reader, file_len, cancel)
    } else if n >= 7 && &sig[..7] == b"Rar!\x1A\x07\x00" {
        parse_rar4_entries(&mut reader, file_len, cancel)
    } else {
        bail!("invalid RAR signature");
    }
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<usize> {
    let mut total = 0usize;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn read_vint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *data.get(*pos)?;
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn read_vint_stream<R: Read>(reader: &mut R) -> Option<(u64, u64)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    let mut byte = [0u8; 1];
    for count in 1..=10u64 {
        if reader.read_exact(&mut byte).is_err() {
            return None;
        }
        let b = byte[0];
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some((val, count));
        }
        shift += 7;
    }
    None
}

fn parse_rar5_entries<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    cancel: &CancelToken,
) -> Result<ArchiveScanResult> {
    let mut pos = 8u64;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut hdr_buf = Vec::new();
    let mut blocks_seen = 0usize;

    while pos + 7 <= file_len && blocks_seen < MAX_RAR_BLOCKS {
        blocks_seen += 1;
        if cancel.is_cancelled() {
            bail!("rar5 scan cancelled");
        }
        reader.seek(SeekFrom::Start(pos))?;

        let mut crc = [0u8; 4];
        if reader.read_exact(&mut crc).is_err() {
            break;
        }
        let Some((hdr_size, vint_len)) = read_vint_stream(reader) else {
            break;
        };
        let hdr_start = pos.saturating_add(4).saturating_add(vint_len);
        let Some(hdr_end) = hdr_start.checked_add(hdr_size) else {
            break;
        };
        if hdr_size == 0 || hdr_end > file_len || hdr_size > MAX_RAR_HEADER_BYTES as u64 {
            break;
        }

        hdr_buf.resize(hdr_size as usize, 0);
        if reader.read_exact(&mut hdr_buf).is_err() {
            break;
        }

        let mut hpos = 0usize;
        let Some(hdr_type) = read_vint(&hdr_buf, &mut hpos) else {
            break;
        };
        let Some(hdr_flags) = read_vint(&hdr_buf, &mut hpos) else {
            break;
        };
        let _extra_size = if (hdr_flags & 0x01) != 0 {
            read_vint(&hdr_buf, &mut hpos).unwrap_or(0)
        } else {
            0
        };
        let data_size = if (hdr_flags & 0x02) != 0 {
            read_vint(&hdr_buf, &mut hpos).unwrap_or(0)
        } else {
            0
        };

        // Header type 2 = File header
        if hdr_type == 2 {
            let file_flags = read_vint(&hdr_buf, &mut hpos).unwrap_or(0);
            let unp_size = read_vint(&hdr_buf, &mut hpos).unwrap_or(0);
            let _attrs = read_vint(&hdr_buf, &mut hpos);
            if (file_flags & 0x02) != 0 {
                hpos = hpos.saturating_add(4); // mtime
            }
            if (file_flags & 0x04) != 0 {
                hpos = hpos.saturating_add(4); // data CRC32
            }
            let _comp_info = read_vint(&hdr_buf, &mut hpos);
            let _host_os = read_vint(&hdr_buf, &mut hpos);
            if let Some(name_len) = read_vint(&hdr_buf, &mut hpos) {
                let name_len = name_len as usize;
                if let Some(name_end) = hpos.checked_add(name_len)
                    && name_end <= hdr_buf.len()
                {
                    let name = String::from_utf8_lossy(&hdr_buf[hpos..name_end]).into_owned();
                    let is_dir = (file_flags & 0x01) != 0;
                    total_entries += 1;
                    total_uncompressed = total_uncompressed.saturating_add(unp_size);
                    total_compressed = total_compressed.saturating_add(data_size);
                    if entries.len() < MAX_ARCHIVE_ENTRIES {
                        entries.push(ArchiveEntry {
                            path: name,
                            is_dir,
                            uncompressed_size: unp_size,
                            compressed_size: data_size,
                        });
                    }
                }
            }
        } else if hdr_type == 5 {
            // End of archive
            break;
        }

        let Some(next_pos) = hdr_end.checked_add(data_size) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    sort_archive_entries(&mut entries);
    Ok((
        "RAR5".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn parse_rar4_entries<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    cancel: &CancelToken,
) -> Result<ArchiveScanResult> {
    let mut pos = 7u64;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut hdr_buf = Vec::new();
    let mut blocks_seen = 0usize;

    while pos + 7 <= file_len && blocks_seen < MAX_RAR_BLOCKS {
        blocks_seen += 1;
        if cancel.is_cancelled() {
            bail!("rar4 scan cancelled");
        }
        reader.seek(SeekFrom::Start(pos))?;

        let mut base = [0u8; 7];
        if reader.read_exact(&mut base).is_err() {
            break;
        }
        let head_type = base[2];
        let head_flags = u16::from_le_bytes([base[3], base[4]]);
        let head_size = u16::from_le_bytes([base[5], base[6]]) as usize;
        if head_size < 7 || pos.saturating_add(head_size as u64) > file_len {
            break;
        }

        hdr_buf.resize(head_size, 0);
        hdr_buf[..7].copy_from_slice(&base);
        if head_size > 7 && reader.read_exact(&mut hdr_buf[7..]).is_err() {
            break;
        }

        let mut add_size = if head_type == 0x74 || (head_flags & 0x8000) != 0 {
            if head_size >= 11 {
                u32::from_le_bytes([hdr_buf[7], hdr_buf[8], hdr_buf[9], hdr_buf[10]]) as u64
            } else {
                0
            }
        } else {
            0
        };

        // 0x74 = File header
        if head_type == 0x74 && head_size >= 32 {
            let mut unp_size =
                u32::from_le_bytes([hdr_buf[11], hdr_buf[12], hdr_buf[13], hdr_buf[14]]) as u64;
            let name_size = u16::from_le_bytes([hdr_buf[26], hdr_buf[27]]) as usize;
            let mut name_off = 32usize;
            if (head_flags & 0x0100) != 0 {
                if head_size >= 40 {
                    let high_pack =
                        u32::from_le_bytes([hdr_buf[32], hdr_buf[33], hdr_buf[34], hdr_buf[35]])
                            as u64;
                    let high_unp =
                        u32::from_le_bytes([hdr_buf[36], hdr_buf[37], hdr_buf[38], hdr_buf[39]])
                            as u64;
                    add_size |= high_pack << 32;
                    unp_size |= high_unp << 32;
                }
                name_off += 8; // 64-bit sizes
            }
            if let Some(name_end) = name_off.checked_add(name_size)
                && name_end <= head_size
            {
                let raw_name = &hdr_buf[name_off..name_end];
                let name = String::from_utf8_lossy(raw_name)
                    .split('\0')
                    .next()
                    .unwrap_or("")
                    .replace('\\', "/");
                let is_dir = (head_flags & 0x00E0) == 0x00E0;
                if !name.is_empty() {
                    total_entries += 1;
                    total_uncompressed = total_uncompressed.saturating_add(unp_size);
                    total_compressed = total_compressed.saturating_add(add_size);
                    if entries.len() < MAX_ARCHIVE_ENTRIES {
                        entries.push(ArchiveEntry {
                            path: name,
                            is_dir,
                            uncompressed_size: unp_size,
                            compressed_size: add_size,
                        });
                    }
                }
            }
        } else if head_type == 0x7B {
            break;
        }

        let Some(next_pos) = pos
            .checked_add(head_size as u64)
            .and_then(|p| p.checked_add(add_size))
        else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    sort_archive_entries(&mut entries);
    Ok((
        "RAR".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn decompress_xz_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut out = Vec::new();
    lzma_rs::xz_decompress(&mut reader, &mut out)
        .map_err(|e| anyhow::anyhow!("xz decompression failed: {e}"))?;
    if out.len() as u64 > limit {
        out.truncate(limit as usize);
    }
    Ok(out)
}

/// Safely extracts a single file entry from any supported archive (`.zip`, `.7z`, `.tar`,
/// `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`, `.gz`, `.bz2`, `.xz`, `.zst`, or `.rar`
/// via external `7z`/`unrar` if installed) into a bounded temp file for secondary preview.
pub fn extract_archive_entry_to_temp(archive_path: &Path, entry_path: &str) -> Result<PathBuf> {
    let probe = FileProbe::from_path(archive_path)?;
    let kind = ArchiveDecoder::detect(&probe)
        .ok_or_else(|| anyhow::anyhow!("not a supported archive: {}", archive_path.display()))?;

    let leaf_name = Path::new(entry_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains(".."))
        .unwrap_or("entry.bin");
    let safe_leaf: String = leaf_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();

    let out_dir = std::env::temp_dir().join("glimpse-nested");
    std::fs::create_dir_all(&out_dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dest = out_dir.join(format!("{}-{stamp}-{safe_leaf}", std::process::id()));

    match kind {
        ArchiveKind::Zip => {
            let file = File::open(archive_path)?;
            let mut archive = zip::ZipArchive::new(file)?;
            let item = archive.by_name(entry_path)?;
            if item.is_dir() {
                bail!("cannot preview directory entry");
            }
            if item.size() > MAX_NESTED_PREVIEW_BYTES {
                bail!(
                    "entry exceeds {} secondary-preview limit",
                    format_bytes(MAX_NESTED_PREVIEW_BYTES)
                );
            }
            copy_bounded(item, &dest)?;
        }
        ArchiveKind::SevenZ => {
            let mut reader = SevenZReader::open(archive_path, Password::empty())
                .map_err(|e| anyhow::anyhow!("7z open failed: {e}"))?;
            let meta = reader
                .archive()
                .files
                .iter()
                .find(|f| f.name == entry_path)
                .context("entry not found in 7z archive")?;
            if meta.is_directory {
                bail!("cannot preview directory entry");
            }
            if meta.size > MAX_NESTED_PREVIEW_BYTES {
                bail!(
                    "entry exceeds {} secondary-preview limit",
                    format_bytes(MAX_NESTED_PREVIEW_BYTES)
                );
            }
            let bytes = reader
                .read_file(entry_path)
                .map_err(|e| anyhow::anyhow!("7z extract failed: {e}"))?;
            std::fs::write(&dest, bytes)?;
        }
        ArchiveKind::Tar => {
            extract_tar_entry(File::open(archive_path)?, entry_path, &dest)?;
        }
        ArchiveKind::TarGz => {
            extract_tar_entry(GzDecoder::new(File::open(archive_path)?), entry_path, &dest)?;
        }
        ArchiveKind::TarBz2 => {
            extract_tar_entry(
                Bz2Decoder::new(File::open(archive_path)?),
                entry_path,
                &dest,
            )?;
        }
        ArchiveKind::TarXz => {
            let raw = decompress_xz_bounded(archive_path, MAX_STREAM_SCAN_BYTES)?;
            extract_tar_entry(Cursor::new(raw), entry_path, &dest)?;
        }
        ArchiveKind::TarZst => {
            let dec = ZstdDecoder::new(File::open(archive_path)?)
                .map_err(|e| anyhow::anyhow!("zstd decode error: {e}"))?;
            extract_tar_entry(dec, entry_path, &dest)?;
        }
        ArchiveKind::SingleGz => {
            copy_bounded(GzDecoder::new(File::open(archive_path)?), &dest)?;
        }
        ArchiveKind::SingleBz2 => {
            copy_bounded(Bz2Decoder::new(File::open(archive_path)?), &dest)?;
        }
        ArchiveKind::SingleXz => {
            let raw = decompress_xz_bounded(archive_path, MAX_NESTED_PREVIEW_BYTES)?;
            std::fs::write(&dest, raw)?;
        }
        ArchiveKind::SingleZst => {
            let dec = ZstdDecoder::new(File::open(archive_path)?)
                .map_err(|e| anyhow::anyhow!("zstd decode error: {e}"))?;
            copy_bounded(dec, &dest)?;
        }
        ArchiveKind::Rar => {
            extract_rar_via_system_tool(archive_path, entry_path, &dest)?;
        }
        ArchiveKind::Iso => {
            extract_iso_entry(archive_path, entry_path, &dest, MAX_NESTED_PREVIEW_BYTES)?;
        }
        ArchiveKind::Asar => {
            extract_asar_entry(archive_path, entry_path, &dest, MAX_NESTED_PREVIEW_BYTES)?;
        }
    }

    Ok(dest)
}

fn copy_bounded<R: Read>(reader: R, dest: &Path) -> Result<()> {
    let mut out = File::create(dest)?;
    let mut limited = reader.take(MAX_NESTED_PREVIEW_BYTES + 1);
    let copied = std::io::copy(&mut limited, &mut out)?;
    if copied > MAX_NESTED_PREVIEW_BYTES {
        let _ = std::fs::remove_file(dest);
        bail!(
            "entry exceeds {} secondary-preview limit",
            format_bytes(MAX_NESTED_PREVIEW_BYTES)
        );
    }
    Ok(())
}

fn extract_tar_entry<R: Read>(reader: R, entry_path: &str, dest: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries()? {
        let entry = entry?;
        let current = entry.path()?.to_string_lossy().into_owned();
        if current == entry_path {
            if entry.header().entry_type().is_dir() {
                bail!("cannot preview directory entry");
            }
            return copy_bounded(entry, dest);
        }
    }
    bail!("entry `{entry_path}` not found in tar archive")
}

fn extract_rar_via_system_tool(archive_path: &Path, entry_path: &str, dest: &Path) -> Result<()> {
    // Try system `7z` or `unrar` if installed on the user's machine.
    let candidates: &[(&str, Vec<&str>)] =
        &[("7z", vec!["e", "-so"]), ("unrar", vec!["p", "-inul"])];
    for (bin, args) in candidates {
        let mut cmd = Command::new(bin);
        cmd.args(args).arg(archive_path).arg(entry_path);
        configure_no_window(&mut cmd);
        if let Ok(output) = cmd.output()
            && output.status.success()
            && !output.stdout.is_empty()
            && output.stdout.len() as u64 <= MAX_NESTED_PREVIEW_BYTES
        {
            std::fs::write(dest, &output.stdout)?;
            return Ok(());
        }
    }
    bail!(
        "RAR directory listing is built-in; extracting `{entry_path}` requires 7z or unrar in PATH"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn lists_zip_central_directory_without_extracting() {
        let dir = std::env::temp_dir().join(format!("glimpse-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("sample.zip");

        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("src/main.rs", opts).unwrap();
            writer
                .write_all(b"fn main() { println!(\"hi\"); }\n")
                .unwrap();
            writer.finish().unwrap();
        }

        let probe = FileProbe::from_path(&zip_path).unwrap();
        let view = open_archive(
            &probe,
            &ArchiveSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.subtitle.as_deref().unwrap_or("").starts_with("ZIP"));
        let has_main = view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => {
                    Some(rows.iter().any(|r| r.searchable_text == "src/main.rs"))
                }
                _ => None,
            })
            .unwrap_or(false);
        assert!(has_main, "expected DataGrid with src/main.rs");

        let extracted = extract_archive_entry_to_temp(&zip_path, "src/main.rs").unwrap();
        assert_eq!(
            std::fs::read_to_string(&extracted).unwrap(),
            "fn main() { println!(\"hi\"); }\n"
        );
        let _ = std::fs::remove_file(&extracted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_and_extracts_tar_xz_archive() {
        let dir = std::env::temp_dir().join(format!("glimpse-txz-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let txz_path = dir.join("demo.tar.xz");

        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let data = b"hello from tar.xz!\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "docs/readme.txt", &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let mut xz_bytes = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(&tar_bytes), &mut xz_bytes).unwrap();
        std::fs::write(&txz_path, xz_bytes).unwrap();

        let probe = FileProbe::from_path(&txz_path).unwrap();
        let view = open_archive(
            &probe,
            &ArchiveSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.subtitle.as_deref().unwrap_or("").starts_with("TAR.XZ"));
        let has_readme = view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => {
                    Some(rows.iter().any(|r| r.searchable_text == "docs/readme.txt"))
                }
                _ => None,
            })
            .unwrap_or(false);
        assert!(has_readme, "expected docs/readme.txt row in DataGrid");

        let extracted = extract_archive_entry_to_temp(&txz_path, "docs/readme.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(&extracted).unwrap(),
            "hello from tar.xz!\n"
        );
        let _ = std::fs::remove_file(&extracted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn push_vint(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut byte = (val & 0x7F) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    #[test]
    fn streams_rar5_entries_by_seeking_over_payload() {
        let mut buf = b"Rar!\x1A\x07\x01\x00".to_vec();

        // File header 1 with 128 KiB compressed payload that must be skipped via Seek.
        let payload_len = 128 * 1024u64;
        let mut hdr1 = Vec::new();
        push_vint(&mut hdr1, 2); // type = file
        push_vint(&mut hdr1, 0x02); // flags = has data area
        push_vint(&mut hdr1, payload_len); // data_size
        push_vint(&mut hdr1, 0); // file_flags = regular file
        push_vint(&mut hdr1, 256 * 1024); // unpacked size
        push_vint(&mut hdr1, 0); // attrs
        push_vint(&mut hdr1, 0); // comp_info
        push_vint(&mut hdr1, 0); // host_os
        push_vint(&mut hdr1, 10); // name_len
        hdr1.extend_from_slice(b"a/huge.bin");

        buf.extend_from_slice(&[0u8; 4]); // CRC32
        push_vint(&mut buf, hdr1.len() as u64);
        buf.extend_from_slice(&hdr1);
        buf.resize(buf.len() + payload_len as usize, 0xAB);

        // File header 2 after the skipped payload.
        let mut hdr2 = Vec::new();
        push_vint(&mut hdr2, 2);
        push_vint(&mut hdr2, 0); // no data area
        push_vint(&mut hdr2, 0x01); // directory flag
        push_vint(&mut hdr2, 0);
        push_vint(&mut hdr2, 0);
        push_vint(&mut hdr2, 0);
        push_vint(&mut hdr2, 0);
        push_vint(&mut hdr2, 4);
        hdr2.extend_from_slice(b"docs");

        buf.extend_from_slice(&[0u8; 4]);
        push_vint(&mut buf, hdr2.len() as u64);
        buf.extend_from_slice(&hdr2);

        // End of archive header (type 5)
        buf.extend_from_slice(&[0u8; 4]);
        push_vint(&mut buf, 2);
        buf.extend_from_slice(&[5, 0]);

        let file_len = buf.len() as u64;
        let mut cursor = Cursor::new(buf);
        let (fmt, entries, total, unp, comp, truncated) =
            parse_rar5_entries(&mut cursor, file_len, &CancelToken::new()).unwrap();
        assert_eq!(fmt, "RAR5");
        assert_eq!(total, 2);
        assert_eq!(unp, 256 * 1024);
        assert_eq!(comp, payload_len);
        assert!(!truncated);
        assert_eq!(entries[0].path, "docs");
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].path, "a/huge.bin");
        assert!(!entries[1].is_dir);
    }

    #[test]
    fn streams_rar4_entries_by_seeking_over_payload() {
        let mut buf = b"Rar!\x1A\x07\x00".to_vec();

        let name = b"nested\\hello.txt";
        let head_size = (32 + name.len()) as u16;
        let packed_len = 64 * 1024u32;
        let unpacked_len = 128 * 1024u32;

        let mut hdr = vec![0u8; head_size as usize];
        hdr[2] = 0x74; // FILE_HEAD
        hdr[3..5].copy_from_slice(&0x8000u16.to_le_bytes()); // LONG_BLOCK
        hdr[5..7].copy_from_slice(&head_size.to_le_bytes());
        hdr[7..11].copy_from_slice(&packed_len.to_le_bytes());
        hdr[11..15].copy_from_slice(&unpacked_len.to_le_bytes());
        hdr[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        hdr[32..].copy_from_slice(name);
        buf.extend_from_slice(&hdr);
        buf.resize(buf.len() + packed_len as usize, 0x55);

        // End of archive header (0x7B)
        let mut end = [0u8; 7];
        end[2] = 0x7B;
        end[5..7].copy_from_slice(&7u16.to_le_bytes());
        buf.extend_from_slice(&end);

        let file_len = buf.len() as u64;
        let mut cursor = Cursor::new(buf);
        let (fmt, entries, total, unp, comp, truncated) =
            parse_rar4_entries(&mut cursor, file_len, &CancelToken::new()).unwrap();
        assert_eq!(fmt, "RAR");
        assert_eq!(total, 1);
        assert_eq!(unp, unpacked_len as u64);
        assert_eq!(comp, packed_len as u64);
        assert!(!truncated);
        assert_eq!(entries[0].path, "nested/hello.txt");
    }

    #[test]
    fn emits_save_file_header_action_when_archive_entry_is_selected() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("glimpse-arc-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("sample.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(
                "nested/readme.txt",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zw.write_all(b"hello archive").unwrap();
            zw.finish().unwrap();
        }
        let temp_extracted = dir.join("readme.txt");
        std::fs::write(&temp_extracted, b"hello archive").unwrap();

        let probe = FileProbe::from_path(&zip_path).unwrap();
        let session = ArchiveSession {
            selected_entry: Some("nested/readme.txt".to_string()),
            extracted_temp: Some(temp_extracted.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let view = open_archive(
            &probe,
            &session,
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let has_save = view.header_items.iter().any(|item| {
            matches!(
                item,
                HeaderItem::Button {
                    id,
                    action: EventTarget::Host {
                        effect: HostEffect::SaveFile { suggested_name, .. }
                    },
                    ..
                } if id == "archive-save-entry" && suggested_name == "readme.txt"
            )
        });
        assert!(has_save);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
