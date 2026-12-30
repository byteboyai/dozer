//! Agent 上下文列表(v0.1 意向文档 §10 Context Scope)的持久化。
//! 设计见 `docs/superpowers/specs/2026-09-30-agent-native-file-editor-phase3-context-history-design.md`。

use anyhow::{Context, Result};
use dozer_core::protocol::ContextItemInfo;
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, params};
use std::path::{Component, Path};
use std::sync::Mutex;

pub struct AgentContextStore {
    conn: Mutex<Connection>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    // `file_edit_history`:已下线的"修改历史"功能留下的表,删掉不再保留。
    // `permission`:v0.1 §11 权限位的占位列,本期不读不写不进 UI。
    conn.execute_batch(
        "DROP TABLE IF EXISTS file_edit_history;
         CREATE TABLE IF NOT EXISTS agent_context_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id INTEGER NOT NULL,
            entity_kind TEXT NOT NULL,
            entity_ref TEXT NOT NULL,
            permission TEXT NOT NULL DEFAULT 'default',
            created_ms INTEGER NOT NULL,
            UNIQUE(project_id, entity_kind, entity_ref)
         );",
    )
}

/// 校验要加入上下文的相对路径落在项目根目录内。路径在磁盘上不存在是允许的
/// (agent 稍后可能创建它,列表项只是声明不是快照),所以先做纯词法检查
/// (拒绝空串/绝对路径/`..`),再对**已存在**的路径做 canonicalize 防符号链接逃逸。
pub fn validate_context_ref(root: &Path, rel: &str) -> Result<(), String> {
    if rel.is_empty() {
        return Err("路径为空".into());
    }
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err("路径越界".into());
    }
    let joined = root.join(p);
    if let (Ok(real), Ok(real_root)) = (joined.canonicalize(), root.canonicalize())
        && !real.starts_with(&real_root)
    {
        return Err("路径越界".into());
    }
    Ok(())
}

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContextItemInfo> {
    Ok(ContextItemInfo {
        id: r.get(0)?,
        project_id: r.get(1)?,
        entity_kind: r.get(2)?,
        entity_ref: r.get(3)?,
        created_ms: r.get::<_, i64>(4)? as u64,
    })
}

impl AgentContextStore {
    pub fn new(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("建库目录")?;
        }
        let conn = Connection::open(path).context("打开 SQLite")?;
        init_schema(&conn).context("建上下文表")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 加入上下文列表。`(project_id, entity_kind, entity_ref)` 唯一,重复添加
    /// 返回既有行且不改 `created_ms`。`entity_ref` 尾部的 `/` 会被裁掉。
    pub fn add_context_item(
        &self,
        project_id: i64,
        entity_kind: &str,
        entity_ref: &str,
    ) -> Result<ContextItemInfo> {
        let entity_ref = entity_ref.trim_end_matches('/');
        let conn = self.conn.lock_recover("agent_context.db");
        conn.execute(
            "INSERT OR IGNORE INTO agent_context_items
                (project_id, entity_kind, entity_ref, created_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![project_id, entity_kind, entity_ref, now_ms() as i64],
        )?;
        let item = conn.query_row(
            "SELECT id, project_id, entity_kind, entity_ref, created_ms
             FROM agent_context_items
             WHERE project_id = ?1 AND entity_kind = ?2 AND entity_ref = ?3",
            params![project_id, entity_kind, entity_ref],
            row_to_item,
        )?;
        Ok(item)
    }

    /// 按项目移除一项;目标不存在或属于别的项目都视为成功(不报错)。
    pub fn remove_context_item(&self, project_id: i64, id: i64) -> Result<()> {
        let conn = self.conn.lock_recover("agent_context.db");
        conn.execute(
            "DELETE FROM agent_context_items WHERE project_id = ?1 AND id = ?2",
            params![project_id, id],
        )?;
        Ok(())
    }

    pub fn list_context_items(&self, project_id: i64) -> Result<Vec<ContextItemInfo>> {
        let conn = self.conn.lock_recover("agent_context.db");
        let mut stmt = conn.prepare(
            "SELECT id, project_id, entity_kind, entity_ref, created_ms
             FROM agent_context_items
             WHERE project_id = ?1
             ORDER BY created_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![project_id], row_to_item)?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &ContextItemInfo| row.entity_kind.len() + row.entity_ref.len(),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> std::path::PathBuf {
        std::path::PathBuf::from(format!(
            "/tmp/dz-agent-context-test-{}.db",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn add_is_idempotent_and_trims_trailing_slash() {
        let db = temp_db();
        let store = AgentContextStore::new(&db).unwrap();
        let a = store.add_context_item(1, "dir", "research").unwrap();
        let b = store.add_context_item(1, "dir", "research/").unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(b.entity_ref, "research");
        assert_eq!(a.created_ms, b.created_ms, "重复添加不能改 created_ms");
        assert_eq!(store.list_context_items(1).unwrap().len(), 1);
        std::fs::remove_file(&db).ok();
    }

    #[test]
    fn list_is_ascending_and_scoped_by_project() {
        let db = temp_db();
        let store = AgentContextStore::new(&db).unwrap();
        let a = store.add_context_item(1, "file", "a.rs").unwrap();
        let b = store.add_context_item(1, "file", "b.rs").unwrap();
        store.add_context_item(2, "file", "a.rs").unwrap();
        let items = store.list_context_items(1).unwrap();
        assert_eq!(
            items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![a.id, b.id]
        );
        std::fs::remove_file(&db).ok();
    }

    #[test]
    fn remove_is_idempotent_and_project_scoped() {
        let db = temp_db();
        let store = AgentContextStore::new(&db).unwrap();
        let a = store.add_context_item(1, "file", "a.rs").unwrap();
        // 别的项目不能删掉这一项。
        store.remove_context_item(2, a.id).unwrap();
        assert_eq!(store.list_context_items(1).unwrap().len(), 1);
        store.remove_context_item(1, a.id).unwrap();
        store.remove_context_item(1, a.id).unwrap(); // 再删一次不报错
        assert!(store.list_context_items(1).unwrap().is_empty());
        std::fs::remove_file(&db).ok();
    }

    #[test]
    fn unknown_entity_kind_round_trips_verbatim() {
        let db = temp_db();
        let store = AgentContextStore::new(&db).unwrap();
        store.add_context_item(1, "todo", "42").unwrap();
        assert_eq!(store.list_context_items(1).unwrap()[0].entity_kind, "todo");
        std::fs::remove_file(&db).ok();
    }

    #[test]
    fn opening_drops_the_retired_edit_history_table() {
        let db = temp_db();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE file_edit_history (id INTEGER PRIMARY KEY);")
            .unwrap();
        drop(conn);
        drop(AgentContextStore::new(&db).unwrap());
        let left: i64 = Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'file_edit_history'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        std::fs::remove_file(&db).ok();
    }

    #[test]
    fn validate_rejects_escape_and_accepts_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(validate_context_ref(root, "src/lib.rs").is_ok());
        assert!(validate_context_ref(root, "尚未创建的/文件 v2.md").is_ok());
        assert!(validate_context_ref(root, "").is_err());
        assert!(validate_context_ref(root, "../x").is_err());
        assert!(validate_context_ref(root, "a/../../x").is_err());
        assert!(validate_context_ref(root, "/etc/passwd").is_err());
    }

    #[test]
    fn validate_rejects_symlink_escape_for_existing_paths() {
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
        assert!(validate_context_ref(root.path(), "link").is_err());
    }
}
