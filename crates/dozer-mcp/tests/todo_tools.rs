use dozer_client::{Client, NewSession};
use dozer_core::protocol::AgentKind;
use dozer_mcp::server::{
    AddTodoCategoryParams, AddTodoParams, DozerMcpServer, EditTodoTextParams, NoParams,
    SetTodoCategoryParams, SetTodoStatusParams, ToggleTodoParams,
};
use dozer_panel_todo::capabilities::{AgentTodoStatus, ListTodosParams};
use rmcp::handler::server::wrapper::Parameters;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-todo-{}.sock", &id.to_string()[..8]))
}

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn start_daemon() -> (std::path::PathBuf, CleanupGuard) {
    let sock = temp_sock();
    let registry = Arc::new(dozerd::registry::SessionRegistry::new());
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-todo-{}.db", uuid::Uuid::new_v4()));
    let projects = Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap());
    let bookmarks = Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap());
    let code_health = Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap());
    let transcripts = Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap());
    let session_summaries =
        Arc::new(dozerd::session_summary::SessionSummaryStore::open(&db).unwrap());
    let summary_jobs = Arc::new(dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap());
    let backfill_registry = Arc::new(dozerd::session_summary_backfill::BackfillRegistry::new());
    let todos = Arc::new(dozerd::todo::TodoStore::new(&db).unwrap());
    let executions = Arc::new(dozerd::task_execution::TaskExecutionStore::open(&db).unwrap());
    let categories = Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap());
    let memories = Arc::new(dozerd::memory::MemoryStore::new(&db).unwrap());
    let file_edit_history =
        Arc::new(dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap());
    let groups = dozerd::group_service::GroupService::for_tests();
    let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
    let s = sock.clone();
    tokio::spawn(async move {
        dozerd::server::serve(
            &s,
            ide_lock_dir.path().to_path_buf(),
            dozerd::server::Stores {
                registry,
                projects,
                bookmarks,
                code_health,
                transcripts,
                session_summaries,
                summary_jobs,
                backfill_registry,
                todos,
                executions,
                categories,
                memories,
                file_edit_history,
                groups,
                apps: bytehost_apps::service::AppService::unavailable("test"),
                locale: std::sync::Arc::new(
                    dozerd::locale_settings::LocaleSettingsStore::open(
                        &std::env::temp_dir()
                            .join(format!("dz-locale-{}.json", uuid::Uuid::new_v4())),
                    )
                    .unwrap(),
                ),
            },
            dozerd::task_poller::new_in_flight(),
            true,
        )
        .await
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let guard = CleanupGuard(sock.clone());
    (sock, guard)
}

async fn session_with_project(sock: &std::path::Path, project_id: i64) -> String {
    session_with_agent(sock, project_id, AgentKind::Unknown).await
}

async fn session_with_agent(sock: &std::path::Path, project_id: i64, agent: AgentKind) -> String {
    let client = Client::new(sock.to_path_buf());
    let session = client
        .create_for_agent(
            &NewSession {
                name: "测试",
                command: "/bin/sh",
                args: &["-c".into(), "cat".into()],
                cwd: "/tmp",
                cols: 80,
                rows: 24,
                project_id,
            },
            agent,
        )
        .await
        .unwrap();
    session.id
}

#[tokio::test]
async fn add_list_toggle_and_edit_todo_via_mcp_tools() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);

    let added = server
        .add_todo(Parameters(AddTodoParams {
            text: "写完 spec".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .unwrap();
    let added_value = added.structured_content.expect("结构化内容");
    assert_eq!(added_value["text"], "写完 spec");
    assert_eq!(added_value["done"], false);
    let id = added_value["id"].as_i64().unwrap();

    let listed = server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .unwrap();
    let listed_value = listed.structured_content.expect("结构化内容");
    assert_eq!(listed_value["todos"].as_array().unwrap().len(), 1);

    let toggled = server
        .toggle_todo(Parameters(ToggleTodoParams { id, done: true }))
        .await
        .unwrap();
    assert_eq!(
        toggled.structured_content.expect("结构化内容")["done"],
        true
    );

    let edited = server
        .edit_todo_text(Parameters(EditTodoTextParams {
            id,
            text: "改过的文字".into(),
        }))
        .await
        .unwrap();
    // 写操作只回 id 和状态,正文另查。
    let ack = edited.structured_content.expect("结构化内容");
    assert_eq!(ack["id"].as_i64(), Some(id));
    assert!(ack.get("text").is_none());
    let after = server
        .list_todos(Parameters(ListTodosParams {
            ids: Some(vec![id]),
            ..Default::default()
        }))
        .await
        .unwrap()
        .structured_content
        .expect("结构化内容");
    assert_eq!(after["todos"][0]["text"], "改过的文字");
}

#[tokio::test]
async fn list_todos_errors_for_unknown_session() {
    let (sock, _guard) = start_daemon().await;
    let server = DozerMcpServer::new(Client::new(sock), "not-a-real-session".into());
    let err = server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .unwrap_err();
    assert!(err.message.contains("会话不存在"));
}

async fn listed(server: &DozerMcpServer) -> Vec<serde_json::Value> {
    server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .unwrap()
        .structured_content
        .expect("结构化内容")["todos"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn blank_text_is_rejected_when_adding_and_creates_no_task() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);
    for text in ["", "   ", " \n\t "] {
        let err = server
            .add_todo(Parameters(AddTodoParams {
                text: text.into(),
                category_id: None,
                user_requested: false,
            }))
            .await
            .unwrap_err();
        assert!(
            err.message.contains("不能为空"),
            "{text:?}: {}",
            err.message
        );
    }
    assert!(listed(&server).await.is_empty(), "空白文字不得产生任务");
}

#[tokio::test]
async fn blank_text_is_rejected_when_editing_and_keeps_the_old_text() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let added = server
        .add_todo(Parameters(AddTodoParams {
            text: "原文".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .unwrap();
    let id = added.structured_content.unwrap()["id"].as_i64().unwrap();
    for text in ["", "  \n "] {
        let err = server
            .edit_todo_text(Parameters(EditTodoTextParams {
                id,
                text: text.into(),
            }))
            .await
            .unwrap_err();
        assert!(
            err.message.contains("不能为空"),
            "{text:?}: {}",
            err.message
        );
    }
    assert_eq!(listed(&server).await[0]["text"], "原文");
}

#[tokio::test]
async fn text_with_surrounding_whitespace_is_still_accepted_as_given() {
    // 只拒绝"全是空白";有内容的文字原样保存,不替 agent 改写。
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let added = server
        .add_todo(Parameters(AddTodoParams {
            text: "  两侧有空格  ".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .unwrap();
    assert_eq!(added.structured_content.unwrap()["text"], "  两侧有空格  ");
}

#[tokio::test]
async fn a_session_cannot_toggle_or_edit_another_projects_todo() {
    let (sock, _guard) = start_daemon().await;
    let session_a = session_with_project(&sock, 1).await;
    let a = DozerMcpServer::new(Client::new(sock.clone()), session_a);
    let other = Client::new(sock.clone())
        .add_todo(2, "别的项目的任务")
        .await
        .unwrap();

    let err = a
        .toggle_todo(Parameters(ToggleTodoParams {
            id: other.id,
            done: true,
        }))
        .await
        .unwrap_err();
    assert!(err.message.contains("不属于当前项目"), "{}", err.message);
    let err = a
        .edit_todo_text(Parameters(EditTodoTextParams {
            id: other.id,
            text: "被改了".into(),
        }))
        .await
        .unwrap_err();
    assert!(err.message.contains("不属于当前项目"), "{}", err.message);

    // 别的项目的任务原样未动。
    let still = Client::new(sock).list_todos(2).await.unwrap();
    assert_eq!(still.len(), 1);
    assert_eq!(still[0].text, "别的项目的任务");
    assert!(!still[0].done);
}

#[tokio::test]
async fn a_todo_id_that_does_not_exist_is_a_readable_error() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let err = server
        .toggle_todo(Parameters(ToggleTodoParams {
            id: 9_999_999,
            done: true,
        }))
        .await
        .unwrap_err();
    assert!(err.message.contains("不属于当前项目"), "{}", err.message);
}

#[tokio::test]
async fn todo_tools_record_the_calling_agent_and_the_person() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_agent(&sock, 1, AgentKind::Claude).await;
    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id);

    let added = server
        .add_todo(Parameters(AddTodoParams {
            text: "agent 建的".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .unwrap();
    let added_value = added.structured_content.expect("结构化内容");
    assert_eq!(added_value["created_by"], "claude");
    assert_eq!(added_value["updated_by"], "claude");
    let id = added_value["id"].as_i64().unwrap();

    let listed = listed(&server).await;
    assert_eq!(listed[0]["created_by"], "claude");
    assert_eq!(listed[0]["updated_by"], "claude");

    let human = Client::new(sock)
        .add_todo_as(1, "人建的", "user")
        .await
        .unwrap();
    let edited = server
        .edit_todo_text(Parameters(EditTodoTextParams {
            id: human.id,
            text: "agent 改的".into(),
        }))
        .await
        .unwrap();
    assert_eq!(edited.structured_content.expect("结构化内容")["id"], id + 1);
    let all = self::listed(&server).await;
    let edited_value = all.iter().find(|t| t["id"] == id + 1).expect("改过的任务");
    assert_eq!(edited_value["created_by"], "user");
    assert_eq!(edited_value["updated_by"], "claude");
}

/// agent 领任务到交付,留下一条带它会话、已结束的工作时段;人在界面上拖动不记。
#[tokio::test]
async fn working_on_a_task_records_an_interval_for_the_agent_session() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_agent(&sock, 1, AgentKind::Claude).await;
    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id.clone());
    let client = Client::new(sock);
    let todo = client.add_todo_as(1, "做点事", "user").await.unwrap();

    let set = |status| {
        server.set_todo_status(Parameters(SetTodoStatusParams {
            id: todo.id,
            status,
            note: None,
        }))
    };
    set(AgentTodoStatus::InProgress).await.unwrap();
    set(AgentTodoStatus::Review).await.unwrap();

    let intervals = client.list_todo_work_intervals(todo.id).await.unwrap();
    assert_eq!(intervals.len(), 1);
    assert_eq!(
        intervals[0].session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(intervals[0].agent.as_deref(), Some("claude"));
    assert!(intervals[0].ended_ms.is_some());

    let by_hand = client.add_todo_as(1, "人拖的", "user").await.unwrap();
    client
        .set_todo_status_as(
            by_hand.id,
            dozer_core::protocol::TodoStoredStatus::InProgress,
            "user",
        )
        .await
        .unwrap();
    assert!(
        client
            .list_todo_work_intervals(by_hand.id)
            .await
            .unwrap()
            .is_empty()
    );
}

/// 面板派发的执行不是终端会话(`task-…`),时段要记在它自己名下,不能顺手
/// 记到同一目录里另一个无关的会话上。
#[tokio::test]
async fn a_dispatched_execution_is_not_attributed_to_a_sibling_session() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let project = client.open_project("/tmp").await.unwrap().expect("项目");
    let sibling = session_with_agent(&sock, project.id, AgentKind::Claude).await;
    let dispatched = "task-1-123".to_string();
    let server = DozerMcpServer::new(Client::new(sock.clone()), dispatched.clone())
        .with_cwd(Some("/tmp".into()));
    let todo = client
        .add_todo_as(project.id, "派发的事", "user")
        .await
        .unwrap();

    server
        .set_todo_status(Parameters(SetTodoStatusParams {
            id: todo.id,
            status: AgentTodoStatus::InProgress,
            note: None,
        }))
        .await
        .unwrap();

    let intervals = client.list_todo_work_intervals(todo.id).await.unwrap();
    assert_eq!(intervals.len(), 1);
    assert_ne!(intervals[0].session_id.as_deref(), Some(sibling.as_str()));
    assert_eq!(
        intervals[0].session_id.as_deref(),
        Some(dispatched.as_str())
    );
    assert_eq!(
        intervals[0].conversation_id.as_deref(),
        Some(dispatched.as_str())
    );
}

fn category(name: &str, parent_id: Option<i64>) -> Parameters<AddTodoCategoryParams> {
    Parameters(AddTodoCategoryParams {
        name: name.into(),
        parent_id,
    })
}

#[tokio::test]
async fn add_and_list_todo_categories_within_the_session_project() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id);

    let top = server
        .add_todo_category(category("  UI调整 ", None))
        .await
        .unwrap()
        .structured_content
        .expect("结构化内容");
    assert_eq!(top["name"], "UI调整");
    assert_eq!(top["parent_id"], serde_json::Value::Null);
    let top_id = top["id"].as_i64().unwrap();
    // 不同父节点下允许同名。
    server
        .add_todo_category(category("UI调整", Some(top_id)))
        .await
        .unwrap();

    let listed = server
        .list_todo_categories(Parameters(NoParams {}))
        .await
        .unwrap()
        .structured_content
        .expect("结构化内容");
    assert_eq!(listed["categories"].as_array().unwrap().len(), 2);
    assert_eq!(Client::new(sock).list_categories(1).await.unwrap().len(), 2);
}

#[tokio::test]
async fn invalid_todo_categories_are_rejected_and_create_nothing() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id);
    server
        .add_todo_category(category("已有", None))
        .await
        .unwrap();
    let other = Client::new(sock.clone())
        .add_category(2, None, "别的项目")
        .await
        .unwrap();

    for (params, expected) in [
        (category("  ", None), "不能为空"),
        (category(" 已有", None), "已存在"),
        (category("子", Some(other.id)), "不属于当前项目"),
        (category("子", Some(9_999_999)), "不属于当前项目"),
    ] {
        let err = server.add_todo_category(params).await.unwrap_err();
        assert!(err.message.contains(expected), "{}", err.message);
    }
    let client = Client::new(sock);
    assert_eq!(client.list_categories(1).await.unwrap().len(), 1);
    assert_eq!(client.list_categories(2).await.unwrap().len(), 1);
}

fn move_to(id: i64, category_id: Option<i64>) -> Parameters<SetTodoCategoryParams> {
    Parameters(SetTodoCategoryParams { id, category_id })
}

#[tokio::test]
async fn set_todo_category_moves_and_clears_and_rejects_other_projects() {
    let (sock, _guard) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id);
    let client = Client::new(sock);
    let mine = client.add_category(1, None, "本项目").await.unwrap();
    let theirs = client.add_category(2, None, "别的项目").await.unwrap();
    let todo = client.add_todo(1, "任务").await.unwrap();
    let foreign = client.add_todo(2, "别的任务").await.unwrap();

    let moved = server
        .set_todo_category(move_to(todo.id, Some(mine.id)))
        .await
        .unwrap();
    assert_eq!(moved.structured_content.unwrap()["category_id"], mine.id);
    assert_eq!(listed(&server).await[0]["category_id"], mine.id);

    for params in [
        move_to(todo.id, Some(theirs.id)),
        move_to(todo.id, Some(9_999_999)),
        move_to(foreign.id, Some(mine.id)),
    ] {
        assert!(server.set_todo_category(params).await.is_err());
    }
    assert_eq!(listed(&server).await[0]["category_id"], mine.id);
    assert_eq!(client.list_todos(2).await.unwrap()[0].category_id, None);

    let cleared = server
        .set_todo_category(move_to(todo.id, None))
        .await
        .unwrap();
    assert_eq!(
        cleared.structured_content.unwrap()["category_id"],
        serde_json::Value::Null
    );
}
