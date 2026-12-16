use std::path::Path;

use anyhow::{Context, Result};
use glimpse_plugin_common::{
    CommonKey, common_str, tr,
    ui::{filter_bar, kv_section, notice_card, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, DefaultCopy, Direction, EventTarget, FileProbe, GridCell, GridColumn, GridRow,
    HeaderItem, IconToken, Justify, ListItem, Locale, PluginView, SegmentOption, SidebarSlot,
    StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use rusqlite::{Connection, OpenFlags, types::ValueRef};

use crate::DbSession;

const PAGE_SIZE: usize = 200;
const MAX_TABLES: usize = 200;
const MAX_FILTER_SCAN: usize = 5_000;

struct TableMeta {
    name: String,
    kind: String,
    ddl: String,
    row_count: Option<i64>,
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn open_readonly_sqlite(path: &Path) -> Result<Connection> {
    let path_str = path.to_string_lossy().replace('\\', "/");
    let encoded = path_str
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    let uri = if encoded.starts_with('/') {
        format!("file:{encoded}?mode=ro&immutable=1")
    } else {
        format!("file:/{encoded}?mode=ro&immutable=1")
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(&uri, flags)
        .or_else(|_| {
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        })
        .context("failed to open SQLite database in read-only mode")
}

pub fn open_sqlite(probe: &FileProbe, session: &DbSession, locale: Locale) -> Result<PluginView> {
    let conn = match open_readonly_sqlite(&probe.path) {
        Ok(c) => c,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无法打开此数据库文件",
                    "無法開啟此資料庫檔案",
                    "このデータベースを開けません",
                    "Unable to open database",
                ),
                format!(
                    "{}\n({err})",
                    tr(
                        locale,
                        "文件可能已加密（如 SQLCipher）、非 SQLite 格式或已损坏。",
                        "檔案可能已加密（如 SQLCipher）、非 SQLite 格式或已損毀。",
                        "暗号化されているか、SQLite 以外の形式の可能性があります。",
                        "The file may be encrypted (e.g. SQLCipher), corrupted, or not a SQLite database.",
                    )
                ),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.database", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Table);
            view.subtitle = Some(format!(
                "{} · {}",
                tr(locale, "数据库", "資料庫", "データベース", "Database"),
                format_bytes(probe.file_size)
            ));
            return Ok(view);
        }
    };

    const EAGER_COUNT_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
    const BOUNDED_COUNT_CAP: i64 = 100_000;
    let eager_count_all = probe.file_size <= EAGER_COUNT_MAX_FILE_BYTES;

    let mut tables = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT name, type, COALESCE(sql, '') FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
             ORDER BY CASE type WHEN 'table' THEN 0 ELSE 1 END, name \
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([MAX_TABLES as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows.flatten() {
            let (name, kind, ddl) = row;
            let count = if eager_count_all && kind == "table" {
                conn.query_row(
                    &format!("SELECT COUNT(*) FROM {}", quote_ident(&name)),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
            } else {
                None
            };
            tables.push(TableMeta {
                name,
                kind,
                ddl,
                row_count: count,
            });
        }
    }

    let tables_unit = tr(locale, "张表", "張表", "テーブル", "tables");
    if tables.is_empty() {
        let body = notice_card(
            IconToken::Table,
            tr(
                locale,
                "空白 SQLite 数据库",
                "空白 SQLite 資料庫",
                "空の SQLite データベース",
                "Empty SQLite database",
            ),
            tr(
                locale,
                "此数据库中没有用户表或视图。",
                "此資料庫中沒有使用者資料表或檢視表。",
                "このデータベースにユーザーテーブルやビューはありません。",
                "No user tables or views were found in this database.",
            ),
            UiTone::Muted,
        );
        let mut view = PluginView::new("dev.glimpse.database", probe.file_name.clone(), body);
        view.title_icon = Some(IconToken::Table);
        view.subtitle = Some(format!(
            "SQLite · 0 {tables_unit} · {}",
            format_bytes(probe.file_size)
        ));
        return Ok(view);
    }

    let active_idx = session
        .table
        .as_deref()
        .and_then(|t| tables.iter().position(|m| m.name == t))
        .unwrap_or(0);

    // For large DBs (> 32 MiB), compute a bounded row count strictly for the active table so
    // opening a multi-GB database never triggers full B-tree scans on 200 inactive tables.
    if tables[active_idx].row_count.is_none() && tables[active_idx].kind == "table" {
        let q = quote_ident(&tables[active_idx].name);
        tables[active_idx].row_count = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM (SELECT 1 FROM {q} LIMIT {})",
                    BOUNDED_COUNT_CAP + 1
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .ok();
    }

    let active_table = &tables[active_idx];
    let is_schema = session.tab == "schema";
    let total_rows_est = active_table.row_count.unwrap_or(0).max(0) as usize;

    let (body, page_info, copy_text) = if is_schema {
        build_schema_tab(&conn, active_table, locale)?
    } else {
        build_data_tab(&conn, active_table, session, total_rows_est, locale)?
    };

    let view_tag = tr(locale, "视图", "檢視", "ビュー", "view");
    let sidebar_items: Vec<ListItem> = tables
        .iter()
        .map(|t| {
            let selected = t.name == active_table.name;
            let label = if t.kind != "table" {
                format!("{} [{view_tag}]", t.name)
            } else if let Some(n) = t.row_count {
                if !eager_count_all && n > BOUNDED_COUNT_CAP {
                    format!("{} ({BOUNDED_COUNT_CAP}+)", t.name)
                } else {
                    format!("{} ({n})", t.name)
                }
            } else {
                t.name.clone()
            };
            ListItem {
                id: format!("db-tbl-{}", t.name),
                depth: 0,
                selected,
                searchable_text: t.name.clone(),
                on_click: Some(EventTarget::plugin_with("table", t.name.clone())),
                content: UiNode::Text {
                    text: label,
                    size: TextSize::Xs,
                    weight: if selected {
                        TextWeight::Semibold
                    } else {
                        TextWeight::Normal
                    },
                    tone: if selected {
                        UiTone::Accent
                    } else {
                        UiTone::Default
                    },
                    monospace: true,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            }
        })
        .collect();

    let format_label = match probe.extension.as_deref() {
        Some("gpkg") => "GeoPackage (SQLite)",
        Some("mbtiles") => "MBTiles (SQLite)",
        _ => tr(
            locale,
            "SQLite 数据库",
            "SQLite 資料庫",
            "SQLite データベース",
            "SQLite Database",
        ),
    };

    let mut view = PluginView::new("dev.glimpse.database", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Table);
    view.subtitle = Some(format!(
        "{format_label} · {} · {} {tables_unit} · {}",
        active_table.name,
        tables.len(),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = (!copy_text.is_empty()).then_some(DefaultCopy::Text {
        text: copy_text,
        toast: None,
    });
    view.left_sidebar = Some(SidebarSlot {
        id: "db-tables".to_string(),
        title: Some(tr(locale, "数据表", "資料表", "テーブル", "Tables").to_string()),
        default_width: 224.0,
        min_width: 150.0,
        max_width: 360.0,
        default_open: true,
        body: Box::new(UiNode::VirtualList {
            id: "db-tables-list".to_string(),
            items: sidebar_items,
            fixed_item_height: Some(28.0),
            empty_message: None,
            max_content_width: None,
            padding_x: Some(8.0),
            padding_y: Some(6.0),
            item_gap: Some(1.0),
        }),
    });

    view.header_items.push(HeaderItem::Segmented {
        id: "db-tab".to_string(),
        selected: if is_schema { "schema" } else { "data" }.to_string(),
        options: vec![
            SegmentOption {
                value: "data".to_string(),
                icon: Some(IconToken::Table),
                label: tr(locale, "数据", "資料", "データ", "Data").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("tab", "data"),
            },
            SegmentOption {
                value: "schema".to_string(),
                icon: Some(IconToken::Code),
                label: tr(locale, "结构", "結構", "スキーマ", "Schema").to_string(),
                tooltip: None,
                action: EventTarget::plugin_with("tab", "schema"),
            },
        ],
    });

    if let Some((cur_page, total_pages)) = page_info
        && total_pages > 1
    {
        view.header_items.push(pagination_header_stepper(
            "db-page",
            cur_page,
            total_pages,
            format!("{}/{total_pages}", cur_page + 1),
            "page",
            None,
        ));
    }

    let mut st_fmt = StatusItem::left("db-fmt", format_label);
    st_fmt.priority = 10;
    let mut st_tbl = StatusItem::left("db-tbl", active_table.name.clone());
    st_tbl.priority = 20;
    view.status_items.extend([st_fmt, st_tbl]);
    if let Some(cnt) = active_table.row_count {
        let rows_unit = tr(locale, "行", "列", "行", "rows");
        let mut st_rows = StatusItem::left("db-rows", format!("{cnt} {rows_unit}"));
        st_rows.priority = 30;
        view.status_items.push(st_rows);
    }

    let sqlite_ver: String = conn
        .query_row("SELECT sqlite_version()", [], |r| r.get(0))
        .unwrap_or_default();
    let page_size_db: i64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap_or(0);
    let total_rows_all: i64 = tables.iter().filter_map(|t| t.row_count).sum();

    view.inspector_sections.push(kv_section(
        "db-meta",
        tr(
            locale,
            "数据库信息",
            "資料庫資訊",
            "データベース情報",
            "Database Info",
        ),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                format_label.to_string(),
            ),
            (
                "SQLite".to_string(),
                format!(
                    "v{sqlite_ver} ({} {page_size_db} B)",
                    tr(locale, "页大小", "頁大小", "ページ", "page")
                ),
            ),
            (
                tr(
                    locale,
                    "表/视图数",
                    "表/檢視數",
                    "テーブル数",
                    "Tables / Views",
                )
                .to_string(),
                tables.len().to_string(),
            ),
            (
                tr(locale, "总记录数", "總筆數", "総レコード数", "Total Rows").to_string(),
                total_rows_all.to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

type TabOutput = (UiNode, Option<(usize, usize)>, String);

fn build_data_tab(
    conn: &Connection,
    table: &TableMeta,
    session: &DbSession,
    total_rows_est: usize,
    locale: Locale,
) -> Result<TabOutput> {
    let q_tbl = quote_ident(&table.name);
    let filter = session.filter.trim().to_ascii_lowercase();

    let mut col_names: Vec<String> = Vec::new();
    {
        let stmt = conn.prepare(&format!("SELECT * FROM {q_tbl} LIMIT 0"))?;
        for name in stmt.column_names() {
            col_names.push(name.to_string());
        }
    }

    let sort_col_idx = session.sort_col_idx.filter(|&idx| idx < col_names.len());

    let order_clause = sort_col_idx
        .map(|idx| {
            let dir = if session.sort_asc { "ASC" } else { "DESC" };
            format!(" ORDER BY {} {dir}", quote_ident(&col_names[idx]))
        })
        .unwrap_or_default();

    let mut all_rows: Vec<Vec<String>> = Vec::new();
    let (cur_page, total_pages, summary_text) = if filter.is_empty() {
        let total_pages = total_rows_est.max(1).div_ceil(PAGE_SIZE);
        let cur_page = session.page.min(total_pages.saturating_sub(1));
        let offset = cur_page * PAGE_SIZE;
        let sql = format!("SELECT * FROM {q_tbl}{order_clause} LIMIT {PAGE_SIZE} OFFSET {offset}");
        let mut stmt = conn.prepare(&sql)?;
        let col_cnt = stmt.column_count();
        let mut rows_iter = stmt.query([])?;
        while let Some(row) = rows_iter.next()? {
            all_rows.push(extract_row_cells(row, col_cnt));
        }
        let start = if all_rows.is_empty() { 0 } else { offset + 1 };
        let end = offset + all_rows.len();
        (
            cur_page,
            total_pages,
            format!("{start}–{end} / {total_rows_est}"),
        )
    } else {
        let sql = format!("SELECT * FROM {q_tbl}{order_clause} LIMIT {MAX_FILTER_SCAN}");
        let mut stmt = conn.prepare(&sql)?;
        let col_cnt = stmt.column_count();
        let mut rows_iter = stmt.query([])?;
        let mut matched = Vec::new();
        while let Some(row) = rows_iter.next()? {
            let cells = extract_row_cells(row, col_cnt);
            if cells
                .iter()
                .any(|txt| txt.to_ascii_lowercase().contains(&filter))
            {
                matched.push(cells);
            }
        }
        let total_matched = matched.len();
        let total_pages = total_matched.max(1).div_ceil(PAGE_SIZE);
        let cur_page = session.page.min(total_pages.saturating_sub(1));
        let start = cur_page * PAGE_SIZE;
        all_rows = matched.into_iter().skip(start).take(PAGE_SIZE).collect();
        (
            cur_page,
            total_pages,
            format!(
                "{total_matched} {}",
                tr(locale, "条匹配", "筆相符", "件一致", "matches")
            ),
        )
    };

    let columns: Vec<GridColumn> = col_names
        .iter()
        .take(40)
        .map(|name| GridColumn {
            id: name.clone(),
            label: name.clone(),
            width_weight: 1.0,
            min_width: 110.0,
            max_width: Some(360.0),
            align: TableAlignment::Left,
            sortable: true,
        })
        .collect();

    let mut copy_lines = vec![col_names.join("\t")];
    let grid_rows: Vec<GridRow> = all_rows
        .into_iter()
        .enumerate()
        .map(|(r_idx, cells)| {
            let line = cells.join("\t");
            copy_lines.push(line.clone());
            GridRow {
                id: format!("db-row-{r_idx}"),
                depth: 0,
                searchable_text: line,
                selected: false,
                on_click: None,
                cells: cells
                    .into_iter()
                    .take(40)
                    .map(|text| GridCell::Text { text })
                    .collect(),
            }
        })
        .collect();

    let top_bar = filter_bar(
        "db-filter",
        session.filter.clone(),
        common_str(locale, CommonKey::FilterPlaceholder),
        "filter",
        Some(summary_text),
    );

    let grid = UiNode::DataGrid {
        id: "db-data-grid".to_string(),
        columns,
        rows: grid_rows,
        sort_col: sort_col_idx,
        sort_asc: session.sort_asc,
        striped: true,
        compact: false,
        show_header: true,
        on_sort: Some(EventTarget::plugin("sort")),
        empty_message: Some(common_str(locale, CommonKey::Empty).to_string()),
    };

    let node = UiNode::Stack {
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
        children: vec![top_bar, grid],
    };

    Ok((node, Some((cur_page, total_pages)), copy_lines.join("\n")))
}

fn extract_row_cells(row: &rusqlite::Row<'_>, col_cnt: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(col_cnt.min(40));
    for c in 0..col_cnt.min(40) {
        let cell = match row.get_ref(c) {
            Ok(ValueRef::Null) => "NULL".to_string(),
            Ok(ValueRef::Integer(n)) => n.to_string(),
            Ok(ValueRef::Real(f)) => format!("{f}"),
            Ok(ValueRef::Text(bytes)) => {
                let s = String::from_utf8_lossy(bytes);
                if s.chars().count() > 240 {
                    let prefix: String = s.chars().take(240).collect();
                    format!("{prefix}…")
                } else {
                    s.into_owned()
                }
            }
            Ok(ValueRef::Blob(bytes)) => format!("<BLOB {}>", format_bytes(bytes.len() as u64)),
            Err(_) => "?".to_string(),
        };
        out.push(cell);
    }
    out
}

fn build_schema_tab(conn: &Connection, table: &TableMeta, locale: Locale) -> Result<TabOutput> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", quote_ident(&table.name)))?;
    let mut grid_rows = Vec::new();
    let mut iter = stmt.query([])?;
    while let Some(r) = iter.next()? {
        let cid: i64 = r.get(0)?;
        let name: String = r.get(1)?;
        let ty: String = r.get::<_, Option<String>>(2)?.unwrap_or_default();
        let notnull: i64 = r.get(3)?;
        let dflt: String = r
            .get_ref(4)
            .ok()
            .map(|v| match v {
                ValueRef::Null => "—".to_string(),
                ValueRef::Text(b) => String::from_utf8_lossy(b).into_owned(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(f) => f.to_string(),
                ValueRef::Blob(b) => format!("<BLOB {} B>", b.len()),
            })
            .unwrap_or_else(|| "—".to_string());
        let pk: i64 = r.get(5)?;

        grid_rows.push(GridRow {
            id: format!("schema-col-{cid}"),
            depth: 0,
            searchable_text: format!("{name} {ty}"),
            selected: false,
            on_click: None,
            cells: vec![
                GridCell::Text {
                    text: cid.to_string(),
                },
                GridCell::Text { text: name },
                GridCell::Text {
                    text: if ty.is_empty() { "ANY".to_string() } else { ty },
                },
                GridCell::Text {
                    text: if notnull != 0 { "NOT NULL" } else { "NULL" }.to_string(),
                },
                GridCell::Text { text: dflt },
                GridCell::Text {
                    text: if pk > 0 {
                        format!("PK #{pk}")
                    } else {
                        "—".to_string()
                    },
                },
            ],
        });
    }

    let columns = vec![
        GridColumn {
            id: "cid".into(),
            label: "#".into(),
            width_weight: 0.4,
            min_width: 44.0,
            max_width: Some(60.0),
            align: TableAlignment::Right,
            sortable: false,
        },
        GridColumn {
            id: "name".into(),
            label: tr(locale, "列名", "欄名", "列名", "Column").into(),
            width_weight: 1.8,
            min_width: 140.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "type".into(),
            label: tr(locale, "类型", "類型", "型", "Type").into(),
            width_weight: 1.2,
            min_width: 100.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "null".into(),
            label: tr(locale, "可空", "可空", "Null", "Null").into(),
            width_weight: 0.8,
            min_width: 84.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "default".into(),
            label: tr(locale, "默认值", "預設值", "既定値", "Default").into(),
            width_weight: 1.2,
            min_width: 100.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "pk".into(),
            label: tr(locale, "主键", "主鍵", "主キー", "PK").into(),
            width_weight: 0.6,
            min_width: 64.0,
            max_width: None,
            align: TableAlignment::Center,
            sortable: false,
        },
    ];

    let ddl_text = if table.ddl.trim().is_empty() {
        format!("-- {} {}", table.kind, table.name)
    } else {
        table.ddl.clone()
    };

    let node = UiNode::Stack {
        direction: Direction::Column,
        gap: 10.0,
        padding: 12.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![
            UiNode::DataGrid {
                id: "db-schema-grid".to_string(),
                columns,
                rows: grid_rows,
                sort_col: None,
                sort_asc: true,
                striped: true,
                compact: false,
                show_header: true,
                on_sort: None,
                empty_message: None,
            },
            UiNode::Stack {
                direction: Direction::Column,
                gap: 6.0,
                padding: 12.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Code,
                border: true,
                rounded: true,
                fill: false,
                max_width: None,
                children: vec![
                    UiNode::Text {
                        text: "SQL DDL".to_string(),
                        size: TextSize::Xs,
                        weight: TextWeight::Semibold,
                        tone: UiTone::Muted,
                        monospace: true,
                        font_family: None,
                        selectable: false,
                        truncate: false,
                    },
                    UiNode::Text {
                        text: ddl_text.clone(),
                        size: TextSize::Sm,
                        weight: TextWeight::Normal,
                        tone: UiTone::Default,
                        monospace: true,
                        font_family: None,
                        selectable: true,
                        truncate: false,
                    },
                ],
            },
        ],
    };

    Ok((node, None, ddl_text))
}
