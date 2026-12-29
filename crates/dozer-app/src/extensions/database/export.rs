//! 当前页/当前结果的复制与导出格式。

use std::fmt::Write as _;

use super::{
    CellValue, DatabaseTabKind, DriverKind, QueryOutcome, QueryResult, TabContent, WorkspaceState,
    driver_of, quote_ident, quote_table,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Csv,
    Json,
    Markdown,
    Insert,
}

impl ExportFormat {
    fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "md",
            ExportFormat::Insert => "sql",
        }
    }
}

impl std::fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ExportFormat::Csv => "CSV",
            ExportFormat::Json => "JSON",
            ExportFormat::Markdown => "Markdown",
            ExportFormat::Insert => "INSERT",
        })
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub(crate) fn to_csv(result: &QueryResult) -> String {
    let mut out = String::new();
    let header: Vec<String> = result.columns.iter().map(|c| csv_field(c)).collect();
    let _ = write!(out, "{}\r\n", header.join(","));
    for row in &result.rows {
        let line: Vec<String> = row
            .iter()
            .map(|cell| match cell {
                CellValue::Text(s) => csv_field(s),
                CellValue::Null => String::new(),
                CellValue::Unreadable(s) => csv_field(s),
            })
            .collect();
        let _ = write!(out, "{}\r\n", line.join(","));
    }
    out
}

/// 重名列加 `_2`、`_3`……,否则 JSON 对象会丢列。
fn unique_keys(columns: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for name in columns {
        let mut key = name.clone();
        let mut n = 1;
        while keys.contains(&key) {
            n += 1;
            key = format!("{name}_{n}");
        }
        keys.push(key);
    }
    keys
}

pub(crate) fn to_json(result: &QueryResult) -> String {
    let keys = unique_keys(&result.columns);
    let rows: Vec<serde_json::Value> = result
        .rows
        .iter()
        .map(|row| {
            let object = keys
                .iter()
                .zip(row)
                .map(|(key, cell)| {
                    let value = match cell {
                        CellValue::Text(s) => serde_json::Value::String(s.clone()),
                        CellValue::Null => serde_json::Value::Null,
                        CellValue::Unreadable(s) => serde_json::Value::String(s.clone()),
                    };
                    (key.clone(), value)
                })
                .collect();
            serde_json::Value::Object(object)
        })
        .collect();
    serde_json::to_string_pretty(&rows).unwrap_or_default()
}

pub(crate) fn to_markdown(result: &QueryResult) -> String {
    if result.columns.is_empty() {
        return String::new();
    }
    let escape = |s: &str| {
        s.replace('|', "\\|")
            .replace("\r\n", "<br>")
            .replace(['\n', '\r'], "<br>")
    };
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let mut out = line(result.columns.iter().map(|c| escape(c)).collect());
    out.push_str(&line(vec!["---".to_string(); result.columns.len()]));
    for row in &result.rows {
        out.push_str(&line(
            row.iter()
                .map(|cell| match cell {
                    CellValue::Text(s) => escape(s),
                    CellValue::Null => "NULL".to_string(),
                    CellValue::Unreadable(s) => escape(s),
                })
                .collect(),
        ));
    }
    out
}

fn sql_literal(kind: DriverKind, cell: &CellValue) -> String {
    let CellValue::Text(s) = cell else {
        return "NULL".to_string();
    };
    // MySQL 的字符串里反斜杠是转义符。
    let s = if kind == DriverKind::MySQL {
        s.replace('\\', "\\\\")
    } else {
        s.clone()
    };
    format!("'{}'", s.replace('\'', "''"))
}

pub(crate) fn to_insert(
    kind: DriverKind,
    schema: Option<&str>,
    table: &str,
    result: &QueryResult,
) -> String {
    let columns: Vec<String> = result
        .columns
        .iter()
        .map(|c| quote_ident(kind, c))
        .collect();
    let into = format!(
        "INSERT INTO {} ({})",
        quote_table(kind, schema, table),
        columns.join(", ")
    );
    let mut out = String::new();
    for row in &result.rows {
        let values: Vec<String> = row.iter().map(|c| sql_literal(kind, c)).collect();
        let _ = writeln!(out, "{into} VALUES ({});", values.join(", "));
    }
    out
}

/// 结果里有没有读不出真实值的单元格。
pub(crate) fn has_unreadable(result: &QueryResult) -> bool {
    result
        .rows
        .iter()
        .flatten()
        .any(|cell| matches!(cell, CellValue::Unreadable(_)))
}

/// 页签当前显示的结果。
pub(crate) fn tab_result(ws_state: &WorkspaceState, tab_id: usize) -> Option<&QueryResult> {
    match ws_state.content().content(tab_id)? {
        TabContent::Browse(b) => b.result.as_ref(),
        TabContent::Query(q) => match &q.result {
            Some(QueryOutcome::Rows(result)) => Some(result),
            _ => None,
        },
    }
}

/// `(默认文件名, 内容)`;没有结果,或对非关系型表页签要 INSERT 时为 `None`。
pub(crate) fn export_payload(
    ws_state: &WorkspaceState,
    tab_id: usize,
    format: ExportFormat,
) -> Option<(String, String)> {
    let result = tab_result(ws_state, tab_id)?;
    let tab = ws_state.content().tabs().iter().find(|t| t.id == tab_id)?;
    let name = match &tab.kind {
        DatabaseTabKind::Table { table, .. } => table.clone(),
        DatabaseTabKind::Collection { name, .. } => name.clone(),
        DatabaseTabKind::Query { .. } => "query".to_string(),
    };
    let content = match format {
        ExportFormat::Csv => to_csv(result),
        ExportFormat::Json => to_json(result),
        ExportFormat::Markdown => to_markdown(result),
        ExportFormat::Insert => {
            // 占位文字写进 INSERT,执行了就是错数据。
            if has_unreadable(result) {
                return None;
            }
            let DatabaseTabKind::Table {
                source_id,
                schema,
                table,
            } = &tab.kind
            else {
                return None;
            };
            let kind = driver_of(ws_state, source_id)?;
            to_insert(kind, schema.as_deref(), table, result)
        }
    };
    let file = format!(
        "{}.{}",
        name.replace(['/', '\\', ':'], "_"),
        format.extension()
    );
    Some((file, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn awkward() -> QueryResult {
        QueryResult {
            columns: vec!["id".into(), "note".into(), "id".into()],
            rows: vec![vec![
                CellValue::Text("1".into()),
                CellValue::Text("a,\"b\"\nc|d".into()),
                CellValue::Null,
            ]],
            truncated: false,
        }
    }

    fn single(column: &str, value: CellValue) -> QueryResult {
        QueryResult {
            columns: vec![column.into()],
            rows: vec![vec![value]],
            truncated: false,
        }
    }

    #[test]
    fn csv_quotes_and_leaves_null_empty() {
        assert_eq!(
            to_csv(&awkward()),
            "id,note,id\r\n1,\"a,\"\"b\"\"\nc|d\",\r\n"
        );
    }

    #[test]
    fn json_keeps_columns_that_share_a_name() {
        let v: serde_json::Value = serde_json::from_str(&to_json(&awkward())).unwrap();
        assert_eq!(v[0]["id"], "1");
        assert!(v[0]["id_2"].is_null());
        assert_eq!(v[0].as_object().unwrap().len(), 3);
    }

    #[test]
    fn markdown_escapes_pipes_and_newlines() {
        assert!(to_markdown(&awkward()).contains("a,\"b\"<br>c\\|d"));
    }

    #[test]
    fn insert_quotes_values_per_driver() {
        let text = |s: &str| single("name", CellValue::Text(s.into()));
        assert_eq!(
            to_insert(DriverKind::Sqlite, None, "t", &text("O'Hara")),
            "INSERT INTO `t` (`name`) VALUES ('O''Hara');\n"
        );
        assert_eq!(
            to_insert(DriverKind::MySQL, None, "t", &text("a\\'")),
            "INSERT INTO `t` (`name`) VALUES ('a\\\\''');\n"
        );
        assert_eq!(
            to_insert(
                DriverKind::Postgres,
                Some("s"),
                "t",
                &single("name", CellValue::Null)
            ),
            "INSERT INTO \"s\".\"t\" (\"name\") VALUES (NULL);\n"
        );
    }

    #[test]
    fn insert_is_refused_when_a_value_could_not_be_read() {
        let mut ws = WorkspaceState::default();
        ws.sources.push(super::super::DataSource {
            id: "s1".into(),
            name: "n".into(),
            driver: DriverKind::Sqlite,
            host: None,
            port: None,
            database: Some("x.db".into()),
            username: None,
            uri: None,
        });
        let tab_id = ws.content.open_table("s1".into(), None, "t".into());
        let Some(TabContent::Browse(b)) = ws.content.content_mut(tab_id) else {
            panic!("browse tab");
        };
        b.result = Some(single("blob", CellValue::Unreadable("<2 bytes>".into())));
        assert!(export_payload(&ws, tab_id, ExportFormat::Insert).is_none());
        assert!(export_payload(&ws, tab_id, ExportFormat::Csv).is_some());
    }

    #[test]
    fn empty_results_format_without_panicking() {
        let empty = QueryResult::default();
        assert_eq!(to_json(&empty), "[]");
        assert_eq!(to_insert(DriverKind::Sqlite, None, "t", &empty), "");
        to_csv(&empty);
        to_markdown(&empty);
    }
}
