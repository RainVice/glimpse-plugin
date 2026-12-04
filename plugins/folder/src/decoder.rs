use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EmbeddedTarget, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, IconToken, InspectorField, InspectorSection, Justify, PluginView,
    StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone, format_bytes,
    format_epoch_utc,
};
use serde::{Deserialize, Serialize};

const MAX_LISTED_ENTRIES_PER_DIR: usize = 300;
const MAX_TOTAL_VISIBLE_ROWS: usize = 2_000;
const MAX_TREE_DEPTH: u8 = 8;
const MAX_SUBDIR_COUNT_SCAN: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderSession {
    pub sort_col: usize,
    pub sort_asc: bool,
    pub expanded_dirs: Vec<String>,
    pub selected_file: Option<String>,
}

impl Default for FolderSession {
    fn default() -> Self {
        Self {
            sort_col: 0,
            sort_asc: true,
            expanded_dirs: Vec::new(),
            selected_file: None,
        }
    }
}

#[derive(Debug, Clone)]
struct ScannedEntry {
    name: String,
    full_path: PathBuf,
    is_dir: bool,
    size: u64,
    child_dirs: Option<u64>,
    child_files: Option<u64>,
    modified_epoch: Option<u64>,
}

struct DirScan {
    entries: Vec<ScannedEntry>,
    dir_count: u64,
    file_count: u64,
    total_bytes: u64,
    truncated: bool,
}

fn count_direct_children(dir: &Path, cancel: &CancelToken) -> (Option<u64>, Option<u64>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return (None, None);
    };
    let mut dirs = 0u64;
    let mut files = 0u64;
    for item in read_dir.take(MAX_SUBDIR_COUNT_SCAN) {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(child) = item else {
            continue;
        };
        let is_dir = child
            .file_type()
            .map(|ft| ft.is_dir())
            .unwrap_or_else(|_| child.metadata().is_ok_and(|m| m.is_dir()));
        if is_dir {
            dirs += 1;
        } else {
            files += 1;
        }
    }
    (Some(dirs), Some(files))
}

fn scan_directory(
    dir: &Path,
    sort_col: usize,
    sort_asc: bool,
    cancel: &CancelToken,
) -> Result<DirScan> {
    let mut entries = Vec::new();
    let mut dir_count = 0u64;
    let mut file_count = 0u64;
    let mut total_bytes = 0u64;
    let mut truncated = false;

    for entry in fs::read_dir(dir)? {
        if cancel.is_cancelled() {
            bail!("folder scan cancelled");
        }
        let entry = entry?;
        let full_path = entry.path();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, |m| m.len())
        };

        if is_dir {
            dir_count += 1;
        } else {
            file_count += 1;
            total_bytes = total_bytes.saturating_add(size);
        }

        if entries.len() < MAX_LISTED_ENTRIES_PER_DIR {
            let (child_dirs, child_files) = if is_dir {
                count_direct_children(&full_path, cancel)
            } else {
                (None, None)
            };
            let modified_epoch = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            entries.push(ScannedEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                full_path,
                is_dir,
                size,
                child_dirs,
                child_files,
                modified_epoch,
            });
        } else {
            truncated = true;
        }
    }

    sort_entries(&mut entries, sort_col, sort_asc);
    Ok(DirScan {
        entries,
        dir_count,
        file_count,
        total_bytes,
        truncated,
    })
}

fn sort_entries(entries: &mut [ScannedEntry], sort_col: usize, sort_asc: bool) {
    entries.sort_by(|a, b| {
        // Keep folders grouped ahead of files for natural IDE navigation.
        let group = b.is_dir.cmp(&a.is_dir);
        if group != std::cmp::Ordering::Equal {
            return group;
        }
        let ord = match sort_col {
            1 => a
                .modified_epoch
                .unwrap_or(0)
                .cmp(&b.modified_epoch.unwrap_or(0)),
            2 => {
                let a_val = if a.is_dir {
                    a.child_dirs.unwrap_or(0) + a.child_files.unwrap_or(0)
                } else {
                    a.size
                };
                let b_val = if b.is_dir {
                    b.child_dirs.unwrap_or(0) + b.child_files.unwrap_or(0)
                } else {
                    b.size
                };
                a_val.cmp(&b_val)
            }
            _ => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
        };
        let ord = if sort_asc { ord } else { ord.reverse() };
        ord.then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
}

struct FolderStrings {
    empty_short: &'static str,
    empty_folder: &'static str,
    col_name: &'static str,
    col_modified: &'static str,
    col_size_items: &'static str,
    empty_list: &'static str,
    collapse: &'static str,
    collapse_tip: &'static str,
    refresh_tip: &'static str,
    truncated: &'static str,
    inspector_title: &'static str,
    prop_folders: &'static str,
    prop_files: &'static str,
    prop_direct_size: &'static str,
}

fn folder_strings(locale: glimpse_plugin_sdk::Locale) -> FolderStrings {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => FolderStrings {
            empty_short: "空",
            empty_folder: "空文件夹",
            col_name: "名称",
            col_modified: "修改时间",
            col_size_items: "大小 / 项目",
            empty_list: "此文件夹为空",
            collapse: "全部折叠",
            collapse_tip: "折叠所有已展开的文件夹",
            refresh_tip: "刷新文件夹列表",
            truncated: "列表已截断",
            inspector_title: "文件夹",
            prop_folders: "子文件夹",
            prop_files: "文件数",
            prop_direct_size: "直属大小",
        },
        Locale::ZhTw => FolderStrings {
            empty_short: "空",
            empty_folder: "空資料夾",
            col_name: "名稱",
            col_modified: "修改時間",
            col_size_items: "大小 / 項目",
            empty_list: "此資料夾為空",
            collapse: "全部摺疊",
            collapse_tip: "摺疊所有已展開的資料夾",
            refresh_tip: "重新整理資料夾清單",
            truncated: "清單已截斷",
            inspector_title: "資料夾",
            prop_folders: "子資料夾",
            prop_files: "檔案數",
            prop_direct_size: "直屬大小",
        },
        Locale::Ja => FolderStrings {
            empty_short: "空",
            empty_folder: "空のフォルダ",
            col_name: "名前",
            col_modified: "更新日時",
            col_size_items: "サイズ / 項目",
            empty_list: "このフォルダは空です",
            collapse: "すべて折りたたむ",
            collapse_tip: "展開されたフォルダをすべて折りたたむ",
            refresh_tip: "フォルダ一覧を更新",
            truncated: "一覧を切り詰めました",
            inspector_title: "フォルダ",
            prop_folders: "フォルダ数",
            prop_files: "ファイル数",
            prop_direct_size: "直下のサイズ",
        },
        Locale::En => FolderStrings {
            empty_short: "Empty",
            empty_folder: "Empty folder",
            col_name: "Name",
            col_modified: "Modified",
            col_size_items: "Size / Items",
            empty_list: "This folder is empty",
            collapse: "Collapse",
            collapse_tip: "Collapse all expanded folders",
            refresh_tip: "Refresh folder listing",
            truncated: "List truncated",
            inspector_title: "Folder",
            prop_folders: "Folders",
            prop_files: "Files",
            prop_direct_size: "Direct Size",
        },
    }
}

fn format_folder_counts(locale: glimpse_plugin_sdk::Locale, dirs: u64, files: u64) -> String {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => format!("{dirs} 个文件夹 · {files} 个文件"),
        Locale::ZhTw => format!("{dirs} 個資料夾 · {files} 個檔案"),
        Locale::Ja => format!("{dirs} フォルダ · {files} ファイル"),
        Locale::En => format!("{dirs} folders · {files} files"),
    }
}

fn format_subdir_summary(
    locale: glimpse_plugin_sdk::Locale,
    child_dirs: Option<u64>,
    child_files: Option<u64>,
) -> String {
    use glimpse_plugin_sdk::Locale;
    let s = folder_strings(locale);
    match (child_dirs, child_files) {
        (Some(0), Some(0)) => s.empty_short.to_string(),
        (Some(d), Some(0)) => match locale {
            Locale::ZhCn => format!("{d} 个文件夹"),
            Locale::ZhTw => format!("{d} 個資料夾"),
            Locale::Ja => format!("{d} フォルダ"),
            Locale::En => format!("{d} {}", if d == 1 { "folder" } else { "folders" }),
        },
        (Some(0), Some(f)) => match locale {
            Locale::ZhCn => format!("{f} 个文件"),
            Locale::ZhTw => format!("{f} 個檔案"),
            Locale::Ja => format!("{f} ファイル"),
            Locale::En => format!("{f} {}", if f == 1 { "file" } else { "files" }),
        },
        (Some(d), Some(f)) => match locale {
            Locale::ZhCn => format!("{d} 夹 · {f} 项"),
            Locale::ZhTw => format!("{d} 夾 · {f} 項"),
            Locale::Ja => format!("{d} フォルダ · {f} 件"),
            Locale::En => format!("{d}d · {f}f"),
        },
        _ => "—".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn append_tree_rows(
    entries: &[ScannedEntry],
    depth: u8,
    expanded: &HashSet<&str>,
    selected_file: Option<&str>,
    compact_split: bool,
    sort_col: usize,
    sort_asc: bool,
    locale: glimpse_plugin_sdk::Locale,
    rows: &mut Vec<GridRow>,
    truncated: &mut bool,
    cancel: &CancelToken,
) {
    let s = folder_strings(locale);
    for entry in entries {
        if rows.len() >= MAX_TOTAL_VISIBLE_ROWS {
            *truncated = true;
            return;
        }
        let full_str = entry.full_path.to_string_lossy().into_owned();
        let is_expanded = entry.is_dir && expanded.contains(full_str.as_str());
        let is_selected = !entry.is_dir && selected_file == Some(full_str.as_str());

        let name_node = if entry.is_dir {
            UiNode::Stack {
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
                        icon: if is_expanded {
                            IconToken::ChevronDown
                        } else {
                            IconToken::ChevronRight
                        },
                        size: 12.0,
                        tone: UiTone::Muted,
                    },
                    UiNode::Icon {
                        icon: if is_expanded {
                            IconToken::FolderOpen
                        } else {
                            IconToken::Folder
                        },
                        size: 14.0,
                        tone: UiTone::Accent,
                    },
                    UiNode::Text {
                        text: entry.name.clone(),
                        size: TextSize::Xs,
                        weight: TextWeight::Medium,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            }
        } else {
            UiNode::Stack {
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
                        text: entry.name.clone(),
                        size: TextSize::Xs,
                        weight: TextWeight::Normal,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            }
        };

        let size_text = if entry.is_dir {
            format_subdir_summary(locale, entry.child_dirs, entry.child_files)
        } else {
            format_bytes(entry.size)
        };

        let cells = if compact_split {
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text { text: size_text },
            ]
        } else {
            let mod_text = entry
                .modified_epoch
                .map(format_epoch_utc)
                .unwrap_or_else(|| "—".to_string());
            vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text { text: mod_text },
                GridCell::Text { text: size_text },
            ]
        };

        let on_click = if entry.is_dir {
            EventTarget::plugin_with("toggle_dir", full_str.clone())
        } else {
            EventTarget::plugin_with("select_file", full_str.clone())
        };

        rows.push(GridRow {
            id: full_str.clone(),
            depth,
            selected: is_selected,
            searchable_text: entry.name.clone(),
            cells,
            on_click: Some(on_click),
        });

        if is_expanded
            && depth < MAX_TREE_DEPTH
            && let Ok(sub) = scan_directory(&entry.full_path, sort_col, sort_asc, cancel)
        {
            if sub.truncated {
                *truncated = true;
            }
            if sub.entries.is_empty() && rows.len() < MAX_TOTAL_VISIBLE_ROWS {
                let empty_cells = if compact_split {
                    vec![
                        GridCell::Node {
                            node: Box::new(UiNode::muted_text(s.empty_folder)),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                    ]
                } else {
                    vec![
                        GridCell::Node {
                            node: Box::new(UiNode::muted_text(s.empty_folder)),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                    ]
                };
                rows.push(GridRow {
                    id: format!("{full_str}::__empty__"),
                    depth: depth + 1,
                    selected: false,
                    searchable_text: String::new(),
                    cells: empty_cells,
                    on_click: None,
                });
            } else {
                append_tree_rows(
                    &sub.entries,
                    depth + 1,
                    expanded,
                    selected_file,
                    compact_split,
                    sort_col,
                    sort_asc,
                    locale,
                    rows,
                    truncated,
                    cancel,
                );
            }
        }
    }
}

pub fn open_folder(
    probe: &FileProbe,
    session: &FolderSession,
    locale: glimpse_plugin_sdk::Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let s = folder_strings(locale);
    let root_scan = scan_directory(&probe.path, session.sort_col, session.sort_asc, cancel)?;
    let expanded_set: HashSet<&str> = session.expanded_dirs.iter().map(String::as_str).collect();
    let compact_split = session.selected_file.is_some();
    let mut rows = Vec::with_capacity(root_scan.entries.len());
    let mut truncated = root_scan.truncated;

    append_tree_rows(
        &root_scan.entries,
        0,
        &expanded_set,
        session.selected_file.as_deref(),
        compact_split,
        session.sort_col,
        session.sort_asc,
        locale,
        &mut rows,
        &mut truncated,
        cancel,
    );

    let (columns, display_sort_col) = if compact_split {
        let sort_idx = match session.sort_col {
            0 => Some(0),
            2 => Some(1),
            _ => None,
        };
        (
            vec![
                GridColumn {
                    id: "name".to_string(),
                    label: s.col_name.to_string(),
                    width_weight: 1.0,
                    min_width: 110.0,
                    max_width: None,
                    align: TableAlignment::Left,
                    sortable: true,
                },
                GridColumn {
                    id: "size".to_string(),
                    label: s.col_size_items.to_string(),
                    width_weight: 0.0,
                    min_width: 82.0,
                    max_width: Some(108.0),
                    align: TableAlignment::Right,
                    sortable: true,
                },
            ],
            sort_idx,
        )
    } else {
        (
            vec![
                GridColumn {
                    id: "name".to_string(),
                    label: s.col_name.to_string(),
                    width_weight: 1.0,
                    min_width: 160.0,
                    max_width: None,
                    align: TableAlignment::Left,
                    sortable: true,
                },
                GridColumn {
                    id: "modified".to_string(),
                    label: s.col_modified.to_string(),
                    width_weight: 0.0,
                    min_width: 126.0,
                    max_width: Some(150.0),
                    align: TableAlignment::Right,
                    sortable: true,
                },
                GridColumn {
                    id: "size".to_string(),
                    label: s.col_size_items.to_string(),
                    width_weight: 0.0,
                    min_width: 108.0,
                    max_width: Some(140.0),
                    align: TableAlignment::Right,
                    sortable: true,
                },
            ],
            Some(session.sort_col),
        )
    };

    let grid = UiNode::DataGrid {
        id: "folder-grid".to_string(),
        columns,
        rows,
        sort_col: display_sort_col,
        sort_asc: session.sort_asc,
        striped: false,
        compact: false,
        show_header: !compact_split,
        empty_message: Some(s.empty_list.to_string()),
        on_sort: Some(EventTarget::plugin("sort")),
    };

    let body = if let Some(sel) = &session.selected_file {
        let sel_path = PathBuf::from(sel);
        let title_override = sel_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());

        let mut hdr_actions = vec![UiNode::Button {
            id: "folder-tree-sort".to_string(),
            label: None,
            icon: Some(IconToken::ArrowUpDown),
            tooltip: Some(format_sort_cycle_tip(
                locale,
                session.sort_col,
                session.sort_asc,
            )),
            primary: false,
            active: false,
            ghost: true,
            disabled: false,
            action: EventTarget::plugin("cycle_sort"),
        }];
        if !session.expanded_dirs.is_empty() {
            hdr_actions.push(UiNode::Button {
                id: "folder-tree-collapse".to_string(),
                label: None,
                icon: Some(IconToken::ChevronsDownUp),
                tooltip: Some(s.collapse_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                action: EventTarget::plugin("collapse_all"),
            });
        }

        let tree_header = UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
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
                            icon: IconToken::Folder,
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
                UiNode::Stack {
                    direction: Direction::Row,
                    gap: 2.0,
                    padding: 0.0,
                    align: Align::Center,
                    justify: Justify::End,
                    surface: SurfaceStyle::None,
                    border: false,
                    rounded: false,
                    fill: false,
                    max_width: None,
                    children: hdr_actions,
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
            id: "folder-split".to_string(),
            left_width: 300.0,
            min_left_width: 200.0,
            max_left_width: 560.0,
            left: Box::new(left_pane),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "folder-child".to_string(),
                target: EmbeddedTarget::Path { path: sel_path },
                title_override,
                on_close: Some(EventTarget::plugin("close_preview")),
            }),
        }
    } else {
        grid
    };

    let counts_label = format_folder_counts(locale, root_scan.dir_count, root_scan.file_count);
    let mut view = PluginView::new("dev.glimpse.folder", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Folder);
    view.subtitle = Some(format!(
        "{counts_label} · {}",
        format_bytes(root_scan.total_bytes)
    ));
    view.session_state = serde_json::to_string(session).ok();

    if !session.expanded_dirs.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "collapse-all".to_string(),
            icon: Some(IconToken::ChevronsDownUp),
            label: Some(s.collapse.to_string()),
            tooltip: Some(s.collapse_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::plugin("collapse_all"),
        });
    }
    view.header_items.push(HeaderItem::Button {
        id: "refresh".to_string(),
        icon: Some(IconToken::Refresh),
        label: None,
        tooltip: Some(s.refresh_tip.to_string()),
        active: false,
        primary: false,
        disabled: false,
        action: EventTarget::plugin("refresh"),
    });

    let mut counts = StatusItem::left("folder-counts", counts_label);
    counts.priority = 10;
    let mut bytes_item = StatusItem::left("folder-bytes", format_bytes(root_scan.total_bytes));
    bytes_item.priority = 20;
    view.status_items.push(counts);
    view.status_items.push(bytes_item);

    if truncated {
        let mut trunc = StatusItem::left("folder-trunc", s.truncated);
        trunc.tone = UiTone::Warning;
        trunc.priority = 30;
        view.status_items.push(trunc);
    }

    view.inspector_sections.push(InspectorSection {
        id: "folder-details".to_string(),
        title: s.inspector_title.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv(s.prop_folders, root_scan.dir_count.to_string()),
            InspectorField::kv(s.prop_files, root_scan.file_count.to_string()),
            InspectorField::kv(s.prop_direct_size, format_bytes(root_scan.total_bytes)),
        ],
    });

    Ok(view)
}

fn format_sort_cycle_tip(
    locale: glimpse_plugin_sdk::Locale,
    sort_col: usize,
    sort_asc: bool,
) -> String {
    use glimpse_plugin_sdk::Locale;
    let dir = if sort_asc { "↑" } else { "↓" };
    match (locale, sort_col) {
        (Locale::ZhCn, 2) => format!("排序：大小 {dir}（点击切换）"),
        (Locale::ZhCn, _) => format!("排序：名称 {dir}（点击切换）"),
        (Locale::ZhTw, 2) => format!("排序：大小 {dir}（點擊切換）"),
        (Locale::ZhTw, _) => format!("排序：名稱 {dir}（點擊切換）"),
        (Locale::Ja, 2) => format!("並び替え：サイズ {dir}（クリックで切替）"),
        (Locale::Ja, _) => format!("並び替え：名前 {dir}（クリックで切替）"),
        (Locale::En, 2) => format!("Sort: Size {dir} (click to cycle)"),
        (Locale::En, _) => format!("Sort: Name {dir} (click to cycle)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glimpse_plugin_sdk::Locale;

    #[test]
    fn reports_empty_folders_subfolder_counts_and_nested_split() {
        let root = std::env::temp_dir().join(format!("glimpse-folder-v2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let empty_sub = root.join("empty-sub");
        let populated_sub = root.join("populated");
        let nested_sub = populated_sub.join("nested");
        fs::create_dir_all(&empty_sub).unwrap();
        fs::create_dir_all(&nested_sub).unwrap();
        fs::write(populated_sub.join("a.txt"), b"hello").unwrap();
        fs::write(populated_sub.join("b.json"), b"{}").unwrap();
        let readme = root.join("readme.md");
        fs::write(&readme, b"# hi").unwrap();

        let probe = FileProbe::from_path(&root).unwrap();
        let view = open_folder(
            &probe,
            &FolderSession::default(),
            Locale::En,
            &CancelToken::new(),
        )
        .unwrap();
        match &view.body {
            UiNode::DataGrid {
                columns,
                rows,
                show_header,
                ..
            } => {
                assert!(*show_header);
                assert_eq!(columns.len(), 3);
                assert_eq!(rows.len(), 3);
                assert_eq!(rows[0].searchable_text, "empty-sub");
                assert!(matches!(&rows[0].cells[2], GridCell::Text { text } if text == "Empty"));
                assert_eq!(rows[1].searchable_text, "populated");
                assert!(matches!(&rows[1].cells[2], GridCell::Text { text } if text == "1d · 2f"));
                assert_eq!(rows[2].searchable_text, "readme.md");
            }
            other => panic!("expected DataGrid, got {other:?}"),
        }

        // Selecting a file produces a Split with Style A project-tree header + headerless compact grid!
        let sel = FolderSession {
            selected_file: Some(readme.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let split_view = open_folder(&probe, &sel, Locale::ZhCn, &CancelToken::new()).unwrap();
        assert_eq!(split_view.inspector_sections[0].title, "文件夹");
        assert!(
            !split_view
                .header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Button { id, .. } if id == "close-split")),
            "split plugins must rely on host Back button + EmbeddedPreview.on_close"
        );
        match split_view.body {
            UiNode::Split { left, right, .. } => {
                match *left {
                    UiNode::Stack { children, .. } => {
                        assert_eq!(children.len(), 2);
                        assert!(matches!(
                            &children[0],
                            UiNode::Stack {
                                surface: SurfaceStyle::PanelHeader,
                                ..
                            }
                        ));
                        assert!(matches!(
                            &children[1],
                            UiNode::DataGrid {
                                columns,
                                show_header: false,
                                ..
                            } if columns.len() == 2
                        ));
                    }
                    other => panic!("expected Style A panel-header + grid Stack, got {other:?}"),
                }
                assert!(matches!(
                    *right,
                    UiNode::EmbeddedPreview {
                        on_close: Some(EventTarget::Plugin { ref event_id, .. }),
                        ..
                    } if event_id == "close_preview"
                ));
            }
            other => panic!("expected Split with EmbeddedPreview, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }
}
