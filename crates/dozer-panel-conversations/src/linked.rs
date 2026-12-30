//! 这次对话做过哪些任务:任务工作时段记在本对话上的,加上对话总结指向的那条。
//! 打开详情时现算,不落库。

use dozer_model::{ProjectWorkInterval, TodoInfo, links::task_title};

pub use dozer_model::links::TaskState as LinkedTodoState;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedTodo {
    pub todo_id: i64,
    pub title: String,
    pub state: LinkedTodoState,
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
            state: LinkedTodoState::of(todo),
        })
        .collect()
}

/// 用 `TodoService` 供数的关联任务源:任务列表加项目的全部工作时段。
pub struct ServiceTodoSource(pub std::sync::Arc<dyn dozer_services::TodoService>);

impl crate::adapter::ConversationTodoSource for ServiceTodoSource {
    fn todos_and_intervals(
        &self,
        project_id: i64,
    ) -> dozer_services::BoxFuture<
        '_,
        Result<crate::adapter::ProjectTaskData, dozer_services::ServiceError>,
    > {
        Box::pin(async move {
            let todos = self.0.list_todos(project_id).await?;
            // 旧 dozerd 不认识时段请求:按没有时段处理,总结指向的任务照样能列。
            let intervals = self
                .0
                .list_project_work_intervals(project_id)
                .await
                .unwrap_or_else(|error| {
                    crate::log::warn(
                        "读取任务工作时段失败",
                        &format!("project {project_id}: {error}"),
                    );
                    Vec::new()
                });
            Ok((todos, intervals))
        })
    }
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
    fn source_returns_tasks_even_when_intervals_fail() {
        use crate::adapter::ConversationTodoSource;
        use dozer_model::{CategoryInfo, CategoryMoveDirection, TodoStoredStatus};
        use dozer_services::{BoxFuture, ServiceError, ServiceErrorKind, TodoService};

        fn err() -> ServiceError {
            ServiceError::new(ServiceErrorKind::Protocol, "down")
        }

        struct SourceFake {
            fail_todos: bool,
            fail_intervals: bool,
        }
        impl TodoService for SourceFake {
            fn list_todos(
                &self,
                _project_id: i64,
            ) -> BoxFuture<'_, Result<Vec<TodoInfo>, ServiceError>> {
                let fail = self.fail_todos;
                Box::pin(async move {
                    if fail {
                        Err(err())
                    } else {
                        Ok(vec![todo(1, json!({}))])
                    }
                })
            }
            fn list_project_work_intervals(
                &self,
                _project_id: i64,
            ) -> BoxFuture<'_, Result<Vec<ProjectWorkInterval>, ServiceError>> {
                let fail = self.fail_intervals;
                Box::pin(async move {
                    if fail {
                        Err(err())
                    } else {
                        Ok(vec![interval(1, Some("c1"), 100)])
                    }
                })
            }
            fn list_categories(
                &self,
                _p: i64,
            ) -> BoxFuture<'_, Result<Vec<CategoryInfo>, ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn add_todo(&self, _p: i64, _t: String) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn toggle_todo(&self, _i: i64, _d: bool) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn edit_todo_text(
                &self,
                _i: i64,
                _t: String,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn delete_todo(&self, _i: i64) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn reorder_todo(
                &self,
                _i: i64,
                _a: Option<i64>,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn set_todo_plan_date(
                &self,
                _i: i64,
                _d: Option<String>,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn set_todo_status(
                &self,
                _i: i64,
                _s: TodoStoredStatus,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn set_todo_category(
                &self,
                _i: i64,
                _c: Option<i64>,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn add_category(
                &self,
                _p: i64,
                _par: Option<i64>,
                _n: String,
            ) -> BoxFuture<'_, Result<CategoryInfo, ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn rename_category(
                &self,
                _i: i64,
                _n: String,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn delete_category(&self, _i: i64) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn reparent_category(
                &self,
                _i: i64,
                _p: Option<i64>,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
            fn move_category_sibling(
                &self,
                _i: i64,
                _d: CategoryMoveDirection,
            ) -> BoxFuture<'_, Result<(), ServiceError>> {
                Box::pin(async { unreachable!() })
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let source = |fail_todos, fail_intervals| {
            ServiceTodoSource(std::sync::Arc::new(SourceFake {
                fail_todos,
                fail_intervals,
            }))
        };

        // 时段查询报错:任务照常返回,时段按没有处理。
        let (todos, intervals) = rt
            .block_on(source(false, true).todos_and_intervals(1))
            .unwrap();
        assert_eq!(todos.len(), 1);
        assert!(intervals.is_empty());
        // 两段都健康:原样带出。
        let (todos, intervals) = rt
            .block_on(source(false, false).todos_and_intervals(1))
            .unwrap();
        assert_eq!(todos.len(), 1);
        assert_eq!(intervals.len(), 1);
        // 任务查询报错才是失败。
        assert!(
            rt.block_on(source(true, false).todos_and_intervals(1))
                .is_err()
        );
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
