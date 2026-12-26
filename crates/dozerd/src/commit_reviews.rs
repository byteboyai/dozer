//! agent 对"提交是否属于任务"的复核结论(`todo_commit_reviews`,与 `todos` 同库)。

use anyhow::{Result, bail};
use dozer_core::protocol::{CommitReview, CommitVerdict};
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, params};

use crate::todo::TodoStore;

pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS todo_commit_reviews (
    todo_id INTEGER NOT NULL,
    sha TEXT NOT NULL,
    belongs INTEGER NOT NULL,
    reason TEXT NOT NULL,
    agent TEXT NOT NULL,
    session_id TEXT,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (todo_id, sha)
 );";

/// 理由最长多少个字符。
const MAX_REASON_CHARS: usize = 500;

dozer_core::scope!(LOG, module, "commit_reviews");

pub(crate) fn delete_for(conn: &Connection, todo_id: i64) {
    if let Err(error) = conn.execute(
        "DELETE FROM todo_commit_reviews WHERE todo_id = ?1",
        [todo_id],
    ) {
        dozer_core::log_warn!(LOG, %error, todo_id, "删除任务复核结论失败");
    }
}

/// 提交号转小写、理由去首尾空白;任一项不合格就报错。
fn checked(verdict: &CommitVerdict) -> Result<CommitVerdict> {
    let sha = verdict.sha.to_ascii_lowercase();
    if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("提交号必须是 40 位十六进制: {}", verdict.sha);
    }
    let reason = verdict.reason.trim();
    if reason.is_empty() || reason.chars().count() > MAX_REASON_CHARS {
        bail!("理由不能为空,且不超过 {MAX_REASON_CHARS} 字: {sha}");
    }
    Ok(CommitVerdict {
        sha,
        belongs: verdict.belongs,
        reason: reason.to_owned(),
    })
}

impl TodoStore {
    /// 一批结论在一个事务里写:任一条不合格或任务不存在,一条都不写。
    pub fn save_commit_reviews(
        &self,
        todo_id: i64,
        verdicts: &[CommitVerdict],
        agent: &str,
        session_id: Option<&str>,
    ) -> Result<Vec<CommitReview>> {
        let verdicts = verdicts.iter().map(checked).collect::<Result<Vec<_>>>()?;
        let created_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let mut conn = self.conn.lock_recover("todo.db");
        let tx = conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM todos WHERE id = ?1)",
            [todo_id],
            |row| row.get(0),
        )?;
        if !exists {
            bail!("任务 {todo_id} 不存在");
        }
        let mut saved = Vec::with_capacity(verdicts.len());
        for verdict in verdicts {
            tx.execute(
                "INSERT OR REPLACE INTO todo_commit_reviews
                    (todo_id, sha, belongs, reason, agent, session_id, created_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    todo_id,
                    verdict.sha,
                    verdict.belongs,
                    verdict.reason,
                    agent,
                    session_id,
                    created_ms as i64
                ],
            )?;
            saved.push(CommitReview {
                todo_id,
                sha: verdict.sha,
                belongs: verdict.belongs,
                reason: verdict.reason,
                agent: agent.to_owned(),
                session_id: session_id.map(str::to_owned),
                created_ms,
            });
        }
        tx.commit()?;
        Ok(saved)
    }

    /// `todo_id` 为 `None` 时给整个项目的(Git Log 用)。
    pub fn commit_reviews(
        &self,
        project_id: i64,
        todo_id: Option<i64>,
    ) -> Result<Vec<CommitReview>> {
        let conn = self.conn.lock_recover("todo.db");
        let mut stmt = conn.prepare(
            "SELECT todo_id, sha, belongs, reason, agent, session_id, created_ms
               FROM todo_commit_reviews
              WHERE todo_id IN (SELECT id FROM todos WHERE project_id = ?1)
                AND (?2 IS NULL OR todo_id = ?2)
              ORDER BY todo_id, sha",
        )?;
        let rows = stmt.query_map(params![project_id, todo_id], |row| {
            Ok(CommitReview {
                todo_id: row.get(0)?,
                sha: row.get(1)?,
                belongs: row.get(2)?,
                reason: row.get(3)?,
                agent: row.get(4)?,
                session_id: row.get(5)?,
                created_ms: row.get::<_, i64>(6)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn store() -> (tempfile::TempDir, TodoStore, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = TodoStore::new(&dir.path().join("t.db")).unwrap();
        let id = store.add(1, "任务", None).unwrap().id;
        (dir, store, id)
    }

    fn verdict(sha: &str, belongs: bool, reason: &str) -> CommitVerdict {
        CommitVerdict {
            sha: sha.into(),
            belongs,
            reason: reason.into(),
        }
    }

    fn save(store: &TodoStore, id: i64, verdicts: &[CommitVerdict]) -> Result<Vec<CommitReview>> {
        store.save_commit_reviews(id, verdicts, "claude", Some("s1"))
    }

    #[test]
    fn a_second_verdict_replaces_the_first() {
        let (_dir, store, id) = store();
        save(&store, id, &[verdict(A, true, "one")]).unwrap();
        save(&store, id, &[verdict(&A.to_uppercase(), false, " two ")]).unwrap();
        let reviews = store.commit_reviews(1, Some(id)).unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(
            (reviews[0].belongs, reviews[0].reason.as_str()),
            (false, "two")
        );
        assert_eq!(reviews[0].session_id.as_deref(), Some("s1"));
        assert!(reviews[0].created_ms > 0);
    }

    #[test]
    fn reviews_only_cover_that_project() {
        let (_dir, store, id) = store();
        let other = store.add(2, "别的项目", None).unwrap().id;
        save(&store, id, &[verdict(A, true, "r")]).unwrap();
        save(&store, other, &[verdict(B, true, "r")]).unwrap();
        let shas = |project, todo| -> Vec<String> {
            let reviews = store.commit_reviews(project, todo).unwrap();
            reviews.into_iter().map(|r| r.sha).collect()
        };
        assert_eq!(shas(1, None), [A]);
        assert_eq!(shas(2, None), [B]);
        assert!(shas(1, Some(other)).is_empty());
    }

    #[test]
    fn deleting_a_task_removes_its_reviews() {
        let (_dir, store, id) = store();
        save(&store, id, &[verdict(A, true, "r")]).unwrap();
        store.delete(id, None).unwrap();
        let left: i64 = store
            .conn
            .lock_recover("todo.db")
            .query_row("SELECT COUNT(*) FROM todo_commit_reviews", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn saving_for_an_unknown_task_fails_and_writes_nothing() {
        let (_dir, store, id) = store();
        assert!(save(&store, id + 1, &[verdict(A, true, "r")]).is_err());
        assert!(store.commit_reviews(1, None).unwrap().is_empty());
    }

    /// 一批里有一条不合格,整批不写。
    #[test]
    fn a_bad_entry_rejects_the_batch() {
        let (_dir, store, id) = store();
        for bad in [
            verdict("abc1234", true, "r"),
            verdict(B, true, "  "),
            verdict(B, true, &"长".repeat(501)),
        ] {
            assert!(save(&store, id, &[verdict(A, true, "r"), bad]).is_err());
        }
        assert!(store.commit_reviews(1, None).unwrap().is_empty());
        assert!(save(&store, id, &[verdict(B, true, &"长".repeat(500))]).is_ok());
    }
}
