//! 共享记忆请求在 socket 上的可见性与失败语义。

use dozer_core::protocol::{AgentKind, Reply, Request, ReviewAction, decode_line, encode_line};
use dozerd::memory::{MemoryStore, MirrorWrite};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

struct Daemon {
    dir: tempfile::TempDir,
    sock: PathBuf,
    memories: Arc<MemoryStore>,
}

impl Daemon {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let db = dir.path().join("d.db");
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
                dozerd::locale_settings::LocaleSettingsStore::open(&dir.path().join("locale.json"))
                    .unwrap(),
            ),
        };

        let (s, ide) = (sock.clone(), dir.path().join("ide"));
        tokio::spawn(async move {
            dozerd::server::serve(&s, ide, stores, dozerd::task_poller::new_in_flight(), true).await
        });
        for _ in 0..500 {
            if UnixStream::connect(&sock).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Self {
            dir,
            sock,
            memories,
        }
    }

    async fn raw(&self, line: &str) -> String {
        let (r, mut w) = UnixStream::connect(&self.sock).await.unwrap().into_split();
        w.write_all(format!("{}\n", line.trim_end()).as_bytes())
            .await
            .unwrap();
        let mut lines = BufReader::new(r).lines();
        tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("5 秒内应答")
            .unwrap()
            .expect("连接未断")
    }

    async fn send(&self, request: &Request) -> Reply {
        decode_line(&self.raw(&encode_line(request)).await).unwrap()
    }

    fn sync(&self, body: &str) {
        self.memories
            .mirror(MirrorWrite {
                project_id: 1,
                agent: "claude",
                source_path: "/m/a.md",
                title: "synced",
                kind: "project",
                description: "d",
                body,
            })
            .unwrap();
    }

    fn break_table(&self, table: &str) {
        rusqlite::Connection::open(self.dir.path().join("d.db"))
            .unwrap()
            .execute_batch(&format!("DROP TABLE {table}"))
            .unwrap();
    }

    async fn briefing(&self) -> String {
        let created = self
            .send(&Request::CreateSession {
                name: "t".into(),
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "sleep 5".into()],
                cwd: "/tmp".into(),
                cols: 80,
                rows: 24,
                project_id: 1,
                agent: AgentKind::Unknown,
            })
            .await;
        let Reply::Created { session } = created else {
            panic!("{created:?}")
        };
        match self
            .send(&Request::SessionBriefing {
                session_id: session.id,
            })
            .await
        {
            Reply::SessionBriefing { text } => text,
            other => panic!("{other:?}"),
        }
    }
}

/// 升级前就在跑的 `dozer-mcp` 不带 `include_hidden`,也不会自己过滤。
#[tokio::test]
async fn frames_without_include_hidden_never_reveal_unreviewed_content() {
    let d = Daemon::start().await;
    d.sync("secret v1");
    let id = d.memories.list(1).unwrap()[0].id;
    let list = r#"{"type":"list_memories","project_id":1}"#;
    let get = |id: i64| format!(r#"{{"type":"get_memory","project_id":1,"id":{id}}}"#);

    let listed = d.raw(list).await;
    assert!(!listed.contains("synced"), "{listed}");
    let hidden = d.raw(&get(id)).await;
    let missing = d.raw(&get(9999)).await;
    assert_eq!(hidden, missing.replace("9999", &id.to_string()));

    // 带上字段的是人的界面:看得到全部。
    let all = Request::ListMemories {
        project_id: 1,
        include_hidden: true,
    };
    assert!(d.raw(&encode_line(&all)).await.contains("synced"));
    let full = Request::GetMemory {
        project_id: 1,
        id,
        include_hidden: true,
    };
    assert!(d.raw(&encode_line(&full)).await.contains("secret v1"));

    // 人改写并确认之后又来了修订:旧客户端只拿到确认过的内容和历史元数据。
    let write = |ms: u64| Request::WriteMemory {
        project_id: 1,
        title: "synced".into(),
        kind: "project".into(),
        description: "d".into(),
        body: "public".into(),
        actor: "user".into(),
        expected_ms: Some(ms),
    };
    let seen = d.memories.get(1, id).unwrap().version_ms();
    let stale = d.send(&write(seen + 1)).await;
    assert!(
        matches!(&stale, Reply::Error { message } if message.contains("请重新加载")),
        "{stale:?}"
    );
    let Reply::MemoryDetail { detail } = d.send(&write(seen)).await else {
        panic!("应写入")
    };
    d.memories
        .review(1, id, ReviewAction::Confirm, detail.version_ms())
        .unwrap();
    d.sync("secret v2");
    let got = d.raw(&get(id)).await;
    assert!(got.contains("public") && got.contains("proposed"), "{got}");
    assert!(!got.contains("secret"), "{got}");
    assert!(d.raw(list).await.contains("synced"));
}

#[tokio::test]
async fn briefing_does_not_report_unreadable_stores_as_empty() {
    let d = Daemon::start().await;
    assert!(d.briefing().await.contains("当前未完成 0 条"));
    d.break_table("todos");
    let text = d.briefing().await;
    assert!(!text.contains("当前未完成"), "{text}");
    assert!(!text.contains("读取失败"), "{text}");
    d.break_table("memories");
    let text = d.briefing().await;
    assert!(text.contains("[记忆索引]读取失败"), "{text}");
}
