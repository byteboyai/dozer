//! 任务工作时段(`todo_work_intervals`,与 `todos` 同库):只记"什么时候、哪个会话在做",
//! 提交归属由界面在打开任务详情时现算。

use anyhow::Result;
use dozer_core::protocol::{ProjectWorkInterval, WorkInterval};
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, params};

use crate::todo::TodoStore;

pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS todo_work_intervals (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    todo_id INTEGER NOT NULL,
    session_id TEXT,
    agent TEXT,
    conversation_id TEXT,
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER
 );
 CREATE INDEX IF NOT EXISTS idx_work_intervals_todo ON todo_work_intervals(todo_id);";

const COLUMNS: &str = "session_id, agent, conversation_id, started_ms, ended_ms";

fn row_to_interval(row: &rusqlite::Row) -> rusqlite::Result<WorkInterval> {
    Ok(WorkInterval {
        session_id: row.get(0)?,
        agent: row.get(1)?,
        conversation_id: row.get(2)?,
        started_ms: row.get::<_, i64>(3)? as u64,
        ended_ms: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
    })
}

/// 结束某任务全部未结束时段。调用方已持有库锁。记时段失败不能让状态修改失败。
pub(crate) fn close_open(conn: &Connection, todo_id: i64, now_ms: u64) {
    if let Err(error) = conn.execute(
        "UPDATE todo_work_intervals SET ended_ms = ?2 WHERE todo_id = ?1 AND ended_ms IS NULL",
        params![todo_id, now_ms as i64],
    ) {
        dozer_core::log_warn!(LOG, %error, todo_id, "结束任务工作时段失败");
    }
}

/// 结束某会话名下的未结束时段(面板派发的执行结束时)。调用方已持有库锁。
pub(crate) fn close_session(conn: &Connection, session_id: &str, now_ms: u64) {
    if let Err(error) = conn.execute(
        "UPDATE todo_work_intervals SET ended_ms = ?2 WHERE session_id = ?1 AND ended_ms IS NULL",
        params![session_id, now_ms as i64],
    ) {
        dozer_core::log_warn!(LOG, %error, "结束任务工作时段失败");
    }
}

pub(crate) fn delete_for(conn: &Connection, todo_id: i64) {
    if let Err(error) = conn.execute(
        "DELETE FROM todo_work_intervals WHERE todo_id = ?1",
        [todo_id],
    ) {
        dozer_core::log_warn!(LOG, %error, todo_id, "删除任务工作时段失败");
    }
}

dozer_core::scope!(LOG, module, "work_intervals");

impl TodoStore {
    /// 开一段。同一任务同一会话已有未结束时段就不重复开;但会话里换了对话
    /// (`/clear` 之后)时,结束旧对话那一段,另开一段记在新对话上。
    pub fn open_interval(
        &self,
        todo_id: i64,
        session_id: Option<&str>,
        agent: Option<&str>,
        conversation_id: Option<&str>,
        now_ms: u64,
    ) -> Result<()> {
        let conn = self.conn.lock_recover("todo.db");
        conn.execute(
            "UPDATE todo_work_intervals SET ended_ms = ?4
              WHERE todo_id = ?1 AND session_id IS ?2 AND ended_ms IS NULL
                AND conversation_id <> ?3",
            params![todo_id, session_id, conversation_id, now_ms as i64],
        )?;
        conn.execute(
            "INSERT INTO todo_work_intervals (todo_id, session_id, agent, conversation_id, started_ms)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE NOT EXISTS (
                SELECT 1 FROM todo_work_intervals
                 WHERE todo_id = ?1 AND ended_ms IS NULL AND session_id IS ?2)",
            params![todo_id, session_id, agent, conversation_id, now_ms as i64],
        )?;
        Ok(())
    }

    /// 进行中的任务被同一会话里的另一个对话改了状态:说明那个对话接手过,
    /// 记到它名下。没有未结束时段、或对话没换时什么都不做。
    pub fn hand_over_interval(
        &self,
        todo_id: i64,
        session_id: &str,
        agent: Option<&str>,
        conversation_id: &str,
        now_ms: u64,
    ) -> Result<()> {
        let taken_over: bool = self.conn.lock_recover("todo.db").query_row(
            "SELECT EXISTS (SELECT 1 FROM todo_work_intervals
              WHERE todo_id = ?1 AND session_id = ?2 AND ended_ms IS NULL
                AND conversation_id <> ?3)",
            params![todo_id, session_id, conversation_id],
            |row| row.get(0),
        )?;
        if taken_over {
            self.open_interval(
                todo_id,
                Some(session_id),
                agent,
                Some(conversation_id),
                now_ms,
            )?;
        }
        Ok(())
    }

    /// 会话第一次知道自己的对话 id 时,补到它名下还缺 id 的时段上(含已结束的)。
    /// 只在"第一次"调用,之后换对话不能回填,否则会记错人。
    pub fn fill_conversation(&self, session_id: &str, conversation_id: &str) -> Result<()> {
        self.conn.lock_recover("todo.db").execute(
            "UPDATE todo_work_intervals SET conversation_id = ?2
              WHERE session_id = ?1 AND conversation_id IS NULL",
            params![session_id, conversation_id],
        )?;
        Ok(())
    }

    pub fn close_intervals(&self, todo_id: i64, now_ms: u64) {
        close_open(&self.conn.lock_recover("todo.db"), todo_id, now_ms);
    }

    pub fn work_intervals(&self, todo_id: i64) -> Result<Vec<WorkInterval>> {
        let conn = self.conn.lock_recover("todo.db");
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM todo_work_intervals WHERE todo_id = ?1 ORDER BY started_ms, id"
        ))?;
        let rows = stmt.query_map([todo_id], row_to_interval)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 某项目全部任务的时段(Git Log 标记提交用)。
    pub fn project_work_intervals(&self, project_id: i64) -> Result<Vec<ProjectWorkInterval>> {
        let conn = self.conn.lock_recover("todo.db");
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS}, todo_id FROM todo_work_intervals
              WHERE todo_id IN (SELECT id FROM todos WHERE project_id = ?1)
              ORDER BY todo_id, started_ms, id"
        ))?;
        let rows = stmt.query_map([project_id], |row| {
            Ok(ProjectWorkInterval {
                todo_id: row.get(5)?,
                interval: row_to_interval(row)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 逐段核对并落库:`settle` 返回改过的值(结束时间、对话 id),没变化返回 `None`。
    /// `todo_id` 为 `None` 时处理所有任务的**未结束**时段(启动时收拾孤儿)。
    pub fn settle_intervals(
        &self,
        todo_id: Option<i64>,
        settle: impl Fn(&WorkInterval) -> Option<WorkInterval>,
    ) -> Result<()> {
        // 先读出来再释放锁:`settle` 要查会话与对话记录,不能压着任务库。
        let rows: Vec<(i64, WorkInterval)> = {
            let conn = self.conn.lock_recover("todo.db");
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS}, id FROM todo_work_intervals
                 WHERE (?1 IS NULL AND ended_ms IS NULL) OR todo_id = ?1"
            ))?;
            let rows = stmt.query_map([todo_id], |row| {
                Ok((row.get::<_, i64>(5)?, row_to_interval(row)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, interval) in rows {
            let Some(next) = settle(&interval) else {
                continue;
            };
            // `COALESCE`:期间已被别的写入结束的时段,保留那次的结束时间。
            self.conn.lock_recover("todo.db").execute(
                "UPDATE todo_work_intervals
                    SET ended_ms = COALESCE(ended_ms, ?2), conversation_id = COALESCE(conversation_id, ?3)
                  WHERE id = ?1",
                params![id, next.ended_ms.map(|v| v as i64), next.conversation_id],
            )?;
        }
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 记一段开始;失败只记日志,不让状态修改失败。
pub(crate) fn record_start(
    todos: &TodoStore,
    todo_id: i64,
    session_id: Option<&str>,
    agent: Option<&str>,
    conversation_id: Option<&str>,
) {
    if let Err(error) = todos.open_interval(todo_id, session_id, agent, conversation_id, now_ms()) {
        dozer_core::log_warn!(LOG, %error, todo_id, "记录任务工作时段失败");
    }
}

/// 离开进行中之前调用:换了对话的会话在这里留下记录,随后状态修改结束它。
pub(crate) fn record_handover(
    todos: &TodoStore,
    todo_id: i64,
    session_id: &str,
    agent: Option<&str>,
    conversation_id: &str,
) {
    if let Err(error) =
        todos.hand_over_interval(todo_id, session_id, agent, conversation_id, now_ms())
    {
        dozer_core::log_warn!(LOG, %error, todo_id, "记录任务接手的对话失败");
    }
}

/// 读取前核对:会话已退出的未结束时段按退出时间结束;缺对话 id 的再解析一次。
pub(crate) fn settle_exited(
    todos: &TodoStore,
    todo_id: Option<i64>,
    registry: &crate::registry::SessionRegistry,
    transcripts: &crate::transcripts::TranscriptStore,
) {
    let settled = todos.settle_intervals(todo_id, |interval| {
        let session = registry.get(interval.session_id.as_deref()?)?;
        Some(WorkInterval {
            ended_ms: interval.ended_ms.or_else(|| session.exited_ms()),
            conversation_id: interval
                .conversation_id
                .clone()
                .or_else(|| crate::server::conversation_id_for_session(&session, transcripts)),
            ..interval.clone()
        })
    });
    if let Err(error) = settled {
        dozer_core::log_warn!(LOG, %error, ?todo_id, "核对任务工作时段失败");
    }
}

/// 启动时收拾上一次遗留的未结束时段:会话已经不在了,按它对话记录的最后时间结束;
/// 查不到就按开始时间(宁可少给候选)。没有会话的时段不动。
pub(crate) fn close_orphans(todos: &TodoStore, transcripts: &crate::transcripts::TranscriptStore) {
    let closed = todos.settle_intervals(None, |interval| {
        interval.session_id.as_deref()?;
        let last_turn = interval.conversation_id.as_deref().and_then(|cid| {
            transcripts
                .get_conversation_turns_all(cid, ORPHAN_TURN_SCAN)
                .ok()?
                .iter()
                .filter_map(|turn| turn.ts)
                .max()
        });
        Some(WorkInterval {
            ended_ms: Some(last_turn.unwrap_or(0).max(interval.started_ms)),
            ..interval.clone()
        })
    });
    if let Err(error) = closed {
        dozer_core::log_warn!(LOG, %error, "收拾遗留的任务工作时段失败");
    }
}

/// 找最后一条回合时间时最多读多少回合。
const ORPHAN_TURN_SCAN: u32 = 10_000;

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::TodoStoredStatus;

    fn store() -> (tempfile::TempDir, TodoStore, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = TodoStore::new(&dir.path().join("t.db")).unwrap();
        let id = store.add(1, "任务", None).unwrap().id;
        (dir, store, id)
    }

    fn open(store: &TodoStore, id: i64, at: u64) {
        store
            .open_interval(id, Some("s1"), Some("claude"), None, at)
            .unwrap();
    }

    #[test]
    fn reopening_the_same_session_keeps_one_interval() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        open(&store, id, 20);
        let all = store.work_intervals(id).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].started_ms, all[0].ended_ms), (10, None));
    }

    #[test]
    fn rework_adds_a_second_interval() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        store
            .set_status(id, TodoStoredStatus::Review, Some("claude"))
            .unwrap();
        open(&store, id, u64::MAX / 4);
        let all = store.work_intervals(id).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all[0].ended_ms.is_some() && all[1].ended_ms.is_none());
    }

    #[test]
    fn staying_in_progress_does_not_end_the_interval_but_toggling_does() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        store
            .set_status(id, TodoStoredStatus::InProgress, Some("claude"))
            .unwrap();
        assert_eq!(store.work_intervals(id).unwrap()[0].ended_ms, None);
        store.toggle(id, true, Some("user")).unwrap();
        assert!(store.work_intervals(id).unwrap()[0].ended_ms.is_some());
    }

    #[test]
    fn a_rejected_status_change_keeps_the_interval_open() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        assert!(
            store
                .set_status(id, TodoStoredStatus::Blocked, Some("claude"))
                .is_err()
        );
        assert_eq!(store.work_intervals(id).unwrap()[0].ended_ms, None);
    }

    #[test]
    fn settling_orphans_never_extends_past_the_given_time() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        store
            .settle_intervals(None, |i| {
                Some(WorkInterval {
                    ended_ms: Some(i.started_ms),
                    ..i.clone()
                })
            })
            .unwrap();
        assert_eq!(store.work_intervals(id).unwrap()[0].ended_ms, Some(10));
        // 已结束的时段不会被后来的核对改写。
        store
            .settle_intervals(Some(id), |i| {
                Some(WorkInterval {
                    ended_ms: Some(999),
                    conversation_id: Some("c".into()),
                    ..i.clone()
                })
            })
            .unwrap();
        let after = &store.work_intervals(id).unwrap()[0];
        assert_eq!(
            (after.ended_ms, after.conversation_id.as_deref()),
            (Some(10), Some("c"))
        );
    }

    fn start(store: &TodoStore, id: i64, cid: Option<&str>, at: u64) {
        store
            .open_interval(id, Some("s1"), Some("claude"), cid, at)
            .unwrap();
    }

    fn spans(store: &TodoStore, id: i64) -> Vec<(Option<String>, u64, Option<u64>)> {
        store
            .work_intervals(id)
            .unwrap()
            .into_iter()
            .map(|i| (i.conversation_id, i.started_ms, i.ended_ms))
            .collect()
    }

    #[test]
    fn starting_again_from_a_new_conversation_splits_the_interval() {
        let (_dir, store, id) = store();
        start(&store, id, Some("c1"), 10);
        start(&store, id, Some("c1"), 15);
        start(&store, id, Some("c2"), 20);
        assert_eq!(
            spans(&store, id),
            [
                (Some("c1".into()), 10, Some(20)),
                (Some("c2".into()), 20, None)
            ]
        );
    }

    #[test]
    fn a_status_change_from_a_new_conversation_records_the_handover() {
        let (_dir, store, id) = store();
        start(&store, id, Some("c1"), 10);
        store
            .hand_over_interval(id, "s1", Some("claude"), "c1", 20)
            .unwrap();
        assert_eq!(spans(&store, id).len(), 1);
        store
            .hand_over_interval(id, "s1", Some("claude"), "c2", 30)
            .unwrap();
        assert_eq!(
            spans(&store, id),
            [
                (Some("c1".into()), 10, Some(30)),
                (Some("c2".into()), 30, None)
            ]
        );
    }

    #[test]
    fn handover_needs_an_open_interval() {
        let (_dir, store, id) = store();
        store
            .hand_over_interval(id, "s1", Some("claude"), "c2", 30)
            .unwrap();
        assert!(spans(&store, id).is_empty());
    }

    #[test]
    fn the_first_known_conversation_fills_the_sessions_intervals() {
        let (_dir, store, id) = store();
        start(&store, id, None, 10);
        store.close_intervals(id, 20);
        start(&store, id, None, 30);
        store.fill_conversation("other", "cx").unwrap();
        store.fill_conversation("s1", "c1").unwrap();
        assert_eq!(
            spans(&store, id),
            [
                (Some("c1".into()), 10, Some(20)),
                (Some("c1".into()), 30, None)
            ]
        );
    }

    #[test]
    fn project_intervals_only_cover_that_project() {
        let (_dir, store, id) = store();
        let other = store.add(2, "别的项目", None).unwrap().id;
        open(&store, id, 10);
        open(&store, other, 20);
        let all = store.project_work_intervals(1).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].todo_id, all[0].interval.started_ms), (id, 10));
    }

    #[test]
    fn closing_a_session_ends_only_its_intervals() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        store
            .open_interval(id, Some("task-1"), Some("claude"), None, 11)
            .unwrap();
        close_session(&store.conn.lock_recover("todo.db"), "task-1", 50);
        let all = store.work_intervals(id).unwrap();
        assert_eq!((all[0].ended_ms, all[1].ended_ms), (None, Some(50)));
    }

    #[test]
    fn delete_removes_intervals() {
        let (_dir, store, id) = store();
        open(&store, id, 10);
        store.delete(id, None).unwrap();
        assert!(store.work_intervals(id).unwrap().is_empty());
    }
}
