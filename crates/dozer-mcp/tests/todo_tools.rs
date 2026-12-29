use dozer_client::{Client, NewSession};
use dozer_core::protocol::AgentKind;
use dozer_mcp::server::{
    AddTodoCategoryParams, AddTodoParams, CommitReviewInput, DozerMcpServer, EditTodoTextParams,
    GetTodoCommitsParams, NoParams, RequirementItemInput, SetTodoCategoryParams,
    SetTodoStatusParams, SubmitTodoCommitReviewParams, SubmitTodoRequirementReviewParams,
    ToggleTodoParams, VerdictInput,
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

/// 执行者名字同样不能借同目录会话的:用派发时记下的 agent,没有记录就是 unknown。
#[tokio::test]
async fn a_dispatched_execution_does_not_borrow_a_sibling_agent_name() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let project = client.open_project("/tmp").await.unwrap().expect("项目");
    session_with_agent(&sock, project.id, AgentKind::Claude).await;
    for (dispatch_agent, expected) in [(None, "unknown"), (Some("codex"), "codex")] {
        let todo = client
            .add_todo_as(project.id, "派发的事", "user")
            .await
            .unwrap();
        let dispatched = format!("task-{}-123", todo.id);
        if let Some(agent) = dispatch_agent {
            // 面板派发时记下的那一段。
            client
                .set_todo_status_noted(
                    todo.id,
                    dozer_core::protocol::TodoStoredStatus::InProgress,
                    agent,
                    None,
                    Some(&dispatched),
                )
                .await
                .unwrap();
        }
        let server = DozerMcpServer::new(Client::new(sock.clone()), dispatched.clone())
            .with_cwd(Some("/tmp".into()));
        let added = server
            .add_todo(Parameters(AddTodoParams {
                text: format!("派发里新建的 {expected}"),
                category_id: None,
                user_requested: false,
            }))
            .await
            .unwrap()
            .structured_content
            .expect("结构化内容");
        assert_eq!(added["created_by"], expected, "{added}");
    }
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

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// 一个带仓库的项目、一条任务、两个提交(一个写了编号,一个在工作时段里)。
struct ReviewFixture {
    _guard: CleanupGuard,
    repo: bytegit::testutil::TempRepo,
    client: Client,
    server: DozerMcpServer,
    session_id: String,
    todo_id: i64,
    tagged: String,
    untagged: String,
}

async fn review_fixture() -> ReviewFixture {
    let (sock, guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let repo = bytegit::testutil::TempRepo::new();
    let project = client
        .open_project(&repo.path().to_string_lossy())
        .await
        .unwrap()
        .expect("项目");
    let session_id = session_with_agent(&sock, project.id, AgentKind::Claude).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id.clone());
    let todo = client
        .add_todo_as(project.id, "做点事", "user")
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
    let message = format!("feat (todo #{})", todo.id);
    repo.commit_file_at("a.txt", "a", &message, now_secs());
    repo.commit_file_at("b.txt", "b", "untagged in window", now_secs());
    let log = bytegit::Repo::discover_workdir(repo.path())
        .unwrap()
        .log(bytegit::LogOptions::new(10))
        .unwrap();
    let sha = |summary: &str| {
        log.iter()
            .find(|c| c.summary == summary)
            .unwrap()
            .id
            .to_hex()
    };
    let (tagged, untagged) = (sha(&message), sha("untagged in window"));
    ReviewFixture {
        _guard: guard,
        repo,
        client,
        server,
        session_id,
        todo_id: todo.id,
        tagged,
        untagged,
    }
}

impl ReviewFixture {
    async fn commits(&self) -> serde_json::Value {
        self.server
            .get_todo_commits(Parameters(GetTodoCommitsParams { id: self.todo_id }))
            .await
            .unwrap()
            .structured_content
            .expect("结构化内容")
    }

    async fn submit(&self, id: i64, reviews: &[(&str, bool, &str)]) -> Result<i64, String> {
        let reviews = reviews
            .iter()
            .map(|(commit, belongs, reason)| CommitReviewInput {
                commit: (*commit).into(),
                belongs: *belongs,
                reason: (*reason).into(),
            })
            .collect();
        self.server
            .submit_todo_commit_review(Parameters(SubmitTodoCommitReviewParams { id, reviews }))
            .await
            .map(|r| r.structured_content.unwrap()["saved"].as_i64().unwrap())
            .map_err(|e| e.message.to_string())
    }
}

fn entry<'a>(value: &'a serde_json::Value, sha: &str) -> &'a serde_json::Value {
    value["commits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["commit"] == sha)
        .expect("提交在列表里")
}

#[tokio::test]
async fn get_todo_commits_lists_tagged_and_possible_commits() {
    let f = review_fixture().await;
    let value = f.commits().await;
    assert_eq!(value["task"]["id"], f.todo_id);
    assert_eq!(value["task"]["text"], "做点事");
    assert_eq!(value["intervals"].as_array().unwrap().len(), 1);
    assert_eq!(entry(&value, &f.tagged)["group"], "confirmed");
    assert_eq!(entry(&value, &f.tagged)["files"][0], "a.txt");
    assert_eq!(entry(&value, &f.untagged)["group"], "possible");
    assert!(entry(&value, &f.untagged)["review"].is_null());
    drop(f.repo);
}

/// 长时间段的任务能命中很多提交:条数和说明长度有上限并标明;没复核过的排前面,
/// 复核后再取就能看到剩下的。
#[tokio::test]
async fn get_todo_commits_is_capped_and_says_so() {
    let f = review_fixture().await;
    let long = format!("long (todo #{})\n\n{}", f.todo_id, "长".repeat(3000));
    f.repo.commit_file_at("long.txt", "l", &long, now_secs());
    for n in 0..50 {
        let message = format!("more {n} (todo #{})", f.todo_id);
        f.repo
            .commit_file_at(&format!("{n}.txt"), "x", &message, now_secs());
    }
    let value = f.commits().await;
    assert_eq!(value["total_commits"], 53);
    assert_eq!(value["truncated"], true);
    let listed = value["commits"].as_array().unwrap().clone();
    assert_eq!(listed.len(), 50);
    let cut = listed
        .iter()
        .find(|c| c["summary"].as_str().unwrap().starts_with("long"))
        .expect("长说明的提交在列表里");
    assert_eq!(cut["message_truncated"], true);
    assert_eq!(cut["message"].as_str().unwrap().chars().count(), 2000);

    let first = listed[0]["commit"].as_str().unwrap().to_string();
    f.submit(f.todo_id, &[(&first, true, "对得上")])
        .await
        .unwrap();
    let again = f.commits().await;
    assert!(
        again["commits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["commit"] != first.as_str()),
        "复核过的排到后面,给没复核的让位"
    );
}

#[tokio::test]
async fn submitted_reviews_show_up_on_the_next_read() {
    let f = review_fixture().await;
    let saved = f
        .submit(
            f.todo_id,
            &[
                (&f.untagged, false, "改的是别的东西"),
                (&f.tagged, true, "对得上"),
            ],
        )
        .await;
    assert_eq!(saved, Ok(2));
    let value = f.commits().await;
    assert_eq!(entry(&value, &f.untagged)["group"], "rejected");
    assert_eq!(
        entry(&value, &f.untagged)["review"]["reason"],
        "改的是别的东西"
    );
    assert_eq!(entry(&value, &f.untagged)["review"]["agent"], "claude");
    assert_eq!(entry(&value, &f.tagged)["group"], "confirmed");
}

#[tokio::test]
async fn a_bad_commit_rejects_the_whole_batch() {
    let f = review_fixture().await;
    let missing = "0".repeat(40);
    for bad in [&f.untagged[..7], missing.as_str()] {
        let err = f
            .submit(f.todo_id, &[(&f.tagged, true, "ok"), (bad, true, "ok")])
            .await
            .unwrap_err();
        assert!(err.contains(bad), "{err}");
    }
    assert!(
        f.submit(f.todo_id, &[(&f.tagged, true, " ")])
            .await
            .is_err()
    );
    assert!(f.submit(f.todo_id, &[]).await.is_err());
    assert!(entry(&f.commits().await, &f.tagged)["review"].is_null());
}

#[tokio::test]
async fn reviewing_another_projects_task_is_refused() {
    let f = review_fixture().await;
    let other = f
        .client
        .add_todo_as(9_999, "别的项目", "user")
        .await
        .unwrap();
    let err = f
        .submit(other.id, &[(&f.tagged, true, "ok")])
        .await
        .unwrap_err();
    assert!(err.contains("不属于当前项目"), "{err}");
}

#[tokio::test]
async fn the_review_records_the_session() {
    let f = review_fixture().await;
    f.submit(f.todo_id, &[(&f.tagged, true, "ok")])
        .await
        .unwrap();
    let project = f
        .client
        .list_projects()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let reviews = f
        .client
        .list_commit_reviews(project.id, Some(f.todo_id))
        .await
        .unwrap();
    assert_eq!(
        reviews[0].session_id.as_deref(),
        Some(f.session_id.as_str())
    );
}

#[tokio::test]
async fn a_reworded_commit_can_still_be_reviewed() {
    let f = review_fixture().await;
    let git = |args: &[&str], envs: &[(&str, String)]| {
        let mut command = std::process::Command::new("git");
        command.args(args).current_dir(f.repo.path());
        for (key, value) in envs {
            command.env(key, value);
        }
        assert!(command.status().unwrap().success());
    };
    // 作者时间改到任务创建之前,提交时间保持现在。
    git(
        &["commit", "-q", "--amend", "--no-edit", "--date=@1000 +0000"],
        &[
            ("GIT_COMMITTER_NAME", "t".into()),
            ("GIT_COMMITTER_EMAIL", "t@example.com".into()),
        ],
    );
    let head = bytegit::Repo::discover_workdir(f.repo.path())
        .unwrap()
        .log(bytegit::LogOptions::new(1))
        .unwrap()[0]
        .id
        .to_hex();
    assert_eq!(f.submit(f.todo_id, &[(&head, true, "ok")]).await, Ok(1));
    assert_eq!(entry(&f.commits().await, &head)["group"], "reviewed");
}

/// 面板派发的 agent 自己复核:记它自己的会话与 agent,不借同目录终端会话的名。
#[tokio::test]
async fn a_dispatched_review_does_not_borrow_a_sibling_agent() {
    let f = review_fixture().await;
    let dispatched = "task-1-123".to_string();
    let server = DozerMcpServer::new(
        Client::new(f.client.socket_path().to_path_buf()),
        dispatched.clone(),
    )
    .with_cwd(Some(f.repo.path().to_path_buf()));
    server
        .submit_todo_commit_review(Parameters(SubmitTodoCommitReviewParams {
            id: f.todo_id,
            reviews: vec![CommitReviewInput {
                commit: f.tagged.clone(),
                belongs: true,
                reason: "ok".into(),
            }],
        }))
        .await
        .unwrap();
    let project = f.client.list_projects().await.unwrap().remove(0);
    let reviews = f
        .client
        .list_commit_reviews(project.id, Some(f.todo_id))
        .await
        .unwrap();
    assert_eq!(reviews[0].session_id.as_deref(), Some(dispatched.as_str()));
    assert_eq!(
        reviews[0].conversation_id.as_deref(),
        Some(dispatched.as_str())
    );
    assert_eq!(reviews[0].agent, "unknown");
}

fn requirement(text: &str, verdict: VerdictInput) -> RequirementItemInput {
    RequirementItemInput {
        requirement: text.into(),
        verdict,
        reason: "依据".into(),
    }
}

#[tokio::test]
async fn submit_requirement_review_records_current_commits() {
    let f = review_fixture().await;
    let reply = f
        .server
        .submit_todo_requirement_review(Parameters(SubmitTodoRequirementReviewParams {
            id: f.todo_id,
            items: vec![
                requirement("要点一", VerdictInput::Met),
                requirement("要点二", VerdictInput::Unclear),
            ],
        }))
        .await
        .unwrap()
        .structured_content
        .expect("结构化内容");
    assert_eq!(reply["saved"], 2);
    // 复核用的就是做任务的会话。
    assert_eq!(reply["self_review"], true);
    let reviews = f.client.list_requirement_reviews(f.todo_id).await.unwrap();
    assert_eq!(reviews.len(), 1);
    // 只记说明里写了编号的提交,不含只是时间对得上的。
    assert_eq!(reviews[0].commits, std::slice::from_ref(&f.tagged));
    assert_eq!(reviews[0].task_text, "做点事");
    assert_eq!(reviews[0].items[1].requirement, "要点二");
}

/// 读仓库出错时不能当"没有提交"存下去,否则详情里所有提交都被标成复核后新增。
#[tokio::test]
async fn requirement_review_is_refused_when_the_repository_cannot_be_read() {
    let f = review_fixture().await;
    std::fs::remove_dir_all(f.repo.path().join(".git/objects")).unwrap();
    std::fs::create_dir(f.repo.path().join(".git/objects")).unwrap();
    let error = f
        .server
        .submit_todo_requirement_review(Parameters(SubmitTodoRequirementReviewParams {
            id: f.todo_id,
            items: vec![requirement("要点", VerdictInput::Met)],
        }))
        .await;
    assert!(error.is_err());
    assert!(
        f.client
            .list_requirement_reviews(f.todo_id)
            .await
            .unwrap()
            .is_empty()
    );
}

/// 项目不是 git 仓库是正常情况:照存,只是没有提交号。
#[tokio::test]
async fn requirement_review_without_a_repository_records_no_commits() {
    let f = review_fixture().await;
    std::fs::remove_dir_all(f.repo.path().join(".git")).unwrap();
    f.server
        .submit_todo_requirement_review(Parameters(SubmitTodoRequirementReviewParams {
            id: f.todo_id,
            items: vec![requirement("要点", VerdictInput::Met)],
        }))
        .await
        .unwrap();
    let reviews = f.client.list_requirement_reviews(f.todo_id).await.unwrap();
    assert!(reviews[0].commits.is_empty());
}

#[tokio::test]
async fn requirement_review_of_another_projects_task_is_rejected() {
    let f = review_fixture().await;
    let foreign = f.client.add_todo(999, "别的任务").await.unwrap();
    let error = f
        .server
        .submit_todo_requirement_review(Parameters(SubmitTodoRequirementReviewParams {
            id: foreign.id,
            items: vec![requirement("要点", VerdictInput::Met)],
        }))
        .await;
    assert!(error.is_err());
    assert!(
        f.client
            .list_requirement_reviews(foreign.id)
            .await
            .unwrap()
            .is_empty()
    );
}
