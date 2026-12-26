//! Git Log 上"提交属于哪条任务"的数据:读仓库,按与任务详情同一套规则
//! (`dozer_panel_todo::links`)现算。阻塞调用,在后台线程跑。

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use bytegit::{CommitId, Repo};
use dozer_model::{ProjectWorkInterval, TodoInfo, TodoWorkState, WorkInterval};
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
    now_ms: u64,
) -> TaskBadges {
    let Some(earliest) = todos.iter().map(|t| floor_to_second(t.created_ms)).min() else {
        return TaskBadges::new();
    };
    let Ok(repo) = Repo::discover_workdir(dir) else {
        return TaskBadges::new();
    };
    let since = UNIX_EPOCH + Duration::from_millis(earliest);
    let Ok(commits) = repo.log_local_branches(since, MAX_COMMITS) else {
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
    tasks_by_commit(&tasks, &facts, now_ms)
        .into_iter()
        .filter_map(|(sha, hits)| {
            let id: CommitId = sha.parse().ok()?;
            let tasks = hits
                .iter()
                .filter_map(|hit| {
                    let todo = by_id.get(&hit.todo_id)?;
                    Some(CommitTask {
                        todo_id: hit.todo_id,
                        title: task_title(&todo.text),
                        state: task_state(todo),
                        possible: hit.possible,
                    })
                })
                .collect();
            Some((id, tasks))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::git_log::DEFAULT_MAX_COMMITS;
    use bytegit::testutil::TempRepo;
    use dozer_model::WorkInterval;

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
            200_000_000,
        );
        assert_eq!(
            found[&id],
            [CommitTask {
                todo_id: 7,
                title: "任务7".into(),
                state: TaskState::Pending,
                possible: false,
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
        let found = collect(repo.path(), &[todo(7, serde_json::json!({}))], &[], 1);
        assert!(found.contains_key(&oldest));
    }

    #[test]
    fn not_a_repo_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let found = collect(dir.path(), &[todo(7, serde_json::json!({}))], &[], 1);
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
}
