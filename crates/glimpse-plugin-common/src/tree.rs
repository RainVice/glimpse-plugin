//! Shared hierarchical directory tree builder and `DataGrid` row flattener for
//! archive (`ZIP`/`7z`/`TAR`/`ISO`/`ASAR`) and installer package (`APK`/`IPA`/`MSIX`/`DEB`/`RPM`/`DMG`) plugins.

use std::collections::{BTreeMap, HashSet};

use glimpse_plugin_sdk::{
    Align, Direction, EventTarget, GridCell, GridRow, IconToken, Justify, Locale, SurfaceStyle,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

/// Normalized input record for [`build_dir_tree`].
#[derive(Debug, Clone)]
pub struct DirTreeEntry {
    /// Original entry path (used as the event payload and `searchable_text`).
    pub path: String,
    /// Uncompressed file size in bytes (0 for directory-only entries).
    pub size: u64,
    /// Optional compressed size in bytes (shown when 3-column mode is active).
    pub compressed_size: Option<u64>,
    pub is_dir: bool,
    /// Whether clicking a file row should emit the plugin's `file_event_id`.
    pub clickable: bool,
}

/// Tree node representing a directory and its sorted subdirectories/files.
#[derive(Debug, Default)]
pub struct DirTreeNode {
    pub dirs: BTreeMap<String, DirTreeNode>,
    pub files: Vec<(String, DirTreeEntry)>,
    pub total_size: u64,
    pub total_files: usize,
}

/// Configuration for [`flatten_dir_tree`].
pub struct FlattenTreeOptions<'a> {
    pub expand_all: bool,
    pub expanded: &'a HashSet<&'a str>,
    pub selected_path: Option<&'a str>,
    /// `true` emits 2 columns (`[Entry, Size/Count]`); `false` emits 3 columns (`[Entry, Size, Compressed]`).
    pub compact_two_cols: bool,
    pub locale: Locale,
    pub dir_event_id: &'a str,
    pub file_event_id: &'a str,
}

/// Builds a normalized hierarchical directory tree with aggregated folder totals.
pub fn build_dir_tree(entries: &[DirTreeEntry]) -> DirTreeNode {
    let mut root = DirTreeNode::default();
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
    aggregate_totals(&mut root);
    root
}

fn aggregate_totals(node: &mut DirTreeNode) -> (u64, usize) {
    let mut size: u64 = node.files.iter().map(|(_, e)| e.size).sum();
    let mut count: usize = node.files.len();
    for child in node.dirs.values_mut() {
        let (cs, cc) = aggregate_totals(child);
        size = size.saturating_add(cs);
        count = count.saturating_add(cc);
    }
    node.total_size = size;
    node.total_files = count;
    (size, count)
}

/// Computes ergonomic default expanded directory keys: when the root contains a single
/// wrapper folder (such as `Payload/` in `.ipa` or a release root in `.zip`), automatically
/// expands up to 2 levels of single-folder chains.
pub fn default_expanded_dirs(root: &DirTreeNode) -> HashSet<String> {
    let mut expanded = HashSet::new();
    let mut cursor = root;
    let mut prefix = String::new();
    for _ in 0..2 {
        if cursor.dirs.len() == 1 && cursor.files.is_empty() {
            let (name, child) = cursor.dirs.iter().next().expect("checked len == 1");
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(name);
            expanded.insert(prefix.clone());
            cursor = child;
        } else {
            break;
        }
    }
    expanded
}

/// Flattens a [`DirTreeNode`] into indented [`GridRow`] items suitable for `UiNode::DataGrid`.
pub fn flatten_dir_tree(root: &DirTreeNode, opts: &FlattenTreeOptions<'_>) -> Vec<GridRow> {
    let mut rows = Vec::new();
    flatten_recursive(root, "", 0, opts, &mut rows);
    rows
}

fn flatten_recursive(
    node: &DirTreeNode,
    prefix: &str,
    depth: u8,
    opts: &FlattenTreeOptions<'_>,
    rows: &mut Vec<GridRow>,
) {
    for (dir_name, child) in &node.dirs {
        let key = if prefix.is_empty() {
            dir_name.clone()
        } else {
            format!("{prefix}/{dir_name}")
        };
        let is_open = opts.expand_all || opts.expanded.contains(key.as_str());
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

        let count_label = match opts.locale {
            Locale::ZhCn => format!("{child_count} 项"),
            Locale::ZhTw => format!("{child_count} 項"),
            Locale::Ja => format!("{child_count} 件"),
            Locale::En => format!(
                "{child_count} {}",
                if child_count == 1 { "item" } else { "items" }
            ),
        };
        let mut dir_cells = vec![
            GridCell::Node {
                node: Box::new(name_node),
            },
            GridCell::Text { text: count_label },
        ];
        if !opts.compact_two_cols {
            dir_cells.push(GridCell::Text {
                text: "—".to_string(),
            });
        }

        rows.push(GridRow {
            id: format!("dir:{key}"),
            depth,
            selected: false,
            searchable_text: key.clone(),
            cells: dir_cells,
            on_click: Some(EventTarget::plugin_with(opts.dir_event_id, key.clone())),
        });

        if is_open {
            flatten_recursive(child, &key, depth.saturating_add(1), opts, rows);
        }
    }

    let mut files = node.files.clone();
    files.sort_by(|a, b| crate::io::natural_cmp(&a.0, &b.0));
    for (leaf, entry) in files {
        let is_selected = opts.selected_path == Some(entry.path.as_str());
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
                    icon: icon_for_filename(&leaf),
                    size: 13.0,
                    tone: UiTone::Muted,
                },
                UiNode::Text {
                    text: leaf,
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

        let mut file_cells = vec![
            GridCell::Node {
                node: Box::new(name_node),
            },
            GridCell::Text {
                text: format_bytes(entry.size),
            },
        ];
        if !opts.compact_two_cols {
            file_cells.push(GridCell::Text {
                text: match entry.compressed_size {
                    Some(c) if c > 0 => format_bytes(c),
                    _ => "—".to_string(),
                },
            });
        }

        rows.push(GridRow {
            id: format!("file:{}", entry.path),
            depth,
            selected: is_selected,
            searchable_text: entry.path.clone(),
            cells: file_cells,
            on_click: entry
                .clickable
                .then(|| EventTarget::plugin_with(opts.file_event_id, entry.path)),
        });
    }
}

fn icon_for_filename(name: &str) -> IconToken {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico" | "avif" | "heic" => {
            IconToken::Image
        }
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => IconToken::Music,
        "mp4" | "mkv" | "mov" | "webm" | "avi" => IconToken::Film,
        "zip" | "tar" | "gz" | "7z" | "rar" | "jar" | "aar" | "whl" => IconToken::Archive,
        "apk" | "ipa" | "msix" | "deb" | "rpm" | "dmg" => IconToken::Package,
        "json" | "xml" | "plist" | "toml" | "yaml" | "yml" | "rs" | "js" | "ts" | "kt" | "java"
        | "swift" | "py" | "c" | "cpp" | "h" | "css" | "html" | "sh" | "gradle" | "dex" => {
            IconToken::Code
        }
        "db" | "sqlite" | "sqlite3" => IconToken::Table,
        "ttf" | "otf" | "woff" | "woff2" => IconToken::Type,
        _ => IconToken::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_normalized_tree_aggregates_sizes_and_flattens_with_expansion() {
        let entries = vec![
            DirTreeEntry {
                path: "./res\\drawable\\icon.png".into(),
                size: 1024,
                compressed_size: Some(512),
                is_dir: false,
                clickable: true,
            },
            DirTreeEntry {
                path: "res/layout/main.xml".into(),
                size: 2048,
                compressed_size: Some(700),
                is_dir: false,
                clickable: true,
            },
            DirTreeEntry {
                path: "AndroidManifest.xml".into(),
                size: 4096,
                compressed_size: Some(1200),
                is_dir: false,
                clickable: true,
            },
            DirTreeEntry {
                path: "META-INF/".into(),
                size: 0,
                compressed_size: None,
                is_dir: true,
                clickable: false,
            },
        ];

        let root = build_dir_tree(&entries);
        assert_eq!(root.total_files, 3);
        assert_eq!(root.total_size, 1024 + 2048 + 4096);
        assert_eq!(root.dirs["res"].total_files, 2);
        assert_eq!(root.dirs["res"].total_size, 3072);

        // Collapsed by default: only top-level dirs + root file visible.
        let empty = HashSet::new();
        let collapsed = flatten_dir_tree(
            &root,
            &FlattenTreeOptions {
                expand_all: false,
                expanded: &empty,
                selected_path: None,
                compact_two_cols: true,
                locale: Locale::En,
                dir_event_id: "toggle_dir",
                file_event_id: "open_file",
            },
        );
        assert_eq!(collapsed.len(), 3); // META-INF, res, AndroidManifest.xml
        assert_eq!(collapsed[0].cells.len(), 2);

        // Expand all with 3 columns.
        let expanded = flatten_dir_tree(
            &root,
            &FlattenTreeOptions {
                expand_all: true,
                expanded: &empty,
                selected_path: Some("res/layout/main.xml"),
                compact_two_cols: false,
                locale: Locale::ZhCn,
                dir_event_id: "toggle_dir",
                file_event_id: "preview_entry",
            },
        );
        assert_eq!(expanded.len(), 7);
        assert_eq!(expanded[0].cells.len(), 3);
        assert!(
            expanded
                .iter()
                .any(|r| r.id == "file:res/layout/main.xml" && r.selected && r.depth == 2)
        );
    }

    #[test]
    fn default_expanded_dirs_opens_single_wrapper_chain() {
        let entries = vec![DirTreeEntry {
            path: "Payload/Demo.app/Info.plist".into(),
            size: 512,
            compressed_size: None,
            is_dir: false,
            clickable: true,
        }];
        let root = build_dir_tree(&entries);
        let auto = default_expanded_dirs(&root);
        assert!(auto.contains("Payload"));
        assert!(auto.contains("Payload/Demo.app"));
    }
}
