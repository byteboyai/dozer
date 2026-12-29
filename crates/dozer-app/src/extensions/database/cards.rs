//! 左侧数据源卡片上的连接地址,以及表名过滤。

use std::collections::BTreeMap;

use super::{DataSource, DriverKind, SchemaRow, SchemaRowKind, SchemaState, TableRef};
use super::{push_table_rows, tree_rows};

/// 卡片第二行:连到哪里。绝不带密码。
pub(crate) fn source_address(source: &DataSource) -> String {
    if source.driver == DriverKind::Sqlite {
        return source.database.clone().unwrap_or_default();
    }
    if let Some(uri) = source.uri.as_deref().filter(|u| !u.trim().is_empty()) {
        return public_uri(uri);
    }
    let mut out = String::new();
    if let Some(user) = source.username.as_deref().filter(|u| !u.is_empty()) {
        out.push_str(user);
        out.push('@');
    }
    out.push_str(source.host.as_deref().unwrap_or_default());
    if let Some(port) = source.port {
        out.push_str(&format!(":{port}"));
    }
    if let Some(database) = source.database.as_deref().filter(|d| !d.is_empty()) {
        out.push('/');
        out.push_str(database);
    }
    out
}

/// 去掉用户信息段与查询串。密码里可能有未转义的 `/`、`?`、`@`,所以先按
/// 最后一个 `@` 截掉前面的全部。
fn public_uri(uri: &str) -> String {
    let (scheme, rest) = match uri.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), uri),
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}{rest}")
}

/// 过滤后的树行。过滤词为空时就是 `tree_rows`;否则只留表名匹配的表,
/// Postgres 里有匹配的 schema 视为展开(不改用户自己的展开状态)。
pub(crate) fn filtered_rows<'a>(
    state: &'a SchemaState,
    driver: DriverKind,
    filter: &str,
) -> Vec<SchemaRow<'a>> {
    let needle = filter.trim().to_lowercase();
    if needle.is_empty() {
        return tree_rows(state, driver);
    }
    let matching = state
        .tables()
        .iter()
        .filter(|t| t.name.to_lowercase().contains(&needle));
    let mut out = Vec::new();
    if driver == DriverKind::Postgres {
        let mut by_schema: BTreeMap<&str, Vec<&TableRef>> = BTreeMap::new();
        for t in matching {
            by_schema
                .entry(t.schema.as_deref().unwrap_or("public"))
                .or_default()
                .push(t);
        }
        for (schema, tables) in by_schema {
            out.push(SchemaRow {
                kind: SchemaRowKind::Schema(schema),
                depth: 0,
                expanded: true,
            });
            push_table_rows(&mut out, state, &tables, 1);
        }
    } else {
        push_table_rows(&mut out, state, &matching.collect::<Vec<_>>(), 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(driver: DriverKind) -> DataSource {
        DataSource {
            id: "s".into(),
            name: "n".into(),
            driver,
            host: Some("10.0.0.3".into()),
            port: Some(5432),
            database: Some("coral".into()),
            username: Some("blog".into()),
            uri: None,
        }
    }

    #[test]
    fn address_shows_where_it_connects_and_never_the_password() {
        assert_eq!(
            source_address(&source(DriverKind::Postgres)),
            "blog@10.0.0.3:5432/coral"
        );
        assert_eq!(source_address(&source(DriverKind::Sqlite)), "coral");
        let uri = |s: &str| {
            let mut src = source(DriverKind::Postgres);
            src.uri = Some(s.into());
            source_address(&src)
        };
        assert_eq!(uri("postgres://u:secret@h/db"), "postgres://h/db");
        assert_eq!(uri("postgres://u:se/c?r@t@h/db"), "postgres://h/db");
        assert_eq!(uri("postgres://h/db?password=secret"), "postgres://h/db");
    }

    fn state() -> SchemaState {
        let table = |schema: &str, name: &str| TableRef {
            schema: Some(schema.into()),
            name: name.into(),
            is_view: false,
        };
        SchemaState {
            tables: vec![table("public", "Users"), table("audit", "events")],
            ..SchemaState::default()
        }
    }

    fn names(rows: &[SchemaRow<'_>]) -> Vec<String> {
        rows.iter()
            .map(|r| match r.kind {
                SchemaRowKind::Schema(name) => name.to_string(),
                SchemaRowKind::Table(t) => t.name.clone(),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn an_empty_filter_keeps_the_tree_as_it_is() {
        let st = state();
        assert_eq!(
            names(&filtered_rows(&st, DriverKind::Postgres, " ")),
            names(&tree_rows(&st, DriverKind::Postgres))
        );
    }

    #[test]
    fn a_filter_opens_matching_schemas_without_remembering_it() {
        let st = state();
        let rows = filtered_rows(&st, DriverKind::Postgres, "user");
        assert_eq!(names(&rows), ["public", "Users"]);
        assert!(rows[0].expanded);
        assert!(st.expanded_schemas.is_empty());
        assert!(filtered_rows(&st, DriverKind::Postgres, "zzz").is_empty());
        assert_eq!(
            names(&filtered_rows(&st, DriverKind::MySQL, "EVE")),
            ["events"]
        );
    }
}
