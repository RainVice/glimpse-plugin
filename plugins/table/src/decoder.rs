use std::{cmp::Ordering, fs::File, io::Read};

use anyhow::{Result, bail};
use calamine::{Data, Reader, open_workbook_auto};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_plugin_sdk::{
    CancelToken, EventTarget, FileProbe, GridCell, GridColumn, GridRow, IconToken, InspectorField,
    InspectorSection, PluginView, StatusItem, TabItem, TableAlignment, UiNode, UiTone,
    format_bytes,
};
use serde::{Deserialize, Serialize};

const MAX_CSV_BYTES: usize = 2 * 1024 * 1024;
const MAX_TABLE_ROWS: usize = 500;
const MAX_TABLE_COLS: usize = 40;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSession {
    pub active_sheet: usize,
    pub sort_col: Option<usize>,
    pub sort_asc: bool,
}

impl Default for TableSession {
    fn default() -> Self {
        Self {
            active_sheet: 0,
            sort_col: None,
            sort_asc: true,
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

struct TableStrings {
    col_prefix: &'static str,
    empty_sheet: &'static str,
    empty_workbook: &'static str,
    inspector_title: &'static str,
    prop_format: &'static str,
    prop_sheets: &'static str,
    prop_rows: &'static str,
    prop_cols: &'static str,
    prop_size: &'static str,
}

fn table_strings(locale: glimpse_plugin_sdk::Locale) -> TableStrings {
    use glimpse_plugin_sdk::Locale;
    match locale {
        Locale::ZhCn => TableStrings {
            col_prefix: "列",
            empty_sheet: "此工作表无数据行",
            empty_workbook: "空工作簿",
            inspector_title: "电子表格",
            prop_format: "格式",
            prop_sheets: "工作表数",
            prop_rows: "行数（当前表）",
            prop_cols: "列数（当前表）",
            prop_size: "大小",
        },
        Locale::ZhTw => TableStrings {
            col_prefix: "欄",
            empty_sheet: "此工作表無資料列",
            empty_workbook: "空活頁簿",
            inspector_title: "試算表",
            prop_format: "格式",
            prop_sheets: "工作表數",
            prop_rows: "列數（目前工作表）",
            prop_cols: "欄數（目前工作表）",
            prop_size: "大小",
        },
        Locale::Ja => TableStrings {
            col_prefix: "列",
            empty_sheet: "このシートには行がありません",
            empty_workbook: "空のワークブック",
            inspector_title: "スプレッドシート",
            prop_format: "形式",
            prop_sheets: "シート数",
            prop_rows: "行数（選択中）",
            prop_cols: "列数（選択中）",
            prop_size: "サイズ",
        },
        Locale::En => TableStrings {
            col_prefix: "Col",
            empty_sheet: "This sheet has no rows",
            empty_workbook: "Empty workbook",
            inspector_title: "Spreadsheet",
            prop_format: "Format",
            prop_sheets: "Sheets",
            prop_rows: "Rows (active)",
            prop_cols: "Columns (active)",
            prop_size: "Size",
        },
    }
}

fn build_sheet_grid(
    sheet: &TableSheet,
    sort_col: Option<usize>,
    sort_asc: bool,
    s: &TableStrings,
) -> UiNode {
    let col_count = sheet
        .headers
        .len()
        .max(sheet.rows.iter().map(Vec::len).max().unwrap_or(0));

    let mut columns = Vec::with_capacity(col_count);
    for c in 0..col_count {
        let label = sheet
            .headers
            .get(c)
            .cloned()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| format!("{} {}", s.col_prefix, c + 1));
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

    let mut sorted_rows: Vec<(usize, &Vec<String>)> = sheet.rows.iter().enumerate().collect();
    if let Some(sc) = sort_col {
        sorted_rows.sort_by(|(_, a), (_, b)| {
            let av = a.get(sc).map(String::as_str).unwrap_or("");
            let bv = b.get(sc).map(String::as_str).unwrap_or("");
            let ord = compare_cell_values(av, bv);
            if sort_asc { ord } else { ord.reverse() }
        });
    }

    let rows: Vec<GridRow> = sorted_rows
        .into_iter()
        .map(|(orig_idx, r)| {
            let cells: Vec<GridCell> = (0..col_count)
                .map(|c| GridCell::Text {
                    text: r.get(c).cloned().unwrap_or_default(),
                })
                .collect();
            let searchable_text = r.join(" ");
            GridRow {
                id: format!("row-{orig_idx}"),
                depth: 0,
                selected: false,
                searchable_text,
                cells,
                on_click: None,
            }
        })
        .collect();

    UiNode::DataGrid {
        id: "table-grid".to_string(),
        columns,
        rows,
        sort_col,
        sort_asc,
        striped: true,
        compact: true,
        show_header: true,
        empty_message: Some(s.empty_sheet.to_string()),
        on_sort: Some(EventTarget::plugin("sort")),
    }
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
    locale: glimpse_plugin_sdk::Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
    use glimpse_plugin_sdk::Locale;
    if probe.is_dir {
        bail!("table plugin does not open directories");
    }
    let kind = detect(probe).ok_or_else(|| anyhow::anyhow!("unsupported table"))?;
    let s = table_strings(locale);

    let (format_label, sheets, truncated) = match kind {
        TableKind::Csv => read_delimited(probe, b',', "CSV", cancel)?,
        TableKind::Tsv => read_delimited(probe, b'\t', "TSV", cancel)?,
        TableKind::Workbook => read_workbook(probe, cancel)?,
    };

    let active_idx = session.active_sheet.min(sheets.len().saturating_sub(1));
    let active_rows = sheets.get(active_idx).map_or(0, |sh| sh.total_rows);
    let active_cols = sheets.get(active_idx).map_or(0, |sh| sh.headers.len());

    let body = if sheets.len() <= 1 {
        sheets
            .first()
            .map(|sh| build_sheet_grid(sh, session.sort_col, session.sort_asc, &s))
            .unwrap_or_else(|| UiNode::muted_text(s.empty_workbook))
    } else {
        let tabs: Vec<TabItem> = sheets
            .iter()
            .enumerate()
            .map(|(idx, sh)| TabItem {
                id: idx.to_string(),
                label: sh.name.clone(),
                icon: Some(IconToken::Table),
                on_select: Some(EventTarget::plugin_with("sheet", idx.to_string())),
                body: if idx == active_idx {
                    build_sheet_grid(sh, session.sort_col, session.sort_asc, &s)
                } else {
                    UiNode::Divider
                },
            })
            .collect();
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
    })
    .ok();

    let mut fmt_st = StatusItem::left("tbl-fmt", format_label.clone());
    fmt_st.priority = 10;
    let mut dim_st = StatusItem::left("tbl-dim", dim_text);
    dim_st.priority = 20;
    view.status_items.push(fmt_st);
    view.status_items.push(dim_st);
    if truncated {
        let trunc_text = match locale {
            Locale::ZhCn => format!("仅显示前 {MAX_TABLE_ROWS} 行"),
            Locale::ZhTw => format!("僅顯示前 {MAX_TABLE_ROWS} 列"),
            Locale::Ja => format!("最初の {MAX_TABLE_ROWS} 行を表示中"),
            Locale::En => format!("Showing first {MAX_TABLE_ROWS} rows"),
        };
        let mut trunc = StatusItem::left("tbl-trunc", trunc_text);
        trunc.tone = UiTone::Warning;
        trunc.priority = 30;
        view.status_items.push(trunc);
    }

    view.inspector_sections.push(InspectorSection {
        id: "table-details".to_string(),
        title: s.inspector_title.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::kv(s.prop_format, format_label),
            InspectorField::kv(s.prop_sheets, sheets.len().to_string()),
            InspectorField::kv(s.prop_rows, active_rows.to_string()),
            InspectorField::kv(s.prop_cols, active_cols.to_string()),
            InspectorField::kv(s.prop_size, format_bytes(probe.file_size)),
        ],
    });

    Ok(view)
}

fn read_delimited(
    probe: &FileProbe,
    delimiter: u8,
    label: &str,
    cancel: &CancelToken,
) -> Result<(String, Vec<TableSheet>, bool)> {
    let mut raw = Vec::new();
    let mut file_truncated = false;
    if probe.file_size > 0 {
        let mut file = File::open(&probe.path)?;
        let to_read =
            usize::try_from(probe.file_size.min(MAX_CSV_BYTES as u64)).unwrap_or(MAX_CSV_BYTES);
        file_truncated = probe.file_size > to_read as u64;
        raw.resize(to_read, 0);
        let n = file.read(&mut raw)?;
        raw.truncate(n);
    }

    let text = decode_text_auto(&raw);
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
        if rows.len() < MAX_TABLE_ROWS {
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

    let sheet = TableSheet {
        name: probe.file_name.clone(),
        headers,
        rows,
        total_rows,
    };
    Ok((label.to_string(), vec![sheet], truncated))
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
            if rows.len() < MAX_TABLE_ROWS {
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

fn decode_text_auto(bytes: &[u8]) -> String {
    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        return enc.decode(&bytes[bom_len..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    detector.guess(None, true).decode(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_and_sorts_csv_into_v2_data_grid() {
        let dir = std::env::temp_dir().join(format!("glimpse-csv-v2-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.csv");
        fs::write(&path, "Name,RAM,Latency\nOldApp,120,350\nGlimpse,4,20\n").unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let view = open_table(
            &probe,
            &TableSession {
                active_sheet: 0,
                sort_col: Some(1),
                sort_asc: true,
            },
            glimpse_plugin_sdk::Locale::En,
            &CancelToken::new(),
        )
        .unwrap();
        match &view.body {
            UiNode::DataGrid { columns, rows, .. } => {
                assert_eq!(columns.len(), 3);
                assert_eq!(rows.len(), 2);
                // Numeric sort by RAM (4 < 120) puts Glimpse first!
                assert!(matches!(&rows[0].cells[0], GridCell::Text { text } if text == "Glimpse"));
            }
            other => panic!("expected DataGrid body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
