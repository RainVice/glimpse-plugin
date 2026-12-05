use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, locale_of, tr,
    ui::{filter_bar, kv_section},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EmbeddedTarget, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, HostBridge, IconToken, InspectorField, InspectorSection, Justify, Locale,
    PluginView, RenderContext, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight,
    UiNode, UiTone, format_bytes, format_epoch_utc,
};
use serde::{Deserialize, Serialize};

const MAX_LISTED_ENTRIES_PER_DIR: usize = 1_000;
const MAX_TOTAL_VISIBLE_ROWS: usize = 2_500;
const MAX_TREE_DEPTH: u8 = 8;
const MAX_SUBDIR_COUNT_SCAN: usize = 10_000;
const RECURSIVE_BUDGET_MS: u64 = 150;
const RECURSIVE_BUDGET_NODES: usize = 20_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderSession {
    #[serde(default)]
    pub sort_col: usize,
    #[serde(default = "default_true")]
    pub sort_asc: bool,
    #[serde(default)]
    pub expanded_dirs: Vec<String>,
    #[serde(default)]
    pub selected_file: Option<String>,
    #[serde(default)]
    pub filter: String,
}

const fn default_true() -> bool {
    true
}

impl Default for FolderSession {
    fn default() -> Self {
        Self {
            sort_col: 0,
            sort_asc: true,
            expanded_dirs: Vec::new(),
            selected_file: None,
            filter: String::new(),
        }
    }
}

pub fn dispatch_folder(
    _probe: &FileProbe,
    session: &mut FolderSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "sort" => {
            if let Some(raw_col) = payload.and_then(|s| s.parse::<usize>().ok()) {
                let col = if session.selected_file.is_some() && raw_col == 1 {
                    2
                } else {
                    raw_col
                };
                if session.sort_col == col {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col = col;
                    session.sort_asc = true;
                }
            }
        }
        "cycle_sort" => {
            let (next_col, next_asc) = match (session.sort_col, session.sort_asc) {
                (0, true) => (0, false),
                (0, false) => (2, false),
                (2, false) => (2, true),
                _ => (0, true),
            };
            session.sort_col = next_col;
            session.sort_asc = next_asc;
        }
        "toggle_dir" => {
            if let Some(dir_path) = payload {
                if let Some(pos) = session.expanded_dirs.iter().position(|d| d == dir_path) {
                    session.expanded_dirs.remove(pos);
                } else {
                    session.expanded_dirs.push(dir_path.to_string());
                }
            }
        }
        "select_file" => {
            session.selected_file = payload.map(ToString::to_string);
        }
        "close_preview" => {
            session.selected_file = None;
        }
        "collapse_all" => {
            session.expanded_dirs.clear();
        }
        "filter" => {
            session.filter = payload.unwrap_or_default().to_string();
        }
        "refresh" => {}
        other => bail!("unknown folder event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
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

struct RecursiveStats {
    total_bytes: u64,
    total_files: u64,
    total_dirs: u64,
    capped: bool,
}

fn compute_recursive_stats_budgeted(root: &Path, cancel: &CancelToken) -> RecursiveStats {
    let deadline = Instant::now() + Duration::from_millis(RECURSIVE_BUDGET_MS);
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    let mut stats = RecursiveStats {
        total_bytes: 0,
        total_files: 0,
        total_dirs: 0,
        capped: false,
    };

    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() || visited >= RECURSIVE_BUDGET_NODES || Instant::now() >= deadline
        {
            stats.capped = true;
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for item in rd {
            visited += 1;
            if visited >= RECURSIVE_BUDGET_NODES || Instant::now() >= deadline {
                stats.capped = true;
                break;
            }
            let Ok(entry) = item else { continue };
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stats.total_dirs += 1;
                stack.push(entry.path());
            } else {
                stats.total_files += 1;
                if let Ok(m) = entry.metadata() {
                    stats.total_bytes = stats.total_bytes.saturating_add(m.len());
                }
            }
        }
    }
    stats
}

struct GitRepoInfo {
    branch: String,
    remote: Option<String>,
    recent_commits: Vec<String>,
}

fn inspect_git_repo(dir: &Path) -> Option<GitRepoInfo> {
    let dot_git = if dir.file_name().and_then(|n| n.to_str()) == Some(".git") {
        dir.to_path_buf()
    } else {
        let candidate = dir.join(".git");
        if candidate.is_dir() {
            candidate
        } else if candidate.is_file() {
            // Worktree / submodule pointer `gitdir: ...`
            let raw = fs::read_to_string(&candidate).ok()?;
            let rel = raw.trim().strip_prefix("gitdir:")?.trim();
            let p = PathBuf::from(rel);
            if p.is_absolute() { p } else { dir.join(p) }
        } else {
            return None;
        }
    };

    let head_raw = fs::read_to_string(dot_git.join("HEAD")).ok()?;
    let head = head_raw.trim();
    let branch = if let Some(r) = head.strip_prefix("ref: refs/heads/") {
        r.to_string()
    } else if let Some(r) = head.strip_prefix("ref: ") {
        r.to_string()
    } else {
        format!("detached @ {}", &head[..head.len().min(8)])
    };

    let remote = fs::read_to_string(dot_git.join("config"))
        .ok()
        .and_then(|cfg| parse_git_origin_url(&cfg));

    let recent_commits = fs::read_to_string(dot_git.join("logs").join("HEAD"))
        .ok()
        .map(|log| {
            log.lines()
                .rev()
                .take(8)
                .filter_map(|line| {
                    let (meta, msg) = line.split_once('\t')?;
                    let mut parts = meta.split_whitespace();
                    let _old = parts.next()?;
                    let new_sha = parts.next()?;
                    let short = &new_sha[..new_sha.len().min(7)];
                    Some(format!("{short} · {}", msg.trim()))
                })
                .collect()
        })
        .unwrap_or_default();

    Some(GitRepoInfo {
        branch,
        remote,
        recent_commits,
    })
}

fn parse_git_origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for line in config.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_origin = trimmed.eq_ignore_ascii_case("[remote \"origin\"]");
            continue;
        }
        if in_origin
            && let Some((k, v)) = trimmed.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            return Some(v.trim().to_string());
        }
    }
    None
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
        let Ok(child) = item else { continue };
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
    filter: &str,
    cancel: &CancelToken,
) -> Result<DirScan> {
    let mut entries = Vec::new();
    let mut dir_count = 0u64;
    let mut file_count = 0u64;
    let mut total_bytes = 0u64;
    let mut truncated = false;
    let q = filter.trim().to_ascii_lowercase();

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

        let name = entry.file_name().to_string_lossy().into_owned();
        if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
            continue;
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
                name,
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

fn format_folder_counts(locale: Locale, dirs: u64, files: u64) -> String {
    match locale {
        Locale::ZhCn => format!("{dirs} 个文件夹 · {files} 个文件"),
        Locale::ZhTw => format!("{dirs} 個資料夾 · {files} 個檔案"),
        Locale::Ja => format!("{dirs} フォルダ · {files} ファイル"),
        Locale::En => format!("{dirs} folders · {files} files"),
    }
}

fn format_subdir_summary(
    locale: Locale,
    child_dirs: Option<u64>,
    child_files: Option<u64>,
) -> String {
    match (child_dirs, child_files) {
        (Some(0), Some(0)) => tr(locale, "空", "空", "空", "Empty").to_string(),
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
    locale: Locale,
    rows: &mut Vec<GridRow>,
    truncated: &mut bool,
    cancel: &CancelToken,
) {
    let empty_folder_lbl = tr(
        locale,
        "空文件夹",
        "空資料夾",
        "空のフォルダ",
        "Empty folder",
    );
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
            && let Ok(sub) = scan_directory(&entry.full_path, sort_col, sort_asc, "", cancel)
        {
            if sub.truncated {
                *truncated = true;
            }
            if sub.entries.is_empty() && rows.len() < MAX_TOTAL_VISIBLE_ROWS {
                let empty_cells = if compact_split {
                    vec![
                        GridCell::Node {
                            node: Box::new(UiNode::muted_text(empty_folder_lbl)),
                        },
                        GridCell::Text {
                            text: String::new(),
                        },
                    ]
                } else {
                    vec![
                        GridCell::Node {
                            node: Box::new(UiNode::muted_text(empty_folder_lbl)),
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
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if !probe.is_dir {
        bail!("not a directory: {}", probe.file_name);
    }
    let locale = locale_of(ctx);
    let root_scan = scan_directory(
        &probe.path,
        session.sort_col,
        session.sort_asc,
        &session.filter,
        cancel,
    )?;
    let rec_stats = compute_recursive_stats_budgeted(&probe.path, cancel);
    let git_info = inspect_git_repo(&probe.path);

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

    let col_name = tr(locale, "名称", "名稱", "名前", "Name");
    let col_mod = tr(locale, "修改时间", "修改時間", "更新日時", "Modified");
    let col_size = tr(
        locale,
        "大小 / 项目",
        "大小 / 項目",
        "サイズ / 項目",
        "Size / Items",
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
                    label: col_name.to_string(),
                    width_weight: 1.0,
                    min_width: 110.0,
                    max_width: None,
                    align: TableAlignment::Left,
                    sortable: true,
                },
                GridColumn {
                    id: "size".to_string(),
                    label: col_size.to_string(),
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
                    label: col_name.to_string(),
                    width_weight: 1.0,
                    min_width: 160.0,
                    max_width: None,
                    align: TableAlignment::Left,
                    sortable: true,
                },
                GridColumn {
                    id: "modified".to_string(),
                    label: col_mod.to_string(),
                    width_weight: 0.0,
                    min_width: 126.0,
                    max_width: Some(150.0),
                    align: TableAlignment::Right,
                    sortable: true,
                },
                GridColumn {
                    id: "size".to_string(),
                    label: col_size.to_string(),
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

    let visible_count = rows.len();
    let grid = UiNode::DataGrid {
        id: "folder-grid".to_string(),
        columns,
        rows,
        sort_col: display_sort_col,
        sort_asc: session.sort_asc,
        striped: false,
        compact: false,
        show_header: !compact_split,
        empty_message: Some(
            tr(
                locale,
                "此文件夹为空",
                "此資料夾為空",
                "このフォルダは空です",
                "This folder is empty",
            )
            .to_string(),
        ),
        on_sort: Some(EventTarget::plugin("sort")),
    };

    let collapse_tip = tr(
        locale,
        "折叠所有已展开的文件夹",
        "摺疊所有已展開的資料夾",
        "展開されたフォルダをすべて折りたたむ",
        "Collapse all expanded folders",
    );

    let body = if let Some(sel) = &session.selected_file {
        let sel_path = PathBuf::from(sel);
        let title_override = sel_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());

        let mut hdr_actions = vec![UiNode::Button {
            id: "folder-tree-sort".to_string(),
            label: None,
            icon: Some(IconToken::ArrowUpDown),
            custom_svg: None,
            tooltip: Some(format_sort_cycle_tip(
                locale,
                session.sort_col,
                session.sort_asc,
            )),
            primary: false,
            active: false,
            ghost: true,
            disabled: false,
            binding: None,
            action: EventTarget::plugin("cycle_sort"),
        }];
        if !session.expanded_dirs.is_empty() {
            hdr_actions.push(UiNode::Button {
                id: "folder-tree-collapse".to_string(),
                label: None,
                icon: Some(IconToken::ChevronsDownUp),
                custom_svg: None,
                tooltip: Some(collapse_tip.to_string()),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: None,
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
        let bar = filter_bar(
            "folder-filter",
            &session.filter,
            common_str(locale, CommonKey::FilterPlaceholder),
            "filter",
            Some(format!("{visible_count}")),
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

    let counts_label = format_folder_counts(locale, root_scan.dir_count, root_scan.file_count);
    let rec_size_str = if rec_stats.capped {
        format!("~{}", format_bytes(rec_stats.total_bytes))
    } else {
        format_bytes(rec_stats.total_bytes)
    };

    let mut view = PluginView::new("dev.glimpse.folder", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Folder);
    view.subtitle = Some(format!("{counts_label} · {rec_size_str}"));
    view.session_state = serde_json::to_string(session).ok();

    if let Some(git) = &git_info {
        view.header_items.push(HeaderItem::Badge {
            text: format!("git: {}", git.branch),
            tone: UiTone::Accent,
        });
    }
    if !session.expanded_dirs.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "collapse-all".to_string(),
            icon: Some(IconToken::ChevronsDownUp),
            custom_svg: None,
            label: Some(
                tr(
                    locale,
                    "全部折叠",
                    "全部摺疊",
                    "すべて折りたたむ",
                    "Collapse",
                )
                .to_string(),
            ),
            tooltip: Some(collapse_tip.to_string()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::plugin("collapse_all"),
        });
    }
    view.header_items.push(HeaderItem::Button {
        id: "refresh".to_string(),
        icon: Some(IconToken::Refresh),
        custom_svg: None,
        label: None,
        tooltip: Some(
            tr(
                locale,
                "刷新文件夹列表",
                "重新整理資料夾清單",
                "フォルダ一覧を更新",
                "Refresh folder listing",
            )
            .to_string(),
        ),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: EventTarget::plugin("refresh"),
    });

    let mut counts = StatusItem::left("folder-counts", counts_label);
    counts.priority = 10;
    let mut bytes_item = StatusItem::left("folder-bytes", rec_size_str.clone());
    bytes_item.priority = 20;
    view.status_items.push(counts);
    view.status_items.push(bytes_item);

    if truncated {
        let mut trunc = StatusItem::left("folder-trunc", common_str(locale, CommonKey::Truncated));
        trunc.tone = UiTone::Warning;
        trunc.priority = 30;
        view.status_items.push(trunc);
    }

    view.inspector_sections.push(kv_section(
        "folder-details",
        tr(locale, "文件夹", "資料夾", "フォルダ", "Folder"),
        20,
        vec![
            (
                tr(locale, "子文件夹", "子資料夾", "フォルダ数", "Folders"),
                root_scan.dir_count.to_string(),
            ),
            (
                tr(locale, "文件数", "檔案數", "ファイル数", "Files"),
                root_scan.file_count.to_string(),
            ),
            (
                tr(
                    locale,
                    "直属大小",
                    "直屬大小",
                    "直下のサイズ",
                    "Direct Size",
                ),
                format_bytes(root_scan.total_bytes),
            ),
            (
                tr(
                    locale,
                    "递归总大小",
                    "遞迴總大小",
                    "合計サイズ",
                    "Total Size",
                ),
                rec_size_str,
            ),
            (
                tr(
                    locale,
                    "递归文件总数",
                    "遞迴檔案總數",
                    "総ファイル数",
                    "Total Files",
                ),
                if rec_stats.capped {
                    format!("{}+", rec_stats.total_files)
                } else {
                    rec_stats.total_files.to_string()
                },
            ),
        ],
    ));

    if let Some(git) = git_info {
        let mut gfields = vec![InspectorField::copyable(
            tr(locale, "当前分支", "目前分支", "ブランチ", "Branch"),
            git.branch,
        )];
        if let Some(url) = git.remote {
            gfields.push(InspectorField::copyable("Remote (origin)", url));
        }
        for (i, commit) in git.recent_commits.into_iter().enumerate() {
            gfields.push(InspectorField::kv(
                if i == 0 {
                    tr(
                        locale,
                        "最近提交",
                        "最近提交",
                        "最新コミット",
                        "Recent Commits",
                    )
                } else {
                    ""
                },
                commit,
            ));
        }
        view.inspector_sections.push(InspectorSection {
            id: "folder-git".to_string(),
            title: tr(
                locale,
                "Git 仓库",
                "Git 儲存庫",
                "Git リポジトリ",
                "Git Repository",
            )
            .to_string(),
            priority: 25,
            fields: gfields,
        });
    }

    Ok(view)
}

fn format_sort_cycle_tip(locale: Locale, sort_col: usize, sort_asc: bool) -> String {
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

    #[test]
    fn computes_recursive_size_filters_and_inspects_git_repo() {
        let root = std::env::temp_dir().join(format!("glimpse-folder-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("sub");
        let git_logs = root.join(".git").join("logs");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&git_logs).unwrap();
        fs::write(sub.join("deep.bin"), vec![1u8; 2048]).unwrap();
        fs::write(root.join("readme.md"), b"# hi").unwrap();
        fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            root.join(".git").join("config"),
            "[remote \"origin\"]\n\turl = https://github.com/RainVice/glimpse.git\n",
        )
        .unwrap();
        fs::write(
            git_logs.join("HEAD"),
            "0000000 1234567890abcdef Dev <d@x.com> 1700000000 +0000\tcommit (initial): init\n",
        )
        .unwrap();

        let probe = FileProbe::from_path(&root).unwrap();
        let view = open_folder(
            &probe,
            &FolderSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            view.header_items
                .iter()
                .any(|h| matches!(h, HeaderItem::Badge { text, .. } if text == "git: main"))
        );
        assert!(view.inspector_sections.iter().any(|s| s.id == "folder-git"));

        // Filter narrows to readme.md
        let fview = open_folder(
            &probe,
            &FolderSession {
                filter: "readme".into(),
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let row_count = fview
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(row_count, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
