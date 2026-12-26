//! Git Log 上"提交属于哪条任务"的数据:读仓库,按与任务详情同一套规则
//! (`dozer_panel_todo::links`)现算。阻塞调用,在后台线程跑。

use std::collections::HashMap;
use std::path::Path;
use std::time::UNIX_EPOCH;

use bytegit::{CommitId, Repo};
use dozer_model::{CommitReview, ProjectWorkInterval, TodoInfo, TodoWorkState, WorkInterval};
use dozer_panel_todo::links::{
    CommitFacts, MAX_COMMITS, TaskFacts, floor_to_second, task_title, tasks_by_commit,
};

use super::todo_links::millis;
use crate::extensions::git_log::{CommitTask, TaskBadges, TaskState};

fn task_state(todo: &TodoInfo) -> TaskState {
    if todo.done {
        TaskState::Done
    } else if todo.paused {
        TaskState::Suggested
    } else {
        match todo.work_state {
            Some(TodoWorkState::InProgress) => TaskState::InProgress,
            Some(TodoWorkState::Review) => TaskState::Review,
            Some(TodoWorkState::Blocked) => TaskState::Blocked,
            None => TaskState::Pending,
        }
    }
}

/// 提交 → 任务。不是仓库、没有提交或读取失败时为空(面板照常显示提交)。
pub(crate) fn collect(
    dir: &Path,
    todos: &[TodoInfo],
    intervals: &[ProjectWorkInterval],
    reviews: &[CommitReview],
    now_ms: u64,
) -> TaskBadges {
    if todos.is_empty() {
        return TaskBadges::new();
    }
    let Ok(repo) = Repo::discover_workdir(dir) else {
        return TaskBadges::new();
    };
    // 不用 `since` 预筛:它按作者时间过滤,而归属按提交时间认定,改写过的提交
    // 会被漏掉。三处(任务详情、Git Log、MCP)口径一致。
    let Ok(commits) = repo.log_local_branches(UNIX_EPOCH, MAX_COMMITS) else {
        return TaskBadges::new();
    };
    let facts: Vec<CommitFacts> = commits
        .iter()
        .map(|c| CommitFacts {
            sha: c.id.to_hex(),
            summary: c.summary.clone(),
            message: c.message.clone(),
            time_ms: millis(c.time),
        })
        .collect();
    let mut by_task: HashMap<i64, Vec<WorkInterval>> = HashMap::new();
    for item in intervals {
        by_task.entry(item.todo_id).or_default().push(WorkInterval {
            started_ms: floor_to_second(item.interval.started_ms),
            ..item.interval.clone()
        });
    }
    let tasks: Vec<TaskFacts> = todos
        .iter()
        .map(|t| TaskFacts {
            todo_id: t.id,
            created_ms: floor_to_second(t.created_ms),
            intervals: by_task.remove(&t.id).unwrap_or_default(),
        })
        .collect();
    let by_id: HashMap<i64, &TodoInfo> = todos.iter().map(|t| (t.id, t)).collect();
    let mut hits = tasks_by_commit(&tasks, &facts, now_ms);
    let task = |todo_id: i64, possible: bool, verdict: Option<bool>, by_review_only: bool| {
        let todo = by_id.get(&todo_id)?;
        Some(CommitTask {
            todo_id,
            title: task_title(&todo.text),
            state: task_state(todo),
            possible,
            verdict,
            by_review_only,
        })
    };
    let verdict = |sha: &str, todo_id: i64| {
        reviews
            .iter()
            .find(|r| r.todo_id == todo_id && r.sha == sha)
            .map(|r| r.belongs)
    };
    facts
        .iter()
        .filter_map(|fact| {
            let found = hits.remove(&fact.sha).unwrap_or_default();
            let mut tasks: Vec<CommitTask> = found
                .iter()
                .filter_map(|hit| {
                    let judged = verdict(&fact.sha, hit.todo_id);
                    task(hit.todo_id, hit.possible, judged, false)
                })
                .collect();
            // 复核补充的:与任务详情一样,只认任务创建之后的提交。
            tasks.extend(reviews.iter().filter_map(|r| {
                let todo = by_id.get(&r.todo_id)?;
                (r.belongs
                    && r.sha == fact.sha
                    && fact.time_ms >= floor_to_second(todo.created_ms)
                    && !found.iter().any(|hit| hit.todo_id == r.todo_id))
                .then(|| task(r.todo_id, false, Some(true), true))?
            }));
            tasks.sort_by_key(|t| t.todo_id);
            let id: CommitId = fact.sha.parse().ok()?;
            (!tasks.is_empty()).then_some((id, tasks))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::git_log::DEFAULT_MAX_COMMITS;
    use bytegit::testutil::TempRepo;
    use dozer_model::{CommitReview, WorkInterval};

    fn todo(id: i64, extra: serde_json::Value) -> TodoInfo {
        let mut value = serde_json::json!({
            "id": id, "project_id": 1, "text": format!("**任务{id}**\n细节"),
            "done": false, "rank": 0, "created_ms": 100_000_500_u64,
        });
        for (key, v) in extra.as_object().unwrap() {
            value[key] = v.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn open_since(todo_id: i64, started_ms: u64) -> ProjectWorkInterval {
        ProjectWorkInterval {
            todo_id,
            interval: WorkInterval {
                session_id: None,
                agent: None,
                conversation_id: None,
                started_ms,
                ended_ms: None,
            },
        }
    }

    #[test]
    fn tagged_commit_gets_its_task() {
        let repo = TempRepo::new();
        let id = repo.commit_file_at("a", "1", "todo #7", 100_000);
        let found = collect(
            repo.path(),
            &[todo(7, serde_json::json!({}))],
            &[],
            &[],
            200_000_000,
        );
        assert_eq!(
            found[&id],
            [CommitTask {
                todo_id: 7,
                title: "任务7".into(),
                state: TaskState::Pending,
                possible: false,
                verdict: None,
                by_review_only: false,
            }]
        );
    }

    #[test]
    fn untagged_commit_in_interval_is_possible() {
        let repo = TempRepo::new();
        let id = repo.commit_file_at("a", "1", "x", 100_000);
        let found = collect(
            repo.path(),
            &[todo(7, serde_json::json!({}))],
            // 秒内的毫秒:同一秒的提交仍要算上。
            &[open_since(7, 100_000_900)],
            &[],
            200_000_000,
        );
        assert!(found[&id][0].possible);
    }

    /// 旧 dozerd 给不出时段:只认提交说明里的编号。
    #[test]
    fn without_intervals_only_tagged_commits_are_marked() {
        let repo = TempRepo::new();
        repo.commit_file_at("a", "1", "x", 100_000);
        let tagged = repo.commit_file_at("b", "2", "todo #7", 100_001);
        let found = collect(
            repo.path(),
            &[todo(7, serde_json::json!({}))],
            &[],
            &[],
            200_000_000,
        );
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), [tagged]);
    }

    /// 任务详情能列出的提交(见 `todo_links`),Git Log 上也要能看到标记:
    /// 上限不能跟着列表的首屏条数走。
    #[test]
    fn commits_beyond_the_list_page_are_still_marked() {
        let repo = TempRepo::new();
        let oldest = repo.commit_file_at("a", "0", "todo #7", 100_000);
        for n in 1..=DEFAULT_MAX_COMMITS as i64 {
            repo.commit_file_at("a", &n.to_string(), "x", 100_000 + n);
        }
        let found = collect(repo.path(), &[todo(7, serde_json::json!({}))], &[], &[], 1);
        assert!(found.contains_key(&oldest));
    }

    #[test]
    fn not_a_repo_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let found = collect(dir.path(), &[todo(7, serde_json::json!({}))], &[], &[], 1);
        assert!(found.is_empty());
    }

    #[test]
    fn state_follows_done_suggested_and_work_state() {
        let of = |extra| task_state(&todo(1, extra));
        assert_eq!(
            of(serde_json::json!({"done": true, "paused": true})),
            TaskState::Done
        );
        assert_eq!(
            of(serde_json::json!({"paused": true})),
            TaskState::Suggested
        );
        assert_eq!(
            of(serde_json::json!({"work_state": "in_progress"})),
            TaskState::InProgress
        );
        assert_eq!(
            of(serde_json::json!({"work_state": "review"})),
            TaskState::Review
        );
        assert_eq!(
            of(serde_json::json!({"work_state": "blocked"})),
            TaskState::Blocked
        );
        assert_eq!(of(serde_json::json!({})), TaskState::Pending);
    }

    fn review(todo_id: i64, sha: bytegit::CommitId, belongs: bool) -> CommitReview {
        CommitReview {
            todo_id,
            sha: sha.to_hex(),
            belongs,
            reason: "r".into(),
            agent: "codex".into(),
            session_id: None,
            conversation_id: None,
            created_ms: 1,
        }
    }

    #[test]
    fn a_review_adds_a_task_without_a_badge() {
        let repo = TempRepo::new();
        let id = repo.commit_file_at("a", "1", "x", 100_000);
        let older = repo.commit_file_at("b", "2", "y", 99_000);
        let todos = [todo(7, serde_json::json!({}))];
        let reviews = [review(7, id, true), review(7, older, true)];
        let found = collect(repo.path(), &todos, &[], &reviews, 200_000_000);
        assert!(found[&id][0].by_review_only);
        assert_eq!(found[&id][0].verdict, Some(true));
        assert!(!found[&id][0].possible);
        assert!(!found.contains_key(&older), "早于任务创建的不算");
        let no = [review(7, id, false)];
        assert!(collect(repo.path(), &todos, &[], &no, 200_000_000).is_empty());
    }

    #[test]
    fn a_rejected_possible_task_is_labelled() {
        let repo = TempRepo::new();
        let id = repo.commit_file_at("a", "1", "x", 100_000);
        let found = collect(
            repo.path(),
            &[todo(7, serde_json::json!({}))],
            &[open_since(7, 100_000_900)],
            &[review(7, id, false)],
            200_000_000,
        );
        let task = &found[&id][0];
        assert_eq!(
            (task.possible, task.verdict, task.by_review_only),
            (true, Some(false), false)
        );
    }

    /// 改写过的提交:作者时间早于任务,提交时间晚于任务。按提交时间算。
    fn amend_at(dir: &Path, secs: i64) {
        let status = std::process::Command::new("git")
            .args(["commit", "-q", "--amend", "--no-edit"])
            .env("GIT_COMMITTER_DATE", format!("@{secs} +0000"))
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_reworded_commit_is_judged_by_its_commit_time() {
        let repo = TempRepo::new();
        repo.commit_file_at("a", "1", "todo #7", 99_000);
        amend_at(repo.path(), 100_002);
        let found = collect(
            repo.path(),
            &[todo(7, serde_json::json!({}))],
            &[],
            &[],
            200_000_000,
        );
        assert_eq!(found.len(), 1);
    }
}
