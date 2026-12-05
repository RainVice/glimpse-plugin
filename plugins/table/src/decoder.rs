use std::cmp::Ordering;

use anyhow::{Result, bail};
use calamine::{Data, Reader, open_workbook_auto};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str,
    io::{decode_text_auto, read_bounded},
    locale_of, tr,
    ui::{filter_bar, kv_section, pagination_header_stepper},
};
use glimpse_plugin_sdk::{
    Align, CancelToken, Direction, EventTarget, FileProbe, GridCell, GridColumn, GridRow,
    HostBridge, IconToken, Justify, Locale, PluginView, RenderContext, StatusItem, SurfaceStyle,
    TabItem, TableAlignment, UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};

const MAX_CSV_BYTES: usize = 32 * 1024 * 1024;
const MAX_PARSED_ROWS: usize = 100_000;
const PAGE_SIZE: usize = 200;
const MAX_TABLE_COLS: usize = 80;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSession {
    #[serde(default)]
    pub active_sheet: usize,
    #[serde(default)]
    pub sort_col: Option<usize>,
    #[serde(default = "default_true")]
    pub sort_asc: bool,
    #[serde(default)]
    pub page: usize,
    #[serde(default)]
    pub filter: String,
}

const fn default_true() -> bool {
    true
}

impl Default for TableSession {
    fn default() -> Self {
        Self {
            active_sheet: 0,
            sort_col: None,
            sort_asc: true,
            page: 0,
            filter: String::new(),
        }
    }
}

struct TableSheet {
    name: String,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    total_rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableKind {
    Csv,
    Tsv,
    Workbook,
}

fn detect(probe: &FileProbe) -> Option<TableKind> {
    match probe.extension.as_deref()? {
        "csv" => Some(TableKind::Csv),
        "tsv" => Some(TableKind::Tsv),
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Some(TableKind::Workbook),
        _ => None,
    }
}

pub fn dispatch_table(
    _probe: &FileProbe,
    session: &mut TableSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "sheet" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.active_sheet = idx;
                session.sort_col = None;
                session.sort_asc = true;
                session.page = 0;
            }
        }
        "sort" => {
            if let Some(col) = payload.and_then(|s| s.parse::<usize>().ok()) {
                if session.sort_col == Some(col) {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col = Some(col);
                    session.sort_asc = true;
                }
                session.page = 0;
            }
        }
        "page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.page = p;
            }
        }
        "filter" => {
            session.filter = payload.unwrap_or_default().to_string();
            session.page = 0;
        }
        other => bail!("unknown table event `{other}`"),
    }
    Ok(DispatchOutcome::Render)
}

fn build_sheet_panel(
    sheet: &TableSheet,
    session: &TableSession,
    locale: Locale,
) -> (UiNode, usize, usize, usize) {
    let col_prefix = tr(locale, "列", "欄", "列", "Col");
    let col_count = sheet
        .headers
        .len()
        .max(sheet.rows.iter().map(Vec::len).max().unwrap_or(0))
        .min(MAX_TABLE_COLS);

    let mut columns = Vec::with_capacity(col_count);
    for c in 0..col_count {
        let label = sheet
            .headers
            .get(c)
            .cloned()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| format!("{col_prefix} {}", c + 1));
        columns.push(GridColumn {
            id: format!("col-{c}"),
            label,
            width_weight: 1.0,
            min_width: 96.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: true,
        });
    }

    let query = session.filter.trim().to_ascii_lowercase();
    let mut matched: Vec<(usize, &Vec<String>)> = sheet
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            query.is_empty()
                || r.iter()
                    .any(|cell| cell.to_ascii_lowercase().contains(&query))
        })
        .collect();

    if let Some(sc) = session.sort_col {
        matched.sort_by(|(_, a), (_, b)| {
            let av = a.get(sc).map(String::as_str).unwrap_or("");
            let bv = b.get(sc).map(String::as_str).unwrap_or("");
            let ord = compare_cell_values(av, bv);
            if session.sort_asc { ord } else { ord.reverse() }
        });
    }

    let filtered_total = matched.len();
    let total_pages = filtered_total.div_ceil(PAGE_SIZE).max(1);
    let active_page = session.page.min(total_pages - 1);
    let start = active_page * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(filtered_total);

    let rows: Vec<GridRow> = matched[start..end]
        .iter()
        .map(|(orig_idx, r)| {
            let cells: Vec<GridCell> = (0..col_count)
                .map(|c| GridCell::Text {
                    text: r.get(c).cloned().unwrap_or_default(),
                })
                .collect();
            GridRow {
                id: format!("row-{orig_idx}"),
                depth: 0,
                selected: false,
                searchable_text: r.join(" "),
                cells,
                on_click: None,
            }
        })
        .collect();

    let empty_msg = tr(
        locale,
        "此工作表无匹配数据行",
        "此工作表無符合資料列",
        "一致するデータ行がありません",
        "No matching rows in this sheet",
    );
    let grid = UiNode::DataGrid {
        id: "table-grid".to_string(),
        columns,
        rows,
        sort_col: session.sort_col,
        sort_asc: session.sort_asc,
        striped: true,
        compact: true,
        show_header: true,
        empty_message: Some(empty_msg.to_string()),
        on_sort: Some(EventTarget::plugin("sort")),
    };

    let summary = if filtered_total > 0 {
        Some(format!("{}–{} / {}", start + 1, end, filtered_total))
    } else {
        Some("0".to_string())
    };
    let bar = filter_bar(
        "table-filter",
        &session.filter,
        common_str(locale, CommonKey::FilterPlaceholder),
        "filter",
        summary,
    );

    let panel = UiNode::Stack {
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
    };

    (panel, filtered_total, active_page, total_pages)
}

fn compare_cell_values(a: &str, b: &str) -> Ordering {
    let at = a.trim();
    let bt = b.trim();
    if let (Ok(an), Ok(bn)) = (at.parse::<f64>(), bt.parse::<f64>())
        && let Some(ord) = an.partial_cmp(&bn)
    {
        return ord;
    }
    at.to_ascii_lowercase().cmp(&bt.to_ascii_lowercase())
}

pub fn open_table(
    probe: &FileProbe,
    session: &TableSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("table plugin does not open directories");
    }
    let kind = detect(probe).ok_or_else(|| anyhow::anyhow!("unsupported table"))?;
    let locale = locale_of(ctx);

    let (format_label, sheets, truncated) = match kind {
        TableKind::Csv => read_delimited(probe, b',', "CSV", cancel)?,
        TableKind::Tsv => read_delimited(probe, b'\t', "TSV", cancel)?,
        TableKind::Workbook => read_workbook(probe, cancel)?,
    };

    let active_idx = session.active_sheet.min(sheets.len().saturating_sub(1));
    let active_rows = sheets.get(active_idx).map_or(0, |sh| sh.total_rows);
    let active_cols = sheets.get(active_idx).map_or(0, |sh| sh.headers.len());

    let mut page_info = (0usize, 1usize);
    let body = if sheets.len() <= 1 {
        if let Some(sh) = sheets.first() {
            let (panel, _, active_page, total_pages) = build_sheet_panel(sh, session, locale);
            page_info = (active_page, total_pages);
            panel
        } else {
            UiNode::muted_text(tr(
                locale,
                "空工作簿",
                "空活頁簿",
                "空のワークブック",
                "Empty workbook",
            ))
        }
    } else {
        let mut tabs = Vec::with_capacity(sheets.len());
        for (idx, sh) in sheets.iter().enumerate() {
            let tab_body = if idx == active_idx {
                let (panel, _, active_page, total_pages) = build_sheet_panel(sh, session, locale);
                page_info = (active_page, total_pages);
                panel
            } else {
                UiNode::Divider
            };
            tabs.push(TabItem {
                id: idx.to_string(),
                label: sh.name.clone(),
                icon: Some(IconToken::Table),
                on_select: Some(EventTarget::plugin_with("sheet", idx.to_string())),
                body: tab_body,
            });
        }
        UiNode::Tabs {
            id: "table-sheets".to_string(),
            active: active_idx.to_string(),
            tabs,
        }
    };

    let dim_text = match locale {
        Locale::ZhCn => format!("{active_rows} 行 × {active_cols} 列"),
        Locale::ZhTw => format!("{active_rows} 列 × {active_cols} 欄"),
        Locale::Ja => format!("{active_rows} 行 × {active_cols} 列"),
        Locale::En => format!("{active_rows} rows × {active_cols} cols"),
    };
    let sheets_text = match locale {
        Locale::ZhCn => format!("{} 个工作表", sheets.len()),
        Locale::ZhTw => format!("{} 個工作表", sheets.len()),
        Locale::Ja => format!("{} シート", sheets.len()),
        Locale::En => format!("{} sheet(s)", sheets.len()),
    };

    let mut view = PluginView::new("dev.glimpse.table", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Table);
    view.subtitle = Some(format!(
        "{format_label} · {sheets_text} · {dim_text} · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(&TableSession {
        active_sheet: active_idx,
        sort_col: session.sort_col,
        sort_asc: session.sort_asc,
        page: page_info.0,
        filter: session.filter.clone(),
    })
    .ok();

    if page_info.1 > 1 {
        view.header_items.push(pagination_header_stepper(
            "table-page",
            page_info.0,
            page_info.1,
            format!("{} / {}", page_info.0 + 1, page_info.1),
            "page",
            Some(
                tr(
                    locale,
                    "每页 200 行翻页",
                    "每頁 200 列翻頁",
                    "200 行ごとのページ切替",
                    "Paginate 200 rows per page",
                )
                .to_string(),
            ),
        ));
    }

    let mut fmt_st = StatusItem::left("tbl-fmt", format_label.clone());
    fmt_st.priority = 10;
    let mut dim_st = StatusItem::left("tbl-dim", dim_text);
    dim_st.priority = 20;
    view.status_items.push(fmt_st);
    view.status_items.push(dim_st);
    if truncated {
        let mut trunc = StatusItem::left("tbl-trunc", common_str(locale, CommonKey::Truncated));
        trunc.tone = UiTone::Warning;
        trunc.priority = 30;
        view.status_items.push(trunc);
    }

    view.inspector_sections.push(kv_section(
        "table-details",
        tr(
            locale,
            "电子表格",
            "試算表",
            "スプレッドシート",
            "Spreadsheet",
        ),
        20,
        vec![
            (common_str(locale, CommonKey::Format), format_label),
            (
                tr(locale, "工作表数", "工作表數", "シート数", "Sheets"),
                sheets.len().to_string(),
            ),
            (
                tr(
                    locale,
                    "行数（当前表）",
                    "列數（目前工作表）",
                    "行数（選択中）",
                    "Rows (active)",
                ),
                active_rows.to_string(),
            ),
            (
                tr(
                    locale,
                    "列数（当前表）",
                    "欄數（目前工作表）",
                    "列数（選択中）",
                    "Columns (active)",
                ),
                active_cols.to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

fn read_delimited(
    probe: &FileProbe,
    delimiter: u8,
    label: &str,
    cancel: &CancelToken,
) -> Result<(String, Vec<TableSheet>, bool)> {
    let (raw, file_truncated) = read_bounded(&probe.path, MAX_CSV_BYTES, cancel)?;
    let (text, _enc) = decode_text_auto(&raw);
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(text.as_bytes());

    let headers: Vec<String> = reader
        .headers()
        .map(|h| {
            h.iter()
                .take(MAX_TABLE_COLS)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut rows = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = file_truncated;

    for record in reader.records() {
        if cancel.is_cancelled() {
            bail!("csv decode cancelled");
        }
        let Ok(record) = record else {
            continue;
        };
        total_rows += 1;
        if rows.len() < MAX_PARSED_ROWS {
            rows.push(
                record
                    .iter()
                    .take(MAX_TABLE_COLS)
                    .map(ToString::to_string)
                    .collect(),
            );
        } else {
            truncated = true;
        }
    }

    Ok((
        label.to_string(),
        vec![TableSheet {
            name: probe.file_name.clone(),
            headers,
            rows,
            total_rows,
        }],
        truncated,
    ))
}

fn read_workbook(
    probe: &FileProbe,
    cancel: &CancelToken,
) -> Result<(String, Vec<TableSheet>, bool)> {
    let mut workbook = open_workbook_auto(&probe.path)?;
    let sheet_names = workbook.sheet_names().to_vec();
    let mut sheets = Vec::new();
    let mut truncated = false;

    for name in sheet_names {
        if cancel.is_cancelled() {
            bail!("workbook decode cancelled");
        }
        let Ok(range) = workbook.worksheet_range(&name) else {
            continue;
        };
        let mut iter = range.rows();
        let headers: Vec<String> = iter
            .next()
            .map(|row| {
                row.iter()
                    .take(MAX_TABLE_COLS)
                    .map(cell_to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut rows = Vec::new();
        let mut total_rows = 0usize;
        for row in iter {
            total_rows += 1;
            if rows.len() < MAX_PARSED_ROWS {
                rows.push(
                    row.iter()
                        .take(MAX_TABLE_COLS)
                        .map(cell_to_string)
                        .collect(),
                );
            } else {
                truncated = true;
            }
        }
        sheets.push(TableSheet {
            name,
            headers,
            rows,
            total_rows,
        });
    }

    let label = probe
        .extension
        .as_deref()
        .unwrap_or("WORKBOOK")
        .to_ascii_uppercase();
    Ok((label, sheets, truncated))
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(v) => v.to_string(),
        Data::Float(v) => {
            if (v.fract()).abs() < f64::EPSILON {
                format!("{:.0}", v)
            } else {
                format!("{v}")
            }
        }
        Data::Bool(b) => b.to_string(),
        Data::Error(e) => format!("#{e:?}"),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn paginates_large_csv_beyond_500_rows_and_filters() {
        let dir = std::env::temp_dir().join(format!("glimpse-csv-p1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.csv");
        let mut csv = String::from("ID,Name,Score\n");
        for i in 1..=650 {
            csv.push_str(&format!("{i},item-{i},{}\n", 1000 - i));
        }
        fs::write(&path, csv).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let ctx = RenderContext::default();
        let host = HostBridge::noop();

        // Page 3 (index 3 -> rows 601..=650, i.e. 50 rows) proves 500-row cap is gone!
        let view = open_table(
            &probe,
            &TableSession {
                page: 3,
                ..Default::default()
            },
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(!view.header_items.is_empty());
        let rows_len = view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(rows_len, 50);

        // Filter query narrows to exact matches
        let filtered = open_table(
            &probe,
            &TableSession {
                filter: "item-649".into(),
                ..Default::default()
            },
            &ctx,
            &host,
            &CancelToken::new(),
        )
        .unwrap();
        let f_len = filtered
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(f_len, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
