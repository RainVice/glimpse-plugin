use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result, bail};
use glimpse_plugin_common::{CommonKey, common_str, tr, ui::kv_section};
use glimpse_plugin_sdk::{
    FileProbe, GridCell, GridColumn, GridRow, IconToken, Locale, PluginView, StatusItem,
    TableAlignment, UiNode, format_bytes,
};

const MAX_FOOTER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct ParquetSchemaCol {
    name: String,
    physical_type: Option<i32>,
    repetition_type: Option<i32>,
    num_children: Option<i32>,
    converted_type: Option<i32>,
}

#[derive(Default)]
struct ParquetMeta {
    version: i32,
    num_rows: i64,
    row_group_count: usize,
    total_uncompressed_bytes: i64,
    created_by: Option<String>,
    columns: Vec<ParquetSchemaCol>,
}

pub fn open_parquet(probe: &FileProbe, locale: Locale) -> Result<PluginView> {
    let meta = read_parquet_footer(&probe.path)?;

    let leaf_cols: Vec<&ParquetSchemaCol> = meta
        .columns
        .iter()
        .filter(|c| c.num_children.unwrap_or(0) == 0 && !c.name.is_empty())
        .collect();

    let columns = vec![
        GridColumn {
            id: "idx".to_string(),
            label: "#".to_string(),
            width_weight: 0.4,
            min_width: 48.0,
            max_width: Some(64.0),
            align: TableAlignment::Right,
            sortable: false,
        },
        GridColumn {
            id: "name".to_string(),
            label: tr(locale, "列名", "欄名", "列名", "Column").to_string(),
            width_weight: 2.2,
            min_width: 160.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "phys".to_string(),
            label: tr(locale, "物理类型", "實體類型", "物理型", "Physical Type").to_string(),
            width_weight: 1.4,
            min_width: 120.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "rep".to_string(),
            label: tr(locale, "可空性", "可空性", "反復", "Repetition").to_string(),
            width_weight: 1.0,
            min_width: 96.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
        GridColumn {
            id: "logical".to_string(),
            label: tr(locale, "逻辑类型", "邏輯類型", "論理型", "Logical Type").to_string(),
            width_weight: 1.2,
            min_width: 110.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: false,
        },
    ];

    let rows: Vec<GridRow> = leaf_cols
        .iter()
        .enumerate()
        .map(|(i, col)| {
            let phys = physical_type_name(col.physical_type);
            let rep = repetition_name(col.repetition_type);
            let logical = converted_type_name(col.converted_type);
            GridRow {
                id: format!("pq-col-{i}"),
                depth: 0,
                searchable_text: format!("{} {phys} {logical}", col.name),
                selected: false,
                on_click: None,
                cells: vec![
                    GridCell::Text {
                        text: (i + 1).to_string(),
                    },
                    GridCell::Text {
                        text: col.name.clone(),
                    },
                    GridCell::Text {
                        text: phys.to_string(),
                    },
                    GridCell::Text {
                        text: rep.to_string(),
                    },
                    GridCell::Text {
                        text: logical.to_string(),
                    },
                ],
            }
        })
        .collect();

    let body = UiNode::DataGrid {
        id: "parquet-schema-grid".to_string(),
        columns,
        rows,
        sort_col: None,
        sort_asc: true,
        striped: true,
        compact: false,
        show_header: true,
        on_sort: None,
        empty_message: Some(
            tr(
                locale,
                "未解析到 Parquet 列定义",
                "未解析到 Parquet 欄定義",
                "Parquet スキーマ列が見つかりません",
                "No Parquet schema columns found",
            )
            .to_string(),
        ),
    };

    let rows_u = tr(locale, "行", "列", "行", "rows");
    let cols_u = tr(locale, "列", "欄", "列", "cols");
    let groups_u = tr(locale, "行组", "列群組", "グループ", "groups");

    let mut view = PluginView::new("dev.glimpse.database", probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Table);
    view.subtitle = Some(format!(
        "Apache Parquet v{} · {} {rows_u} · {} {cols_u} · {} {groups_u} · {}",
        meta.version,
        meta.num_rows,
        leaf_cols.len(),
        meta.row_group_count,
        format_bytes(probe.file_size)
    ));

    let mut st_fmt = StatusItem::left("pq-fmt", format!("Parquet v{}", meta.version));
    st_fmt.priority = 10;
    let mut st_rows = StatusItem::left("pq-rows", format!("{} {rows_u}", meta.num_rows));
    st_rows.priority = 20;
    let mut st_cols = StatusItem::left("pq-cols", format!("{} {cols_u}", leaf_cols.len()));
    st_cols.priority = 30;
    view.status_items.extend([st_fmt, st_rows, st_cols]);

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            format!("Apache Parquet v{}", meta.version),
        ),
        (
            tr(locale, "总行数", "總列數", "総行数", "Total Rows").to_string(),
            meta.num_rows.to_string(),
        ),
        (
            tr(locale, "列数", "欄數", "列数", "Columns").to_string(),
            leaf_cols.len().to_string(),
        ),
        (
            tr(locale, "行组数", "列群組數", "行グループ数", "Row Groups").to_string(),
            meta.row_group_count.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if meta.total_uncompressed_bytes > 0 {
        kv.push((
            tr(
                locale,
                "未压缩大小",
                "未壓縮大小",
                "非圧縮サイズ",
                "Uncompressed Size",
            )
            .to_string(),
            format_bytes(meta.total_uncompressed_bytes as u64),
        ));
    }
    if let Some(creator) = meta.created_by {
        kv.push((
            tr(locale, "生成工具", "產生工具", "作成ツール", "Created By").to_string(),
            creator,
        ));
    }
    view.inspector_sections.push(kv_section(
        "parquet-meta",
        tr(
            locale,
            "Parquet 元数据",
            "Parquet 中繼資料",
            "Parquet メタデータ",
            "Parquet Metadata",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn read_parquet_footer(path: &Path) -> Result<ParquetMeta> {
    let mut file = File::open(path).context("failed to open Parquet file")?;
    let file_len = file.metadata()?.len();
    if file_len < 12 {
        bail!("file too small to be Apache Parquet");
    }

    let mut head = [0u8; 4];
    file.read_exact(&mut head)?;
    if &head != b"PAR1" {
        bail!("missing leading PAR1 magic");
    }

    let mut tail = [0u8; 8];
    file.seek(SeekFrom::End(-8))?;
    file.read_exact(&mut tail)?;
    if &tail[4..8] != b"PAR1" {
        bail!("missing trailing PAR1 magic");
    }
    let footer_len = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as usize;
    if footer_len == 0 || footer_len > MAX_FOOTER_BYTES || footer_len as u64 + 12 > file_len {
        bail!("invalid Parquet footer length ({footer_len} bytes)");
    }

    file.seek(SeekFrom::End(-(8 + footer_len as i64)))?;
    let mut footer = vec![0u8; footer_len];
    file.read_exact(&mut footer)?;

    let mut cur = CompactReader::new(&footer);
    let mut meta = ParquetMeta::default();
    let mut last_field_id = 0i16;

    while let Some((field_id, wire_type)) = cur.read_field_header(&mut last_field_id)? {
        match (field_id, wire_type) {
            (1, 5) => meta.version = cur.read_zigzag_i32()?,
            (2, 9) => {
                let (elem_ty, count) = cur.read_list_header()?;
                if elem_ty == 12 {
                    for _ in 0..count.min(2048) {
                        meta.columns.push(read_schema_element(&mut cur)?);
                    }
                } else {
                    for _ in 0..count {
                        cur.skip_value(elem_ty, 0)?;
                    }
                }
            }
            (3, 6) => meta.num_rows = cur.read_zigzag_i64()?,
            (4, 9) => {
                let (elem_ty, count) = cur.read_list_header()?;
                meta.row_group_count = count;
                if elem_ty == 12 {
                    for _ in 0..count.min(4096) {
                        meta.total_uncompressed_bytes += read_row_group_size(&mut cur)?;
                    }
                } else {
                    for _ in 0..count {
                        cur.skip_value(elem_ty, 0)?;
                    }
                }
            }
            (6, 8) => meta.created_by = Some(cur.read_string()?),
            _ => cur.skip_value(wire_type, 0)?,
        }
    }

    Ok(meta)
}

fn read_schema_element(cur: &mut CompactReader<'_>) -> Result<ParquetSchemaCol> {
    let mut col = ParquetSchemaCol::default();
    let mut last_id = 0i16;
    while let Some((fid, wtype)) = cur.read_field_header(&mut last_id)? {
        match (fid, wtype) {
            (1, 5) => col.physical_type = Some(cur.read_zigzag_i32()?),
            (3, 5) => col.repetition_type = Some(cur.read_zigzag_i32()?),
            (4, 8) => col.name = cur.read_string()?,
            (5, 5) => col.num_children = Some(cur.read_zigzag_i32()?),
            (6, 5) => col.converted_type = Some(cur.read_zigzag_i32()?),
            _ => cur.skip_value(wtype, 0)?,
        }
    }
    Ok(col)
}

fn read_row_group_size(cur: &mut CompactReader<'_>) -> Result<i64> {
    let mut total_bytes = 0i64;
    let mut last_id = 0i16;
    while let Some((fid, wtype)) = cur.read_field_header(&mut last_id)? {
        match (fid, wtype) {
            (2, 6) => total_bytes = cur.read_zigzag_i64()?,
            _ => cur.skip_value(wtype, 0)?,
        }
    }
    Ok(total_bytes)
}

struct CompactReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> CompactReader<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_u8(&mut self) -> Result<u8> {
        let b = *self
            .buf
            .get(self.pos)
            .context("unexpected EOF in Parquet Thrift")?;
        self.pos += 1;
        Ok(b)
    }

    fn read_varint_u64(&mut self) -> Result<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.read_u8()?;
            out |= u64::from(b & 0x7F) << shift;
            if (b & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        bail!("varint overflow in Parquet footer")
    }

    fn read_zigzag_i32(&mut self) -> Result<i32> {
        let n = self.read_varint_u64()? as u32;
        Ok(((n >> 1) as i32) ^ -((n & 1) as i32))
    }

    fn read_zigzag_i64(&mut self) -> Result<i64> {
        let n = self.read_varint_u64()?;
        Ok(((n >> 1) as i64) ^ -((n & 1) as i64))
    }

    fn read_field_header(&mut self, last_field_id: &mut i16) -> Result<Option<(i16, u8)>> {
        let byte = self.read_u8()?;
        if byte == 0 {
            return Ok(None);
        }
        let delta = (byte >> 4) as i16;
        let wire_type = byte & 0x0F;
        let field_id = if delta == 0 {
            self.read_zigzag_i32()? as i16
        } else {
            *last_field_id + delta
        };
        *last_field_id = field_id;
        Ok(Some((field_id, wire_type)))
    }

    fn read_list_header(&mut self) -> Result<(u8, usize)> {
        let byte = self.read_u8()?;
        let elem_type = byte & 0x0F;
        let size_nibble = (byte >> 4) as usize;
        let count = if size_nibble == 15 {
            self.read_varint_u64()? as usize
        } else {
            size_nibble
        };
        Ok((elem_type, count))
    }

    fn read_string(&mut self) -> Result<String> {
        let len = self.read_varint_u64()? as usize;
        let end = self.pos.checked_add(len).context("string overflow")?;
        let slice = self
            .buf
            .get(self.pos..end)
            .context("string out of bounds")?;
        self.pos = end;
        Ok(String::from_utf8_lossy(slice).into_owned())
    }

    fn skip_value(&mut self, wire_type: u8, depth: usize) -> Result<()> {
        if depth > 24 {
            bail!("Thrift nesting limit exceeded");
        }
        match wire_type {
            1 | 2 => Ok(()),
            3 => {
                let _ = self.read_u8()?;
                Ok(())
            }
            4..=6 => {
                let _ = self.read_varint_u64()?;
                Ok(())
            }
            7 => {
                self.pos = self.pos.checked_add(8).context("double EOF")?;
                if self.pos > self.buf.len() {
                    bail!("double out of bounds");
                }
                Ok(())
            }
            8 => {
                let len = self.read_varint_u64()? as usize;
                self.pos = self.pos.checked_add(len).context("binary EOF")?;
                if self.pos > self.buf.len() {
                    bail!("binary out of bounds");
                }
                Ok(())
            }
            9 | 10 => {
                let (et, cnt) = self.read_list_header()?;
                for _ in 0..cnt {
                    self.skip_value(et, depth + 1)?;
                }
                Ok(())
            }
            11 => {
                let cnt = self.read_varint_u64()? as usize;
                if cnt > 0 {
                    let kv = self.read_u8()?;
                    let kt = kv >> 4;
                    let vt = kv & 0x0F;
                    for _ in 0..cnt {
                        self.skip_value(kt, depth + 1)?;
                        self.skip_value(vt, depth + 1)?;
                    }
                }
                Ok(())
            }
            12 => {
                let mut last = 0i16;
                while let Some((_, wt)) = self.read_field_header(&mut last)? {
                    self.skip_value(wt, depth + 1)?;
                }
                Ok(())
            }
            _ => bail!("unknown Thrift compact wire type {wire_type}"),
        }
    }
}

const fn physical_type_name(t: Option<i32>) -> &'static str {
    match t {
        Some(0) => "BOOLEAN",
        Some(1) => "INT32",
        Some(2) => "INT64",
        Some(3) => "INT96",
        Some(4) => "FLOAT",
        Some(5) => "DOUBLE",
        Some(6) => "BYTE_ARRAY",
        Some(7) => "FIXED_LEN_BYTE_ARRAY",
        _ => "GROUP",
    }
}

const fn repetition_name(r: Option<i32>) -> &'static str {
    match r {
        Some(0) => "REQUIRED",
        Some(1) => "OPTIONAL",
        Some(2) => "REPEATED",
        _ => "—",
    }
}

const fn converted_type_name(c: Option<i32>) -> &'static str {
    match c {
        Some(0) => "UTF8",
        Some(1) => "MAP",
        Some(2) => "MAP_KEY_VALUE",
        Some(3) => "LIST",
        Some(4) => "ENUM",
        Some(5) => "DECIMAL",
        Some(6) => "DATE",
        Some(7) => "TIME_MILLIS",
        Some(8) => "TIME_MICROS",
        Some(9) => "TIMESTAMP_MILLIS",
        Some(10) => "TIMESTAMP_MICROS",
        Some(11) => "UINT_8",
        Some(12) => "UINT_16",
        Some(13) => "UINT_32",
        Some(14) => "UINT_64",
        Some(15) => "INT_8",
        Some(16) => "INT_16",
        Some(17) => "INT_32",
        Some(18) => "INT_64",
        Some(19) => "JSON",
        Some(20) => "BSON",
        Some(21) => "INTERVAL",
        _ => "—",
    }
}
