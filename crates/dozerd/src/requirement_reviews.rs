//! agent 对"任务要求有没有做到"的复核结论(`todo_requirement_reviews`,与 `todos` 同库)。
//! 每个任务按"自评 / 他人复核"各留最新一份。

use anyhow::{Result, bail};
use dozer_core::protocol::{RequirementItem, RequirementReview};
use dozer_core::sync::LockRecover;
use dozer_model::links::is_own_session;
use rusqlite::{Connection, OptionalExtension, params};

use crate::commit_reviews::{Reviewer, dispatch_agent};
use crate::todo::TodoStore;

pub(crate) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS todo_requirement_reviews (
    todo_id INTEGER NOT NULL,
    self_review INTEGER NOT NULL,
    items TEXT NOT NULL,
    commits TEXT NOT NULL,
    task_text TEXT NOT NULL,
    agent TEXT NOT NULL,
    session_id TEXT,
    conversation_id TEXT,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (todo_id, self_review)
 );";

const MAX_ITEMS: usize = 30;
const MAX_REQUIREMENT_CHARS: usize = 200;
const MAX_REASON_CHARS: usize = 500;

dozer_core::scope!(LOG, module, "requirement_reviews");

pub(crate) fn delete_for(conn: &Connection, todo_id: i64) {
    if let Err(error) = conn.execute(
        "DELETE FROM todo_requirement_reviews WHERE todo_id = ?1",
        [todo_id],
    ) {
        dozer_core::log_warn!(LOG, %error, todo_id, "删除任务要求复核失败");
    }
}

/// 要点和依据去首尾空白;任一项不合格就报错。
fn checked(item: &RequirementItem) -> Result<RequirementItem> {
    let field = |text: &str, max: usize, name: &str| -> Result<String> {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > max {
            bail!("{name}不能为空,且不超过 {max} 字");
        }
        Ok(text.to_owned())
    };
    Ok(RequirementItem {
        requirement: field(&item.requirement, MAX_REQUIREMENT_CHARS, "要点")?,
        verdict: item.verdict,
        reason: field(&item.reason, MAX_REASON_CHARS, "依据")?,
    })
}

impl TodoStore {
    /// 整份替换同一类(自评 / 他人)的上一份;任一条不合格或任务不存在,什么都不写。
    pub fn save_requirement_review(
        &self,
        todo_id: i64,
        items: &[RequirementItem],
        commits: &[String],
        reviewer: &Reviewer<'_>,
    ) -> Result<RequirementReview> {
        if items.is_empty() || items.len() > MAX_ITEMS {
            bail!("要点要有 1 到 {MAX_ITEMS} 条");
        }
        let items = items.iter().map(checked).collect::<Result<Vec<_>>>()?;
        let intervals = self.work_intervals(todo_id)?;
        let created_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let conn = self.conn.lock_recover("todo.db");
        let Some(task_text) = conn
            .query_row("SELECT text FROM todos WHERE id = ?1", [todo_id], |row| {
                row.get::<_, String>(0)
            })
            .optional()?
        else {
            bail!("任务 {todo_id} 不存在");
        };
        let agent = match reviewer.session_id {
            Some(id) if dozer_core::protocol::is_dispatch_session(id) => {
                dispatch_agent(&conn, id)?.unwrap_or_else(|| "unknown".into())
            }
            _ => reviewer.agent.to_owned(),
        };
        // 面板派发的会话在开跑前就记了时段,"做过这条任务"对它恒成立:别的 agent
        // 在这条任务上干过活时,按他人复核算。
        let dispatched_after_others = reviewer
            .session_id
            .is_some_and(dozer_core::protocol::is_dispatch_session)
            && intervals
                .iter()
                .any(|i| i.agent.as_deref().is_some_and(|other| other != agent));
        let self_review = !dispatched_after_others
            && is_own_session(reviewer.session_id, reviewer.conversation_id, &intervals);
        let review = RequirementReview {
            todo_id,
            self_review,
            items,
            commits: commits.to_vec(),
            task_text,
            agent,
            session_id: reviewer.session_id.map(str::to_owned),
            conversation_id: reviewer.conversation_id.map(str::to_owned),
            created_ms,
        };
        conn.execute(
            "INSERT OR REPLACE INTO todo_requirement_reviews
                (todo_id, self_review, items, commits, task_text, agent, session_id,
                 conversation_id, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                review.todo_id,
                review.self_review,
                serde_json::to_string(&review.items)?,
                serde_json::to_string(&review.commits)?,
                review.task_text,
                review.agent,
                review.session_id,
                review.conversation_id,
                review.created_ms as i64
            ],
        )?;
        Ok(review)
    }

    /// 他人复核在前。解析不了的行跳过并记日志。
    pub fn requirement_reviews(&self, todo_id: i64) -> Result<Vec<RequirementReview>> {
        let conn = self.conn.lock_recover("todo.db");
        let mut stmt = conn.prepare(
            "SELECT self_review, items, commits, task_text, agent, session_id,
                    conversation_id, created_ms
               FROM todo_requirement_reviews
              WHERE todo_id = ?1
              ORDER BY self_review",
        )?;
        let rows = stmt.query_map([todo_id], |row| {
            Ok((
                RequirementReview {
                    todo_id,
                    self_review: row.get(0)?,
                    items: Vec::new(),
                    commits: Vec::new(),
                    task_text: row.get(3)?,
                    agent: row.get(4)?,
                    session_id: row.get(5)?,
                    conversation_id: row.get(6)?,
                    created_ms: row.get::<_, i64>(7)? as u64,
                },
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut reviews = Vec::new();
        for row in rows {
            let (mut review, items, commits) = row?;
            match (serde_json::from_str(&items), serde_json::from_str(&commits)) {
                (Ok(items), Ok(commits)) => {
                    review.items = items;
                    review.commits = commits;
                    reviews.push(review);
                }
                (Err(error), _) | (_, Err(error)) => {
                    dozer_core::log_warn!(LOG, %error, todo_id, "任务要求复核解析失败");
                }
            }
        }
        Ok(reviews)
    }
}

#[cfg(test)]
mod tests {
    use crate::commit_reviews::Reviewer;
    use crate::todo::TodoStore;
    use dozer_core::protocol::{RequirementItem, RequirementReview, RequirementVerdict};

    fn store() -> (tempfile::TempDir, TodoStore, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = TodoStore::new(&dir.path().join("t.db")).unwrap();
        let id = store.add(1, "任务正文", None).unwrap().id;
        store
            .open_interval(id, Some("s1"), Some("claude"), Some("c1"), 1)
            .unwrap();
        (dir, store, id)
    }

    fn item(requirement: &str) -> RequirementItem {
        RequirementItem {
            requirement: requirement.into(),
            verdict: RequirementVerdict::Unmet,
            reason: "依据".into(),
        }
    }

    fn save(
        store: &TodoStore,
        id: i64,
        session: &str,
        conversation: &str,
        items: &[RequirementItem],
    ) -> anyhow::Result<RequirementReview> {
        let reviewer = Reviewer {
            agent: "codex",
            session_id: Some(session),
            conversation_id: Some(conversation),
        };
        store.save_requirement_review(id, items, &["a".repeat(40)], &reviewer)
    }

    fn summary(store: &TodoStore, id: i64) -> Vec<(bool, String)> {
        store
            .requirement_reviews(id)
            .unwrap()
            .into_iter()
            .map(|r| (r.self_review, r.items[0].requirement.clone()))
            .collect()
    }

    #[test]
    fn self_and_other_reviews_are_kept_side_by_side() {
        let (_dir, store, id) = store();
        assert!(
            !save(&store, id, "s2", "c2", &[item("他一")])
                .unwrap()
                .self_review
        );
        assert!(
            save(&store, id, "s1", "c1", &[item("自")])
                .unwrap()
                .self_review
        );
        assert_eq!(
            summary(&store, id),
            [(false, "他一".into()), (true, "自".into())]
        );
        save(&store, id, "s2", "c2", &[item(" 他二 ")]).unwrap();
        assert_eq!(
            summary(&store, id),
            [(false, "他二".into()), (true, "自".into())]
        );
        let saved = &store.requirement_reviews(id).unwrap()[0];
        assert_eq!(saved.task_text, "任务正文");
        assert_eq!(saved.commits, ["a".repeat(40)]);
        assert_eq!(saved.agent, "codex");
        assert!(saved.created_ms > 0);
    }

    #[test]
    fn a_resumed_conversation_still_counts_as_self() {
        let (_dir, store, id) = store();
        assert!(
            save(&store, id, "s9", "c1", &[item("x")])
                .unwrap()
                .self_review
        );
    }

    #[test]
    fn one_bad_item_rejects_the_whole_batch() {
        let (_dir, store, id) = store();
        save(&store, id, "s2", "c2", &[item("原来的")]).unwrap();
        let long_reason = RequirementItem {
            reason: "长".repeat(501),
            ..item("好")
        };
        for bad in [
            vec![item("好"), item("  ")],
            vec![item("好"), item(&"长".repeat(201))],
            vec![long_reason],
            vec![],
            vec![item("x"); 31],
        ] {
            assert!(save(&store, id, "s2", "c2", &bad).is_err());
        }
        assert_eq!(summary(&store, id), [(false, "原来的".into())]);
        let limit = RequirementItem {
            reason: "长".repeat(500),
            ..item(&"长".repeat(200))
        };
        assert!(save(&store, id, "s2", "c2", &vec![limit; 30]).is_ok());
    }

    /// 面板派发的会话在开跑前就记了工作时段,光看"会话是否做过这条任务"分不出复核者。
    #[test]
    fn a_dispatched_review_after_another_agents_work_counts_as_others() {
        let (_dir, store, id) = store();
        save(&store, id, "s1", "c1", &[item("自")]).unwrap();
        let sid = format!("task-{id}-1");
        store.set_dispatch_session(id, &sid).unwrap();
        store
            .open_interval(id, Some(&sid), Some("codex"), Some(&sid), 2)
            .unwrap();
        assert!(
            !save(&store, id, &sid, &sid, &[item("他")])
                .unwrap()
                .self_review
        );
        assert_eq!(
            summary(&store, id),
            [(false, "他".into()), (true, "自".into())]
        );
    }

    /// 派发会话号换了指派的 agent 后会复用。
    #[test]
    fn a_reused_dispatch_session_is_judged_by_its_latest_agent() {
        let (_dir, store, id) = store();
        let sid = format!("task-{id}-1");
        store.set_dispatch_session(id, &sid).unwrap();
        store
            .open_interval(id, Some(&sid), Some("claude"), Some(&sid), 2)
            .unwrap();
        // 只有 claude 做过:派发的 claude 复核自己,算自评。
        assert!(
            save(&store, id, &sid, &sid, &[item("一")])
                .unwrap()
                .self_review
        );
        store.close_intervals(id, 3);
        store
            .open_interval(id, Some(&sid), Some("codex"), Some(&sid), 4)
            .unwrap();
        assert!(
            !save(&store, id, &sid, &sid, &[item("二")])
                .unwrap()
                .self_review
        );
    }

    #[test]
    fn a_terminal_session_that_worked_on_the_task_stays_self() {
        let (_dir, store, id) = store();
        store
            .open_interval(id, Some("s2"), Some("codex"), Some("c2"), 2)
            .unwrap();
        assert!(
            save(&store, id, "s2", "c2", &[item("x")])
                .unwrap()
                .self_review
        );
    }

    #[test]
    fn unknown_task_is_rejected_and_deleting_a_task_removes_its_reviews() {
        let (_dir, store, id) = store();
        assert!(save(&store, id + 1, "s2", "c2", &[item("x")]).is_err());
        save(&store, id, "s2", "c2", &[item("x")]).unwrap();
        store.delete(id, None).unwrap();
        assert!(store.requirement_reviews(id).unwrap().is_empty());
    }
}
