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

fn format_subdir_summary(child_dirs: Option<u64>, child_files: Option<u64>) -> String {
    match (child_dirs, child_files) {
        (Some(0), Some(0)) => "Empty".to_string(),
        (Some(d), Some(0)) => format!("{d} {}", if d == 1 { "folder" } else { "folders" }),
        (Some(0), Some(f)) => format!("{f} {}", if f == 1 { "file" } else { "files" }),
        (Some(d), Some(f)) => format!("{d}d · {f}f"),
        _ => "—".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn append_tree_rows(
    entries: &[ScannedEntry],
    depth: u8,
    expanded: &HashSet<&str>,
    selected_file: Option<&str>,
    sort_col: usize,
    sort_asc: bool,
    rows: &mut Vec<GridRow>,
    truncated: &mut bool,
    cancel: &CancelToken,
) {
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

        let mod_text = entry
            .modified_epoch
            .map(format_epoch_utc)
            .unwrap_or_else(|| "—".to_string());
        let size_text = if entry.is_dir {
            format_subdir_summary(entry.child_dirs, entry.child_files)
        } else {
            format_bytes(entry.size)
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
            cells: vec![
                GridCell::Node {
                    node: Box::new(name_node),
                },
                GridCell::Text { text: mod_text },
                GridCell::Text { text: size_text },
            ],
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
                rows.push(GridRow {
                    id: format!("{full_str}::__empty__"),
                    depth: depth + 1,
                    selected: false,
                    searchable_text: String::new(),
                    cells: vec![
                        GridCell::Node {
                            node: Box::new(UiNode::muted_text("Empty folder")),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                    ],
                    on_click: None,
                });
            } else {
                append_tree_rows(
                    &sub.entries,
                    depth + 1,
                    expanded,
                    selected_file,
                    sort_col,
                    sort_asc,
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
    cancel: &CancelToken,
) -> Result<PluginView> {
    let root_scan = scan_directory(&probe.path, session.sort_col, session.sort_asc, cancel)?;
    let expanded_set: HashSet<&str> = session.expanded_dirs.iter().map(String::as_str).collect();
    let mut rows = Vec::with_capacity(root_scan.entries.len());
    let mut truncated = root_scan.truncated;

    append_tree_rows(
        &root_scan.entries,
        0,
        &expanded_set,
        session.selected_file.as_deref(),
        session.sort_col,
        session.sort_asc,
        &mut rows,
        &mut truncated,
        cancel,
    );

    let grid = UiNode::DataGrid {
        id: "folder-grid".to_string(),
        columns: vec![
            GridColumn {
                id: "name".to_string(),
                label: "Name".to_string(),
                width_weight: 1.0,
                min_width: 180.0,
                max_width: None,
                align: TableAlignment::Left,
                sortable: true,
            },
            GridColumn {
                id: "modified".to_string(),
                label: "Modified".to_string(),
                width_weight: 0.0,
                min_width: 126.0,
                max_width: Some(150.0),
                align: TableAlignment::Right,
                sortable: true,
            },
            GridColumn {
                id: "size".to_string(),
                label: "Size / Items".to_string(),
                width_weight: 0.0,
                min_width: 112.0,
                max_width: Some(140.0),
                align: TableAlignment::Right,
                sortable: true,
            },
        ],
        rows,
        sort_col: Some(session.sort_col),
        sort_asc: session.sort_asc,
        striped: false,
        compact: false,
        empty_message: Some("This folder is empty".to_string()),
        on_sort: Some(EventTarget::plugin("sort")),
    };

    let body = if let Some(sel) = &session.selected_file {
        let sel_path = PathBuf::from(sel);
        let title_override = sel_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        UiNode::Split {
            id: "folder-split".to_string(),
            left_width: 340.0,
            min_left_width: 220.0,
            max_left_width: 640.0,
            left: Box::new(grid),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "folder-child".to_string(),
                target: EmbeddedTarget::Path { path: sel_path },
                title_override,
            }),
        }
    } else {
        grid
    };

    let mut view = PluginView::new("dev.glimpse.folder", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Folder);
    view.subtitle = Some(format!(
        "{} folders · {} files · {}",
        root_scan.dir_count,
        root_scan.file_count,
        format_bytes(root_scan.total_bytes)
    ));
    view.session_state = serde_json::to_string(session).ok();

    if !session.expanded_dirs.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "collapse-all".to_string(),
            icon: Some(IconToken::Folder),
            label: Some("Collapse".to_string()),
            tooltip: Some("Collapse all expanded folders".to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::plugin("collapse_all"),
        });
    }
    if session.selected_file.is_some() {
        view.header_items.push(HeaderItem::Button {
            id: "close-split".to_string(),
            icon: Some(IconToken::Close),
            label: Some("Close Split".to_string()),
            tooltip: Some("Close embedded file preview".to_string()),
            active: false,
            primary: false,
            disabled: false,
            action: EventTarget::plugin("close_preview"),
        });
    }
    view.header_items.push(HeaderItem::Button {
        id: "refresh".to_string(),
        icon: Some(IconToken::Refresh),
        label: None,
        tooltip: Some("Refresh folder listing".to_string()),
        active: false,
        primary: false,
        disabled: false,
        action: EventTarget::plugin("refresh"),
    });

    let mut counts = StatusItem::left(
        "folder-counts",
        format!(
            "{} folders · {} files",
            root_scan.dir_count, root_scan.file_count
        ),
    );
    counts.priority = 10;
    let mut bytes_item = StatusItem::left("folder-bytes", format_bytes(root_scan.total_bytes));
    bytes_item.priority = 20;
    view.status_items.push(counts);
    view.status_items.push(bytes_item);

    if truncated {
        let mut trunc = StatusItem::left("folder-trunc", "List truncated");
        trunc.tone = UiTone::Warning;
        trunc.priority = 30;
        view.status_items.push(trunc);
    }

    view.inspector_sections.push(InspectorSection {
        id: "folder-details".to_string(),
        title: "Folder".to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv("Folders", root_scan.dir_count.to_string()),
            InspectorField::kv("Files", root_scan.file_count.to_string()),
            InspectorField::kv("Direct Size", format_bytes(root_scan.total_bytes)),
        ],
    });

    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let view = open_folder(&probe, &FolderSession::default(), &CancelToken::new()).unwrap();
        match &view.body {
            UiNode::DataGrid { rows, .. } => {
                assert_eq!(rows.len(), 3);
                assert_eq!(rows[0].searchable_text, "empty-sub");
                assert!(matches!(&rows[0].cells[2], GridCell::Text { text } if text == "Empty"));
                assert_eq!(rows[1].searchable_text, "populated");
                assert!(matches!(&rows[1].cells[2], GridCell::Text { text } if text == "1d · 2f"));
                assert_eq!(rows[2].searchable_text, "readme.md");
            }
            other => panic!("expected DataGrid, got {other:?}"),
        }

        // Selecting a file produces a Split with EmbeddedPreview!
        let sel = FolderSession {
            selected_file: Some(readme.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let split_view = open_folder(&probe, &sel, &CancelToken::new()).unwrap();
        match split_view.body {
            UiNode::Split { right, .. } => {
                assert!(matches!(*right, UiNode::EmbeddedPreview { .. }));
            }
            other => panic!("expected Split with EmbeddedPreview, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }
}
