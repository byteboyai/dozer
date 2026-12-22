use dozer_client::{Client, NewSession};
use dozer_core::protocol::ReviewAction;
use dozer_mcp::McpFeatures;
use dozer_mcp::server::{DozerMcpServer, GetMemoryParams, NoParams, WriteMemoryParams};
use dozer_store_project::{MemoryStore, MirrorWrite};
use rmcp::ServerHandler;
use rmcp::handler::server::wrapper::Parameters;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-mem-{}.sock", &id.to_string()[..8]))
}

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn start_daemon() -> (std::path::PathBuf, CleanupGuard, Arc<MemoryStore>) {
    let sock = temp_sock();
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-mem-{}.db", uuid::Uuid::new_v4()));
    let memories = Arc::new(MemoryStore::new(&db).unwrap());
    let stores = dozerd::server::Stores {
        registry: Arc::new(dozerd::registry::SessionRegistry::new()),
        projects: Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap()),
        bookmarks: Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap()),
        code_health: Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap()),
        transcripts: Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap()),
        session_summaries: Arc::new(
            dozerd::session_summary::SessionSummaryStore::open(&db).unwrap(),
        ),
        summary_jobs: Arc::new(dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap()),
        backfill_registry: Arc::new(dozerd::session_summary_backfill::BackfillRegistry::new()),
        todos: Arc::new(dozerd::todo::TodoStore::new(&db).unwrap()),
        executions: Arc::new(dozerd::task_execution::TaskExecutionStore::open(&db).unwrap()),
        categories: Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap()),
        memories: memories.clone(),
        file_edit_history: Arc::new(
            dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap(),
        ),
        groups: dozerd::group_service::GroupService::for_tests(),
        apps: bytehost_apps::service::AppService::unavailable("test"),
        locale: std::sync::Arc::new(
            dozerd::locale_settings::LocaleSettingsStore::open(
                &std::env::temp_dir().join(format!("dz-locale-{}.json", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        ),
    };
    let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
    let s = sock.clone();
    tokio::spawn(async move {
        dozerd::server::serve(
            &s,
            ide_lock_dir.path().to_path_buf(),
            stores,
            dozerd::task_poller::new_in_flight(),
            true,
        )
        .await
    });
    // 守护进程什么时候开始监听取决于机器忙不忙:连得上才算起来了。
    for _ in 0..500 {
        if tokio::net::UnixStream::connect(&sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (sock.clone(), CleanupGuard(sock), memories)
}

/// 建一个挂到 `project_id` 上的会话,返回 `session_id`——照抄
/// `crates/dozer-mcp/tests/todo_tools.rs::session_with_project` 的既有
/// 写法:`Client::create` 的 `project_id` 参数是裸 `i64`(不是
/// `Option<i64>`),不需要真的先建一个 `ProjectStore` 里的项目记录,
/// `SessionRegistry::create` 不校验这个 id 是否真实存在。
async fn session_with_project(sock: &std::path::Path, project_id: i64) -> String {
    let client = Client::new(sock.to_path_buf());
    let session = client
        .create(&NewSession {
            name: "mem-test",
            command: "/bin/sh",
            args: &["-c".into(), "cat".into()],
            cwd: "/tmp",
            cols: 80,
            rows: 24,
            project_id,
        })
        .await
        .expect("建会话");
    session.id
}

#[tokio::test]
async fn write_then_list_then_get_roundtrip() {
    let (sock, _guard, _) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);

    let write_result = server
        .write_memory(Parameters(WriteMemoryParams {
            title: "用户偏好".into(),
            body: "喜欢简短回复".into(),
            kind: "user".into(),
            description: "沟通风格".into(),
        }))
        .await
        .expect("write_memory 应该成功");
    assert!(write_result.structured_content.is_some());

    let list_result = server
        .list_memories(Parameters(NoParams {}))
        .await
        .expect("list_memories 应该成功");
    let list_json = list_result.structured_content.expect("应有结构化结果");
    assert_eq!(list_json["memories"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["memories"][0]["title"], "用户偏好");

    let get_by_title = server
        .get_memory(Parameters(GetMemoryParams {
            title_or_id: "用户偏好".into(),
        }))
        .await
        .expect("get_memory 按标题应该成功");
    let get_json = get_by_title.structured_content.expect("应有结构化结果");
    assert_eq!(get_json["body"], "喜欢简短回复");
}

#[tokio::test]
async fn write_memory_twice_same_title_updates_not_duplicates() {
    let (sock, _guard, _) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);

    for body in ["v1", "v2"] {
        server
            .write_memory(Parameters(WriteMemoryParams {
                title: "同名记忆".into(),
                body: body.into(),
                kind: "project".into(),
                description: "".into(),
            }))
            .await
            .expect("write_memory 应该成功");
    }

    let list_result = server
        .list_memories(Parameters(NoParams {}))
        .await
        .expect("list_memories 应该成功");
    let list_json = list_result.structured_content.expect("应有结构化结果");
    assert_eq!(
        list_json["memories"].as_array().unwrap().len(),
        1,
        "同名应该是更新不是新增"
    );
}

#[tokio::test]
async fn tools_error_when_session_id_unresolvable() {
    // `Client::create` 的 `project_id` 是裸 `i64`,没有"建会话但不挂项目"
    // 这条路径可走(`SessionInfo.project_id: Option<i64>` 里的 `None` 只
    // 对应迁移期孤儿会话,见 `protocol.rs` 该字段文档,不是本 API 能构造
    // 的状态)。改用一个从未创建过的 `session_id`,命中
    // `resolve_project_and_agent` 里 `.find(|s| s.id == self.session_id)`
    // 返回 `None` 的分支,同样能验证"解析失败时三个工具都报错、不 panic"
    // 这条 Review Focus。
    let (sock, _guard, _) = start_daemon().await;
    let server = DozerMcpServer::new(Client::new(sock), "does-not-exist".into());

    let err = server
        .list_memories(Parameters(NoParams {}))
        .await
        .expect_err("session_id 不存在时 list_memories 应该报错");
    assert!(format!("{err}").contains("不存在于 dozerd"));

    let err = server
        .write_memory(Parameters(WriteMemoryParams {
            title: "x".into(),
            body: "y".into(),
            kind: "project".into(),
            description: "".into(),
        }))
        .await
        .expect_err("session_id 不存在时 write_memory 应该报错");
    assert!(format!("{err}").contains("不存在于 dozerd"));

    let err = server
        .get_memory(Parameters(GetMemoryParams {
            title_or_id: "x".into(),
        }))
        .await
        .expect_err("session_id 不存在时 get_memory 应该报错");
    assert!(format!("{err}").contains("不存在于 dozerd"));
}

async fn write(server: &DozerMcpServer, title: &str, body: &str) -> Value {
    server
        .write_memory(Parameters(WriteMemoryParams {
            title: title.into(),
            body: body.into(),
            kind: "project".into(),
            description: "摘要".into(),
        }))
        .await
        .expect("write_memory 应该成功")
        .structured_content
        .expect("应有结构化结果")
}

async fn list(server: &DozerMcpServer) -> Value {
    server
        .list_memories(Parameters(NoParams {}))
        .await
        .expect("list_memories 应该成功")
        .structured_content
        .expect("应有结构化结果")
}

async fn get(server: &DozerMcpServer, title_or_id: &str) -> Result<Value, String> {
    server
        .get_memory(Parameters(GetMemoryParams {
            title_or_id: title_or_id.into(),
        }))
        .await
        .map(|r| r.structured_content.expect("应有结构化结果"))
        .map_err(|e| format!("{e:?}"))
}

#[tokio::test]
async fn mirrored_pending_memory_is_hidden_from_list_and_get() {
    let (sock, _guard, memories) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);
    memories
        .mirror(MirrorWrite {
            project_id: 1,
            agent: "claude",
            source_path: "/m/secret.md",
            title: "同步来的",
            kind: "project",
            description: "摘要",
            body: "未经确认的同步正文",
        })
        .unwrap();
    let info = memories.list(1).unwrap().remove(0);

    assert_eq!(list(&server).await["memories"], serde_json::json!([]));

    let by_title = get(&server, "同步来的").await.unwrap_err();
    let unknown_title = get(&server, "不存在的").await.unwrap_err();
    assert_eq!(by_title, unknown_title.replace("不存在的", "同步来的"));

    let by_id = get(&server, &info.id.to_string()).await.unwrap_err();
    let unknown_id = get(&server, "999999").await.unwrap_err();
    assert_eq!(by_id, unknown_id.replace("999999", &info.id.to_string()));

    // 人驳回的条目同样不可见;确认后才可读,并带上状态。
    memories
        .review(1, info.id, ReviewAction::Reject, info.updated_ms)
        .unwrap();
    assert_eq!(list(&server).await["memories"], serde_json::json!([]));
    assert_eq!(get(&server, &info.id.to_string()).await.unwrap_err(), by_id);

    memories
        .review(1, info.id, ReviewAction::Confirm, info.updated_ms)
        .unwrap();
    assert_eq!(
        list(&server).await["memories"][0]["review_state"],
        "confirmed"
    );
    let detail = get(&server, "同步来的").await.unwrap();
    assert_eq!(detail["review_state"], "confirmed");
    assert_eq!(detail["body"], "未经确认的同步正文");
}

#[tokio::test]
async fn write_over_confirmed_reports_revision() {
    const NOTE: &str = "该条目已确认,本次修改作为修订提交,待用户确认";
    let (sock, _guard, memories) = start_daemon().await;
    let session_id = session_with_project(&sock, 1).await;
    let server = DozerMcpServer::new(Client::new(sock), session_id);

    let first = write(&server, "做法", "原正文").await;
    assert_eq!(first["review_state"], "pending");
    assert!(first.get("note").is_none());
    assert_eq!(
        list(&server).await["memories"][0]["review_state"],
        "pending"
    );
    assert!(
        write(&server, "做法", "原正文二版")
            .await
            .get("note")
            .is_none(),
        "改待审条目不算修订"
    );

    let info = memories.list(1).unwrap().remove(0);
    memories
        .review(1, info.id, ReviewAction::Confirm, info.updated_ms)
        .unwrap();

    let proposed = write(&server, "做法", "待审新正文").await;
    assert_eq!(proposed["review_state"], "confirmed");
    assert_eq!(proposed["note"], NOTE);
    assert_eq!(write(&server, "做法", "待审新正文").await["note"], NOTE);

    let detail = get(&server, "做法").await.unwrap();
    assert_eq!(detail["body"], "原正文二版");
    for value in [&detail, &list(&server).await, &proposed] {
        assert!(!value.to_string().contains("待审新正文"), "{value}");
    }

    // 写回与现正文相同的内容:没有产生修订,即便旧修订还挂着。
    assert!(
        write(&server, "做法", "原正文二版")
            .await
            .get("note")
            .is_none()
    );
}

#[tokio::test]
async fn initialize_ships_memory_playbook() {
    let client = Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock"));
    let instructions = |features| {
        DozerMcpServer::with_options(client.clone(), None, features, "t".into())
            .get_info()
            .instructions
            .unwrap_or_default()
    };
    let playbook = dozer_mcp::instructions::MEMORY_PLAYBOOK;
    assert!(instructions(McpFeatures::all()).contains(playbook));
    let without = McpFeatures {
        memory: false,
        ..McpFeatures::all()
    };
    assert!(!instructions(without).contains(playbook));
}
