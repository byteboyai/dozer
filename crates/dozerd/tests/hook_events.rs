//! P1e hook 事件通路端到端：HookEvent 入站 → attach 流收 AgentEvent →
//! ListSessions 可见最新态；未知会话丢弃不报错。

use dozer_core::protocol::{AgentState, Reply, Request, decode_line, encode_line};
use dozerd::registry::SessionRegistry;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

async fn send_req(sock: &std::path::Path, req: &Request) -> Reply {
    let stream = UnixStream::connect(sock).await.expect("connect");
    let (r, mut w) = stream.into_split();
    w.write_all(encode_line(req).as_bytes())
        .await
        .expect("send");
    let mut lines = BufReader::new(r).lines();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .expect("reply within 5s")
        .expect("io ok")
        .expect("stream open");
    decode_line(&line).expect("valid reply")
}

async fn list_state(sock: &std::path::Path) -> AgentState {
    match send_req(sock, &Request::ListSessions).await {
        Reply::Sessions { sessions } => sessions[0].agent_state,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn hook_event_reaches_attached_client_and_list() {
    let sock = std::env::temp_dir().join(format!("dozerd-hook-{}.sock", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    tokio::spawn({
        let sock = sock.clone();
        let registry = registry.clone();
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects: test_projects(),
                    bookmarks: test_bookmarks(),
                    code_health: test_code_health(),
                    transcripts: test_transcripts(),
                    session_summaries: test_session_summaries(),
                    summary_jobs: test_summary_jobs(),
                    backfill_registry: test_backfill_registry(),
                    todos: test_todos(),
                    executions: test_executions(),
                    categories: test_categories(),
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let created = match send_req(
        &sock,
        &Request::CreateSession {
            name: "t".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 5".into()],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            project_id: 1,
            agent: dozer_core::protocol::AgentKind::Unknown,
        },
    )
    .await
    {
        Reply::Created { session } => session,
        other => panic!("{other:?}"),
    };

    // 连接 A：attach 并持流
    let stream = UnixStream::connect(&sock).await.expect("connect");
    let (r, mut w) = stream.into_split();
    w.write_all(
        encode_line(&Request::Attach {
            session_id: created.id.clone(),
            from_offset: 0,
        })
        .as_bytes(),
    )
    .await
    .expect("send attach");
    let mut lines = BufReader::new(r).lines();
    let _attached = lines.next_line().await.expect("io").expect("open");

    // 连接 B：hook 事件
    match send_req(
        &sock,
        &Request::HookEvent {
            session_id: created.id.clone(),
            agent: dozer_core::protocol::AgentKind::Codebuddy,
            event: "Stop".into(),
            ts_ms: 7,
            data: serde_json::Value::Null,
        },
    )
    .await
    {
        Reply::Ok => {}
        other => panic!("{other:?}"),
    }

    // A 在 PTY 噪音里等到 AgentEvent
    loop {
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("AgentEvent within 5s")
            .expect("io ok")
            .expect("stream open");
        if let Ok(Reply::AgentEvent {
            agent,
            state,
            event,
            ..
        }) = decode_line::<Reply>(&line)
        {
            assert_eq!(agent, dozer_core::protocol::AgentKind::Codebuddy);
            assert_eq!(state, AgentState::TurnEnded);
            assert_eq!(event, "Stop");
            break;
        }
    }

    match send_req(&sock, &Request::ListSessions).await {
        Reply::Sessions { sessions } => {
            assert_eq!(sessions[0].agent_state, AgentState::TurnEnded);
            assert_eq!(
                sessions[0].agent,
                dozer_core::protocol::AgentKind::Codebuddy
            );
        }
        other => panic!("{other:?}"),
    }

    // 未知会话：Ok 不报错
    match send_req(
        &sock,
        &Request::HookEvent {
            session_id: "ghost".into(),
            agent: dozer_core::protocol::AgentKind::Claude,
            event: "Stop".into(),
            ts_ms: 8,
            data: serde_json::Value::Null,
        },
    )
    .await
    {
        Reply::Ok => {}
        other => panic!("{other:?}"),
    }
}

/// 每次调用建独立临时库的项目存储（测试用；P1g serve 需要）。
fn test_projects() -> std::sync::Arc<dozerd::projects::ProjectStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap())
}

/// 每次调用建独立临时库的收藏夹存储（测试用；serve 需要）。
fn test_bookmarks() -> std::sync::Arc<dozerd::bookmarks::BookmarkStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap())
}

/// 每次调用建独立临时库的代码健康度存储（测试用；serve 需要）。
fn test_code_health() -> std::sync::Arc<dozerd::code_health::CodeHealthStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap())
}

/// 每次调用建独立临时库的对话/用量摄取存储（测试用；serve 需要）。
fn test_transcripts() -> std::sync::Arc<dozerd::transcripts::TranscriptStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap())
}

/// 每次调用建独立临时库的会话总结存储（测试用；serve 需要）。
fn test_session_summaries() -> std::sync::Arc<dozerd::session_summary::SessionSummaryStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::session_summary::SessionSummaryStore::open(&db).unwrap())
}

/// 无状态的补总结内存登记表（测试用；serve 需要）。
fn test_backfill_registry() -> std::sync::Arc<dozerd::session_summary_backfill::BackfillRegistry> {
    std::sync::Arc::new(dozerd::session_summary_backfill::BackfillRegistry::new())
}

/// 规范总结任务存储（测试用；serve 需要）。
fn test_summary_jobs() -> std::sync::Arc<dozerd::summary_jobs::SummaryJobStore> {
    let db = std::env::temp_dir().join(format!("dozerd-sumjob-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap())
}

/// 每次调用建独立临时库的 Todo 存储（测试用；serve 需要）。
fn test_todos() -> std::sync::Arc<dozerd::todo::TodoStore> {
    let db = std::env::temp_dir().join(format!("dozerd-test-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::todo::TodoStore::new(&db).unwrap())
}

fn test_executions() -> std::sync::Arc<dozerd::task_execution::TaskExecutionStore> {
    let db = std::env::temp_dir().join(format!("dozerd-exec-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::task_execution::TaskExecutionStore::open(&db).unwrap())
}

/// 每次调用建独立临时库的分类存储（测试用；serve 需要）。
fn test_categories() -> std::sync::Arc<dozerd::todo_category::CategoryStore> {
    let db = std::env::temp_dir().join(format!("dozerd-cat-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap())
}

fn test_memories() -> std::sync::Arc<dozerd::memory::MemoryStore> {
    let db = std::env::temp_dir().join(format!("dozerd-mem-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::memory::MemoryStore::new(&db).unwrap())
}

fn test_file_edit_history() -> std::sync::Arc<dozerd::file_edit_history::FileEditHistoryStore> {
    let db = std::env::temp_dir().join(format!("dozerd-feh-{}.db", uuid::Uuid::new_v4()));
    std::sync::Arc::new(dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap())
}

fn test_group_service() -> std::sync::Arc<dozerd::group_service::GroupService> {
    dozerd::group_service::GroupService::for_tests()
}

#[tokio::test]
async fn project_open_and_list_roundtrip() {
    let sock = std::env::temp_dir().join(format!("dozerd-proj-{}.sock", uuid::Uuid::new_v4()));
    let db = std::env::temp_dir().join(format!("dozerd-proj-{}.db", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    let projects = Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap());
    let bookmarks = Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap());
    let code_health = Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap());
    let transcripts = Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap());
    let session_summaries =
        Arc::new(dozerd::session_summary::SessionSummaryStore::open(&db).unwrap());
    let backfill_registry = test_backfill_registry();
    let todos = test_todos();
    let executions = test_executions();
    let categories = test_categories();
    tokio::spawn({
        let (
            sock,
            registry,
            projects,
            bookmarks,
            code_health,
            transcripts,
            session_summaries,
            backfill_registry,
            todos,
            executions,
            categories,
        ) = (
            sock.clone(),
            registry.clone(),
            projects.clone(),
            bookmarks.clone(),
            code_health.clone(),
            transcripts.clone(),
            session_summaries.clone(),
            backfill_registry.clone(),
            todos.clone(),
            executions.clone(),
            categories.clone(),
        );
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects,
                    bookmarks,
                    code_health,
                    transcripts,
                    session_summaries,
                    summary_jobs: test_summary_jobs(),
                    backfill_registry,
                    todos,
                    executions,
                    categories,
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let opened = match send_req(
        &sock,
        &Request::OpenProject {
            path: "/repo/z".into(),
        },
    )
    .await
    {
        Reply::Project { project: Some(p) } => p,
        other => panic!("{other:?}"),
    };
    assert_eq!(opened.name, "z");
    match send_req(&sock, &Request::ListProjects).await {
        Reply::Projects { projects } => assert_eq!(projects.len(), 1),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn record_and_get_session_summary_roundtrip() {
    let sock = std::env::temp_dir().join(format!("dzsum-{}.sock", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    let projects = test_projects();
    let bookmarks = test_bookmarks();
    let code_health = test_code_health();
    let transcripts = test_transcripts();
    let session_summaries = test_session_summaries();
    let backfill_registry = test_backfill_registry();
    let todos = test_todos();
    let executions = test_executions();
    let categories = test_categories();
    tokio::spawn({
        let sock = sock.clone();
        let registry = registry.clone();
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects,
                    bookmarks,
                    code_health,
                    transcripts,
                    session_summaries,
                    summary_jobs: test_summary_jobs(),
                    backfill_registry,
                    todos,
                    executions,
                    categories,
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let s = registry
        .create(dozerd::session::SessionSpec {
            name: "测试".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 5".into()],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            project_id: 1,
        })
        .unwrap();
    let id = s.id().to_string();

    match send_req(
        &sock,
        &Request::GetSessionSummary {
            session_id: id.clone(),
        },
    )
    .await
    {
        Reply::SessionSummary { summary: None } => {}
        other => panic!("意外应答: {other:?}"),
    }

    match send_req(
        &sock,
        &Request::RecordSessionSummary {
            session_id: id.clone(),
            title: "标题".into(),
            summary: "摘要".into(),
        },
    )
    .await
    {
        Reply::Ok => {}
        other => panic!("意外应答: {other:?}"),
    }

    match send_req(
        &sock,
        &Request::GetSessionSummary {
            session_id: id.clone(),
        },
    )
    .await
    {
        Reply::SessionSummary { summary: Some(p) } => {
            assert_eq!(p.title, "标题");
            assert_eq!(p.summary, "摘要");
            assert_eq!(p.status, dozer_core::protocol::SummaryStatus::AiGenerated);
        }
        other => panic!("意外应答: {other:?}"),
    }
    let _ = s.kill();
}

#[tokio::test]
async fn close_with_summary_kills_session_after_ai_summary_recorded() {
    let sock = std::env::temp_dir().join(format!("dzsum-{}.sock", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    let projects = test_projects();
    let bookmarks = test_bookmarks();
    let code_health = test_code_health();
    let transcripts = test_transcripts();
    let session_summaries = test_session_summaries();
    let backfill_registry = test_backfill_registry();
    let todos = test_todos();
    let executions = test_executions();
    let categories = test_categories();
    tokio::spawn({
        let sock = sock.clone();
        let registry = registry.clone();
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects,
                    bookmarks,
                    code_health,
                    transcripts,
                    session_summaries,
                    summary_jobs: test_summary_jobs(),
                    backfill_registry,
                    todos,
                    executions,
                    categories,
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let s = registry
        .create(dozerd::session::SessionSpec {
            name: "测试".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "cat".into()],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            project_id: 1,
        })
        .unwrap();
    let id = s.id().to_string();

    match send_req(
        &sock,
        &Request::CloseWithSummary {
            session_id: id.clone(),
        },
    )
    .await
    {
        Reply::Ok => {}
        other => panic!("意外应答: {other:?}"),
    }

    // agent 抢在超时前交回总结:轮询间隔是生产值 2 秒,测试里直接用真实
    // submit 触发,不等超时分支。
    match send_req(
        &sock,
        &Request::RecordSessionSummary {
            session_id: id.clone(),
            title: "标题".into(),
            summary: "摘要".into(),
        },
    )
    .await
    {
        Reply::Ok => {}
        other => panic!("意外应答: {other:?}"),
    }

    // 后台任务下一次 2 秒轮询会看到已落库的总结并 kill;给够时间等它跑完。
    tokio::time::sleep(Duration::from_secs(3)).await;
    match send_req(
        &sock,
        &Request::GetSessionSummary {
            session_id: id.clone(),
        },
    )
    .await
    {
        Reply::SessionSummary { summary: Some(p) } => assert_eq!(p.title, "标题"),
        other => panic!("意外应答: {other:?}"),
    }
}

#[tokio::test]
async fn list_conversations_with_summaries_joins_correctly() {
    // 会话列表面板定位 transcript 用的是 `home_dir()(=$HOME)/.claude/...`。
    // 把 $HOME 指到一个临时目录,让摄取的 transcript 落在真实查询路径下,
    // 测试结束后由 TempDir 自动清理(不污染真实家目录)。
    let home = tempfile::tempdir().unwrap();
    // SAFETY: 测试用临时 HOME,daemon 在进程内 tokio::spawn 跑,读取的是
    // set 之后的 HOME;本测试二进制里没有任何其他测试依赖 $HOME。
    unsafe { std::env::set_var("HOME", home.path()) };

    let sock = std::env::temp_dir().join(format!("dozerd-join-{}.sock", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    let transcripts = test_transcripts();
    let session_summaries = test_session_summaries();
    let backfill_registry = test_backfill_registry();
    let todos = test_todos();
    let executions = test_executions();
    let categories = test_categories();
    tokio::spawn({
        let sock = sock.clone();
        let registry = registry.clone();
        let transcripts = transcripts.clone();
        let session_summaries = session_summaries.clone();
        let backfill_registry = backfill_registry.clone();
        let todos = todos.clone();
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects: test_projects(),
                    bookmarks: test_bookmarks(),
                    code_health: test_code_health(),
                    transcripts,
                    session_summaries,
                    summary_jobs: test_summary_jobs(),
                    backfill_registry,
                    todos,
                    executions,
                    categories,
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // 造一个真实摄取的 conversation(c1)+一个匹配的 session_summaries 行,
    // 另一个 conversation(c2)不给总结,验证降级为 None。transcript 放在
    // `home/.claude/projects/-x`(cwd `/x` 的 `project_key` 是 `-x`)。
    let claude_dir = home.path().join(".claude").join("projects").join("-x");
    std::fs::create_dir_all(&claude_dir).unwrap();
    std::fs::write(
        claude_dir.join("c1.jsonl"),
        "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"c1 内容\"}}\n",
    )
    .unwrap();
    std::fs::write(
        claude_dir.join("c2.jsonl"),
        "{\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"role\":\"user\",\"content\":\"c2 内容\"}}\n",
    )
    .unwrap();
    transcripts
        .ingest_session(
            dozer_core::protocol::AgentKind::Claude,
            &claude_dir.join("c1.jsonl"),
        )
        .unwrap();
    transcripts
        .ingest_session(
            dozer_core::protocol::AgentKind::Claude,
            &claude_dir.join("c2.jsonl"),
        )
        .unwrap();
    session_summaries
        .record(&dozer_core::protocol::SessionSummaryPayload {
            session_id: "s1".into(),
            agent_kind: dozer_core::protocol::AgentKind::Claude,
            conversation_id: Some("c1".into()),
            title: "c1 的总结标题".into(),
            summary: "c1 的总结全文".into(),
            status: dozer_core::protocol::SummaryStatus::AiGenerated,
            created_ts_ms: 1,
            task_id: None,
        })
        .unwrap();

    // cwd `/x` 经 `project_key` 映射为目录 `-x`,正好对上上面的 claude_dir。
    let cwd = "/x";
    let rows = match send_req(
        &sock,
        &Request::ListConversationsWithSummaries {
            cwd: cwd.into(),
            agent: None,
            limit: 50,
            offset: 0,
        },
    )
    .await
    {
        Reply::ConversationsWithSummaries { rows } => rows,
        other => panic!("意外应答: {other:?}"),
    };

    assert_eq!(rows.len(), 2);
    let c1 = rows
        .iter()
        .find(|(c, _)| c.conversation_id == "c1")
        .unwrap();
    assert_eq!(c1.1.as_ref().unwrap().title, "c1 的总结标题");
    let c2 = rows
        .iter()
        .find(|(c, _)| c.conversation_id == "c2")
        .unwrap();
    assert!(c2.1.is_none());
}

/// Aider launcher 风格的事件序列：SessionStart→Idle、UserPromptSubmit→Running、
/// Stop→TurnEnded、SessionEnd→Idle，全程不产生 AwaitingInput（Aider 没有公开
/// 的"等待批准"事件，见 spec D6）。
#[tokio::test]
async fn aider_hook_sequence_drives_state_machine() {
    let sock = std::env::temp_dir().join(format!("dozerd-aider-{}.sock", uuid::Uuid::new_v4()));
    let registry = Arc::new(SessionRegistry::new());
    tokio::spawn({
        let sock = sock.clone();
        let registry = registry.clone();
        let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
        async move {
            dozerd::server::serve(
                &sock,
                ide_lock_dir.path().to_path_buf(),
                dozerd::server::Stores {
                    registry,
                    projects: test_projects(),
                    bookmarks: test_bookmarks(),
                    code_health: test_code_health(),
                    transcripts: test_transcripts(),
                    session_summaries: test_session_summaries(),
                    summary_jobs: test_summary_jobs(),
                    backfill_registry: test_backfill_registry(),
                    todos: test_todos(),
                    executions: test_executions(),
                    categories: test_categories(),
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let created = match send_req(
        &sock,
        &Request::CreateSession {
            name: "aider".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 5".into()],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            project_id: 1,
            agent: dozer_core::protocol::AgentKind::Unknown,
        },
    )
    .await
    {
        Reply::Created { session } => session,
        other => panic!("{other:?}"),
    };
    let id = created.id.clone();
    let aider = dozer_core::protocol::AgentKind::Aider;

    let hook = |event: &str| Request::HookEvent {
        session_id: id.clone(),
        agent: aider,
        event: event.to_string(),
        ts_ms: 1,
        data: serde_json::Value::Null,
    };

    assert!(matches!(
        send_req(&sock, &hook("SessionStart")).await,
        Reply::Ok
    ));
    assert_eq!(list_state(&sock).await, AgentState::Idle);

    assert!(matches!(
        send_req(&sock, &hook("UserPromptSubmit")).await,
        Reply::Ok
    ));
    assert_eq!(list_state(&sock).await, AgentState::Running);
    assert_ne!(AgentState::Running, AgentState::AwaitingInput);

    assert!(matches!(send_req(&sock, &hook("Stop")).await, Reply::Ok));
    assert_eq!(list_state(&sock).await, AgentState::TurnEnded);

    // 迟到/重复 Stop 幂等(仍 TurnEnded,不 panic)。
    assert!(matches!(send_req(&sock, &hook("Stop")).await, Reply::Ok));
    assert_eq!(list_state(&sock).await, AgentState::TurnEnded);

    // SessionEnd 最终覆盖 TurnEnded → Idle。
    assert!(matches!(
        send_req(&sock, &hook("SessionEnd")).await,
        Reply::Ok
    ));
    assert_eq!(list_state(&sock).await, AgentState::Idle);
}

#[tokio::test]
async fn hook_post_tool_use_mirrors_a_claude_memory_file() {
    use dozer_core::protocol::{AgentKind, MemorySource, ReviewState};

    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let memory_dir = dozer_core::agent_paths::claude_project_dir_in(&home, &root).join("memory");
    std::fs::create_dir_all(&memory_dir).unwrap();

    let sock = std::env::temp_dir().join(format!("dzmir-{}.sock", uuid::Uuid::new_v4()));
    tokio::spawn({
        let sock = sock.clone();
        let home = home.clone();
        let ide_lock_dir = tmp.path().join("ide");
        async move {
            dozerd::server::serve_with_home(
                &sock,
                ide_lock_dir,
                dozerd::server::Stores {
                    registry: Arc::new(SessionRegistry::new()),
                    projects: test_projects(),
                    bookmarks: test_bookmarks(),
                    code_health: test_code_health(),
                    transcripts: test_transcripts(),
                    session_summaries: test_session_summaries(),
                    summary_jobs: test_summary_jobs(),
                    backfill_registry: test_backfill_registry(),
                    todos: test_todos(),
                    executions: test_executions(),
                    categories: test_categories(),
                    memories: test_memories(),
                    file_edit_history: test_file_edit_history(),
                    groups: test_group_service(),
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
                home,
            )
            .await
        }
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let project = match send_req(
        &sock,
        &Request::OpenProject {
            path: root.to_string_lossy().into_owned(),
        },
    )
    .await
    {
        Reply::Project { project: Some(p) } => p,
        other => panic!("{other:?}"),
    };
    let session = match send_req(
        &sock,
        &Request::CreateSession {
            name: "t".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 5".into()],
            cwd: root.to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            project_id: project.id,
            agent: AgentKind::Unknown,
        },
    )
    .await
    {
        Reply::Created { session } => session,
        other => panic!("{other:?}"),
    };

    // 别的项目的记忆目录:即使 agent 上报的 transcript_path 指着它也不同步。
    let other = dozer_core::agent_paths::claude_project_dir_in(&home, &tmp.path().join("other"));
    std::fs::create_dir_all(other.join("memory")).unwrap();
    std::fs::write(other.join("s.jsonl"), "").unwrap();
    std::fs::write(other.join("memory/foreign.md"), "foreign").unwrap();
    let reply = send_req(
        &sock,
        &Request::HookEvent {
            session_id: session.id.clone(),
            agent: AgentKind::Claude,
            event: "PostToolUse".into(),
            ts_ms: 1,
            data: serde_json::json!({
                "tool_name": "Write",
                "tool_input": {"file_path": other.join("memory/foreign.md")},
                "transcript_path": other.join("s.jsonl"),
            }),
        },
    )
    .await;
    assert_eq!(reply, Reply::Ok);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let file = memory_dir.join("ship.md");
    std::fs::write(&file, "---\nname: ship it\ntype: feedback\n---\nbody").unwrap();
    let reply = send_req(
        &sock,
        &Request::HookEvent {
            session_id: session.id.clone(),
            agent: AgentKind::Claude,
            event: "PostToolUse".into(),
            ts_ms: 1,
            data: serde_json::json!({"tool_name": "Write", "tool_input": {"file_path": file}}),
        },
    )
    .await;
    assert_eq!(reply, Reply::Ok);

    let list = Request::ListMemories {
        project_id: project.id,
        include_hidden: true,
    };
    let mut found = Vec::new();
    for _ in 0..200 {
        match send_req(&sock, &list).await {
            Reply::Memories { memories } if !memories.is_empty() => {
                found = memories;
                break;
            }
            Reply::Memories { .. } => tokio::time::sleep(Duration::from_millis(20)).await,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "ship it");
    assert_eq!(found[0].review_state, ReviewState::Pending);
    assert_eq!(found[0].source, MemorySource::Mirror);

    // 开工简报:本会话的项目有内容;不存在的会话回空串。未审的同步条目不出现。
    let briefing = |session_id: String| Request::SessionBriefing { session_id };
    match send_req(&sock, &briefing(session.id.clone())).await {
        Reply::SessionBriefing { text } => {
            assert!(text.contains("list_todos"), "{text}");
            assert!(!text.contains("ship it"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        send_req(&sock, &briefing("nope".into())).await,
        Reply::SessionBriefing {
            text: String::new()
        }
    );

    // 存量导入走同一个目录:刚同步过的计为 skipped,新文件计为 imported。
    std::fs::write(memory_dir.join("old.md"), "old note").unwrap();
    let reply = send_req(
        &sock,
        &Request::ImportAgentMemories {
            project_id: project.id,
        },
    )
    .await;
    assert_eq!(
        reply,
        Reply::MemoryImport {
            imported: 1,
            updated: 0,
            skipped: 1
        }
    );
    let unknown = send_req(&sock, &Request::ImportAgentMemories { project_id: 9999 }).await;
    assert!(matches!(unknown, Reply::Error { .. }), "{unknown:?}");
}
