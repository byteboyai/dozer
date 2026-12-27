//! 这次对话做过哪些任务:任务工作时段记在本对话上的,加上对话总结指向的那条。
//! 打开详情时现算,不落库。

use dozer_model::{ProjectWorkInterval, TodoInfo, TodoWorkState, links::task_title};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedTodoState {
    Pending,
    Suggested,
    InProgress,
    Blocked,
    Review,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedTodo {
    pub todo_id: i64,
    pub title: String,
    pub state: LinkedTodoState,
}

fn state_of(todo: &TodoInfo) -> LinkedTodoState {
    if todo.done {
        LinkedTodoState::Done
    } else if todo.paused {
        LinkedTodoState::Suggested
    } else {
        match todo.work_state {
            Some(TodoWorkState::InProgress) => LinkedTodoState::InProgress,
            Some(TodoWorkState::Review) => LinkedTodoState::Review,
            Some(TodoWorkState::Blocked) => LinkedTodoState::Blocked,
            None => LinkedTodoState::Pending,
        }
    }
}

/// 有工作时段的任务按本对话里最早一段排,只由总结指向的排在最后;
/// 已删除的任务跳过。
pub fn linked_todos(
    conversation_id: &str,
    summary_task_id: Option<i64>,
    todos: &[TodoInfo],
    intervals: &[ProjectWorkInterval],
) -> Vec<LinkedTodo> {
    let mut mine: Vec<&ProjectWorkInterval> = intervals
        .iter()
        .filter(|i| i.interval.conversation_id.as_deref() == Some(conversation_id))
        .collect();
    mine.sort_by_key(|i| i.interval.started_ms);
    let mut ids: Vec<i64> = Vec::new();
    for id in mine.iter().map(|i| i.todo_id).chain(summary_task_id) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.into_iter()
        .filter_map(|id| todos.iter().find(|t| t.id == id))
        .map(|todo| LinkedTodo {
            todo_id: todo.id,
            title: task_title(&todo.text),
            state: state_of(todo),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_model::WorkInterval;
    use serde_json::json;

    fn todo(id: i64, extra: serde_json::Value) -> TodoInfo {
        let mut value = json!({
            "id": id, "project_id": 1, "text": format!("任务{id}"),
            "done": false, "rank": 0, "created_ms": 1,
        });
        for (key, v) in extra.as_object().unwrap() {
            value[key] = v.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn interval(todo_id: i64, cid: Option<&str>, started_ms: u64) -> ProjectWorkInterval {
        ProjectWorkInterval {
            todo_id,
            interval: WorkInterval {
                session_id: None,
                agent: None,
                conversation_id: cid.map(Into::into),
                started_ms,
                ended_ms: None,
            },
        }
    }

    fn ids(found: &[LinkedTodo]) -> Vec<i64> {
        found.iter().map(|t| t.todo_id).collect()
    }

    #[test]
    fn lists_tasks_worked_in_this_conversation_oldest_first() {
        let todos = [todo(1, json!({})), todo(2, json!({})), todo(3, json!({}))];
        let intervals = [
            interval(1, Some("c1"), 200),
            interval(2, Some("c1"), 300), // 同一任务多段只列一次,按最早的一段排
            interval(2, Some("c1"), 100),
            interval(3, Some("other"), 50),
            interval(3, None, 60),
        ];
        assert_eq!(ids(&linked_todos("c1", None, &todos, &intervals)), [2, 1]);
    }

    #[test]
    fn includes_the_task_named_by_the_summary_once() {
        let todos = [todo(1, json!({})), todo(2, json!({}))];
        let intervals = [interval(1, Some("c1"), 100)];
        // 只来自总结的排在后面
        assert_eq!(
            ids(&linked_todos("c1", Some(2), &todos, &intervals)),
            [1, 2]
        );
        assert_eq!(ids(&linked_todos("c1", Some(1), &todos, &intervals)), [1]);
    }

    #[test]
    fn skips_deleted_tasks_and_is_empty_without_links() {
        let todos = [todo(1, json!({}))];
        let gone = [interval(8, Some("c1"), 1)];
        assert!(linked_todos("c1", Some(9), &todos, &gone).is_empty());
        assert!(linked_todos("c1", None, &todos, &[]).is_empty());
    }

    #[test]
    fn title_and_state_follow_the_task() {
        let todos = [
            todo(
                1,
                json!({"text": "**修一个问题**\n细节", "work_state": "review"}),
            ),
            todo(2, json!({"done": true, "work_state": "review"})),
            todo(3, json!({"paused": true})),
            todo(4, json!({})),
        ];
        let intervals: Vec<_> = (1..=4).map(|i| interval(i, Some("c1"), i as u64)).collect();
        let got = linked_todos("c1", None, &todos, &intervals);
        assert_eq!(got[0].title, "修一个问题");
        assert_eq!(
            got.iter().map(|t| t.state).collect::<Vec<_>>(),
            [
                LinkedTodoState::Review,
                LinkedTodoState::Done,
                LinkedTodoState::Suggested,
                LinkedTodoState::Pending
            ]
        );
    }
}
