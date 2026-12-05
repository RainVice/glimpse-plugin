mod parquet;
mod sqlite;

use anyhow::{Result, bail};
use glimpse_plugin_common::{DispatchOutcome, export_stateful_plugin, locale_of};
use glimpse_plugin_sdk::{CancelToken, FileProbe, HostBridge, PluginView, RenderContext};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbSession {
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default = "default_tab")]
    pub tab: String,
    #[serde(default)]
    pub page: usize,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub sort_col_idx: Option<usize>,
    #[serde(default = "default_true")]
    pub sort_asc: bool,
}

fn default_tab() -> String {
    "data".to_string()
}

const fn default_true() -> bool {
    true
}

impl Default for DbSession {
    fn default() -> Self {
        Self {
            table: None,
            tab: default_tab(),
            page: 0,
            filter: String::new(),
            sort_col_idx: None,
            sort_asc: true,
        }
    }
}

fn dispatch_database(
    _probe: &FileProbe,
    session: &mut DbSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "table" => {
            session.table = payload.map(ToString::to_string);
            session.page = 0;
            session.sort_col_idx = None;
            session.filter.clear();
            Ok(DispatchOutcome::Render)
        }
        "tab" => {
            if let Some(t) = payload {
                session.tab = t.to_string();
            }
            Ok(DispatchOutcome::Render)
        }
        "page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.page = p;
            }
            Ok(DispatchOutcome::Render)
        }
        "filter" => {
            session.filter = payload.unwrap_or("").to_string();
            session.page = 0;
            Ok(DispatchOutcome::Render)
        }
        "sort" => {
            if let Some(col) = payload.and_then(|s| s.parse::<usize>().ok()) {
                if session.sort_col_idx == Some(col) {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col_idx = Some(col);
                    session.sort_asc = true;
                }
                session.page = 0;
            }
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown database event `{other}`"),
    }
}

pub fn open_database(
    probe: &FileProbe,
    session: &DbSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("database plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("database open cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    if ext == "parquet" {
        parquet::open_parquet(probe, locale)
    } else {
        sqlite::open_sqlite(probe, session, locale)
    }
}

export_stateful_plugin!(
    "dev.glimpse.database",
    DbSession,
    open_database,
    dispatch_database
);

#[cfg(test)]
mod tests {
    use glimpse_plugin_sdk::UiNode;

    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_zigzag_i64(n: i64, out: &mut Vec<u8>) {
        let zz = ((n << 1) ^ (n >> 63)) as u64;
        encode_varint(zz, out);
    }

    #[test]
    fn browses_sqlite_tables_pagination_schema_and_parses_parquet_footer() {
        let dir = std::env::temp_dir().join(format!("glimpse-db-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. SQLite DB with 250 rows (tests pagination > 200 and schema tab)
        let db_path = dir.join("app.sqlite");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score REAL)",
                [],
            )
            .unwrap();
            let mut stmt = conn
                .prepare("INSERT INTO users (id, name, score) VALUES (?1, ?2, ?3)")
                .unwrap();
            for i in 1..=250 {
                stmt.execute(rusqlite::params![i, format!("user_{i}"), i as f64 * 1.5])
                    .unwrap();
            }
        }

        let probe = FileProbe::from_path(&db_path).unwrap();
        let view = open_database(
            &probe,
            &DbSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(view.left_sidebar.is_some());
        assert_eq!(view.header_items.len(), 2); // Segmented tab + Pagination stepper
        let row_count = view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(row_count, 200);

        // Schema tab
        let schema_view = open_database(
            &probe,
            &DbSession {
                tab: "schema".to_string(),
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let schema_cols = schema_view
            .body
            .find_map(&mut |n| match n {
                UiNode::DataGrid { rows, .. } => Some(rows.len()),
                _ => None,
            })
            .unwrap();
        assert_eq!(schema_cols, 3);

        // 2. Minimal valid Parquet PAR1 Thrift Compact footer
        let mut footer = Vec::new();
        // field 1 (version: i32 = 2): delta=1, type=5 (i32) -> 0x15
        footer.push(0x15);
        encode_zigzag_i64(2, &mut footer);
        // field 2 (schema: list<struct>, len=2): delta=1, type=9 -> 0x19, list hdr=(2<<4)|12=0x2C
        footer.push(0x19);
        footer.push(0x2C);
        // SchemaElement 0 (root group: name="schema", num_children=1)
        footer.push(0x48); // field 4 (string)
        encode_varint(6, &mut footer);
        footer.extend_from_slice(b"schema");
        footer.push(0x15); // field 5 (num_children: i32 = 1)
        encode_zigzag_i64(1, &mut footer);
        footer.push(0x00); // stop struct
        // SchemaElement 1 (leaf col: type=INT64(2), repetition=REQUIRED(0), name="user_id")
        footer.push(0x15); // field 1 (type=2)
        encode_zigzag_i64(2, &mut footer);
        footer.push(0x25); // field 3 (repetition=0)
        encode_zigzag_i64(0, &mut footer);
        footer.push(0x18); // field 4 (name="user_id")
        encode_varint(7, &mut footer);
        footer.extend_from_slice(b"user_id");
        footer.push(0x00); // stop struct
        // field 3 (num_rows: i64 = 12345): delta=1, type=6 -> 0x16
        footer.push(0x16);
        encode_zigzag_i64(12345, &mut footer);
        // field 6 (created_by: string): delta=3, type=8 -> 0x38
        footer.push(0x38);
        encode_varint(7, &mut footer);
        footer.extend_from_slice(b"glimpse");
        footer.push(0x00); // stop FileMetaData

        let mut pq = Vec::new();
        pq.extend_from_slice(b"PAR1");
        pq.extend_from_slice(&footer);
        pq.extend_from_slice(&(footer.len() as u32).to_le_bytes());
        pq.extend_from_slice(b"PAR1");
        let pq_path = dir.join("events.parquet");
        std::fs::write(&pq_path, pq).unwrap();

        let pq_probe = FileProbe::from_path(&pq_path).unwrap();
        let pq_view = open_database(
            &pq_probe,
            &DbSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            pq_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("12345 rows")
        );
        assert!(pq_view.subtitle.as_deref().unwrap_or("").contains("1 cols"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
