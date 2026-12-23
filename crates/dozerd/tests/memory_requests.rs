//! 共享记忆请求在 socket 上的可见性与失败语义。

use dozer_core::protocol::{
    AgentKind, MemoryDetail, ProjectRule, Reply, Request, ReviewAction, ReviewState, RuleDrift,
    RuleFileChange, RuleResolution, decode_line, encode_line,
};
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
        tokio::time::timeout(Duration::from_secs(20), lines.next_line())
            .await
            .expect("20 秒内应答")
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

// ---- 项目规则 ----

const RULES: &str = "docs/dozer-rules.md";

/// 一个带真实目录的项目。
struct Project {
    d: Daemon,
    root: PathBuf,
    id: i64,
}

impl Project {
    async fn start() -> Self {
        let d = Daemon::start().await;
        let root = d.dir.path().join("proj");
        std::fs::create_dir(&root).unwrap();
        let path = root.to_str().unwrap().to_string();
        let Reply::Project { project: Some(p) } = d.send(&Request::OpenProject { path }).await
        else {
            panic!("应打开项目")
        };
        Self { d, root, id: p.id }
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap()
    }

    fn put(&self, rel: &str, text: &str) {
        std::fs::write(self.root.join(rel), text).unwrap();
    }

    /// 在规则文件里做一次手工替换。
    fn hand_edit(&self, from: &str, to: &str) {
        let text = self.read(RULES);
        assert!(text.contains(from), "{text}");
        self.put(RULES, &text.replace(from, to));
    }

    /// 三个文件的现状;不存在为 `None`。
    fn files(&self) -> Vec<Option<String>> {
        [RULES, "CLAUDE.md", "AGENTS.md"]
            .map(|rel| std::fs::read_to_string(self.root.join(rel)).ok())
            .into()
    }

    fn entry(&self, id: i64) -> MemoryDetail {
        self.d.memories.get(self.id, id).unwrap()
    }

    async fn write(
        &self,
        title: &str,
        body: &str,
        actor: &str,
        ms: Option<u64>,
    ) -> Result<MemoryDetail, String> {
        self.detail(Request::WriteMemory {
            project_id: self.id,
            title: title.into(),
            kind: "project".into(),
            description: "d".into(),
            body: body.into(),
            actor: actor.into(),
            expected_ms: ms,
        })
        .await
    }

    async fn detail(&self, request: Request) -> Result<MemoryDetail, String> {
        match self.d.send(&request).await {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(message),
            other => panic!("{other:?}"),
        }
    }

    async fn promote(
        &self,
        seen: &MemoryDetail,
        title: &str,
        body: &str,
    ) -> Result<MemoryDetail, String> {
        self.detail(Request::PromoteMemory {
            project_id: self.id,
            id: seen.id,
            expected_ms: seen.version_ms(),
            title: title.into(),
            body: body.into(),
        })
        .await
    }

    /// 新建并提升一条。
    async fn rule(&self, title: &str, body: &str) -> MemoryDetail {
        let entry = self.write(title, body, "user", None).await.unwrap();
        self.promote(&entry, title, body).await.unwrap()
    }

    async fn demote(
        &self,
        seen: &MemoryDetail,
        hash: Option<&str>,
    ) -> Result<MemoryDetail, String> {
        self.detail(Request::DemoteMemory {
            project_id: self.id,
            id: seen.id,
            expected_ms: seen.version_ms(),
            seen_hash: hash.map(Into::into),
        })
        .await
    }

    async fn resolve(
        &self,
        seen: &MemoryDetail,
        hash: Option<&str>,
        choice: RuleResolution,
    ) -> Result<MemoryDetail, String> {
        self.detail(Request::ResolveRuleDrift {
            project_id: self.id,
            id: seen.id,
            expected_ms: seen.version_ms(),
            seen_hash: hash.map(Into::into),
            choice,
        })
        .await
    }

    async fn review(
        &self,
        seen: &MemoryDetail,
        action: ReviewAction,
    ) -> Result<MemoryDetail, String> {
        self.detail(Request::ReviewMemory {
            project_id: self.id,
            id: seen.id,
            action,
            expected_ms: seen.version_ms(),
        })
        .await
    }

    async fn delete(&self, id: i64) -> Reply {
        self.d
            .send(&Request::DeleteMemory {
                project_id: self.id,
                id,
                actor: "user".into(),
                expected_ms: None,
            })
            .await
    }

    async fn rules(&self) -> Vec<ProjectRule> {
        match self
            .d
            .send(&Request::ListProjectRules {
                project_id: self.id,
            })
            .await
        {
            Reply::ProjectRules { rules } => rules,
            other => panic!("{other:?}"),
        }
    }

    async fn only_rule(&self) -> ProjectRule {
        let mut rules = self.rules().await;
        assert_eq!(rules.len(), 1, "{rules:?}");
        rules.remove(0)
    }
}

fn section(uuid: &str, title: &str, body: &str) -> String {
    dozerd::project_rules::render_section(uuid, title, body)
}

#[tokio::test]
async fn promote_writes_files_then_marks_rule() {
    let p = Project::start().await;
    let entry = p.write("发版", "旧", "user", None).await.unwrap();
    let preview = Request::PreviewRulePromotion {
        project_id: p.id,
        id: entry.id,
        title: "怎么发版".into(),
        body: "先 bump".into(),
    };
    let Reply::RulePreview { changes } = p.d.send(&preview).await else {
        panic!("应返回预览")
    };
    assert_eq!(
        changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        [RULES, "CLAUDE.md", "AGENTS.md"]
    );
    assert!(changes[0].text.contains("dozer:rule:new:begin"));
    assert_eq!(p.files(), [None, None, None], "预览不落盘");

    let rule = p.promote(&entry, "怎么发版", "先 bump").await.unwrap();
    assert_eq!(rule.review_state, ReviewState::Rule);
    assert_eq!(
        (rule.title.as_str(), rule.body.as_str()),
        ("怎么发版", "先 bump")
    );
    let listed = p.only_rule().await;
    assert_eq!(
        (listed.memory_id, listed.drift),
        (Some(entry.id), RuleDrift::None)
    );
    assert_ne!(listed.uuid, "new");
    assert_eq!(listed.file_body.as_deref(), Some("先 bump"));
    assert!(
        p.read(RULES)
            .contains(&section(&listed.uuid, "怎么发版", "先 bump"))
    );
    assert!(p.read("CLAUDE.md").contains("@docs/dozer-rules.md"));
    assert!(p.read("AGENTS.md").contains("docs/dozer-rules.md"));

    // 再提升 = 改写同一段,可以换标题,uuid 不变。
    let renamed = p.promote(&rule, "发版步骤", "新").await.unwrap();
    assert_eq!(renamed.id, entry.id);
    let again = p.only_rule().await;
    assert_eq!((again.uuid, again.drift), (listed.uuid, RuleDrift::None));
    assert_eq!(again.title, "发版步骤");
}

#[tokio::test]
async fn promote_refuses_stale_version_without_touching_files() {
    let p = Project::start().await;
    let old = p.write("t", "一", "user", None).await.unwrap();
    let new = p
        .write("t", "二", "user", Some(old.version_ms()))
        .await
        .unwrap();
    assert!(p.promote(&old, "t", "一").await.is_err());
    // 其余拒绝条件也都在写文件之前。
    p.write("占用", "x", "user", None).await.unwrap();
    assert!(p.promote(&new, "占用", "二").await.is_err());
    assert!(p.promote(&new, "t", " ").await.is_err());
    p.write("t", "修订", "claude", None).await.unwrap();
    assert!(p.promote(&p.entry(new.id), "t", "二").await.is_err());
    assert_eq!(p.files(), [None, None, None]);
    assert_eq!(p.entry(new.id).review_state, ReviewState::Confirmed);
    assert!(p.rules().await.is_empty());
}

#[tokio::test]
async fn hand_edit_shows_edited_and_blocks_edit_accept_reject_delete() {
    let p = Project::start().await;
    let rule = p.rule("t", "原文").await;
    p.hand_edit("原文", "手改");
    let listed = p.only_rule().await;
    assert_eq!(listed.drift, RuleDrift::Edited);
    assert_eq!(listed.file_body.as_deref(), Some("手改"));

    let before = p.files();
    let mut errors = vec![
        p.write("t", "人改", "user", Some(rule.version_ms()))
            .await
            .unwrap_err(),
        p.write("t", "人新建", "user", None).await.unwrap_err(),
        p.promote(&rule, "t2", "再提升").await.unwrap_err(),
    ];
    for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
        errors.push(p.review(&rule, action).await.unwrap_err());
    }
    let Reply::Error { message } = p.delete(rule.id).await else {
        panic!("应拒绝")
    };
    errors.push(message);
    p.write("t", "修订", "claude", None).await.unwrap();
    let revised = p.entry(rule.id);
    errors.push(
        p.review(&revised, ReviewAction::AcceptRevision)
            .await
            .unwrap_err(),
    );
    for e in errors {
        assert!(e.contains(RULES), "{e}");
    }
    assert_eq!(p.files(), before);
    assert_eq!(p.entry(rule.id), revised);
    assert_eq!(
        (revised.title.as_str(), revised.body.as_str()),
        ("t", "原文")
    );
}

#[tokio::test]
async fn missing_section_is_reported_and_nothing_is_changed_automatically() {
    let p = Project::start().await;
    let rule = p.rule("t", "b").await;
    p.put(RULES, "# 项目规则\n");
    let listed = p.only_rule().await;
    assert_eq!(
        (listed.memory_id, listed.drift),
        (Some(rule.id), RuleDrift::Missing)
    );
    assert_eq!(
        (listed.title.as_str(), listed.file_body, listed.file_hash),
        ("t", None, None)
    );
    assert_eq!(p.entry(rule.id), rule, "列出不改库");

    // 改写会把别人删掉的小节写回去,所以也拒绝。
    let edit = p.write("t", "新", "user", Some(rule.version_ms())).await;
    assert!(edit.unwrap_err().contains(RULES));
    assert!(
        p.resolve(&rule, None, RuleResolution::UseFile)
            .await
            .is_err()
    );
    assert_eq!(p.read(RULES), "# 项目规则\n");

    let rule = p
        .resolve(&rule, None, RuleResolution::UseEntry)
        .await
        .unwrap();
    assert_eq!(p.only_rule().await.drift, RuleDrift::None);
    assert!(p.read(RULES).contains("\nb\n"));

    // 文件里已没有的只改库:引用文件坏了也不拦。
    p.put(RULES, "");
    p.put("CLAUDE.md", "<!-- dozer:rules:begin -->\n");
    let before = p.files();
    let demoted = p.demote(&rule, None).await.unwrap();
    assert_eq!(demoted.review_state, ReviewState::Confirmed);
    assert_eq!(p.files(), before);
    assert!(p.rules().await.is_empty());
}

#[tokio::test]
async fn rejecting_or_deleting_a_missing_rule_only_changes_the_database() {
    let p = Project::start().await;
    let (a, b) = (p.rule("a", "a").await, p.rule("b", "b").await);
    p.put(RULES, "");
    p.put("CLAUDE.md", "<!-- dozer:rules:begin -->\n");
    let before = p.files();
    let rejected = p.review(&a, ReviewAction::Reject).await.unwrap();
    assert_eq!(rejected.review_state, ReviewState::Rejected);
    assert_eq!(p.delete(b.id).await, Reply::Ok);
    assert_eq!(p.files(), before);
    assert!(p.rules().await.is_empty());
}

#[tokio::test]
async fn resolve_refuses_a_seen_hash_that_no_longer_matches() {
    let p = Project::start().await;
    let rule = p.rule("t", "原文").await;
    p.hand_edit("原文", "手改一");
    let seen = p.only_rule().await.file_hash;
    p.hand_edit("手改一", "手改二");
    let before = p.files();
    for choice in [
        RuleResolution::UseFile,
        RuleResolution::UseEntry,
        RuleResolution::Demote,
    ] {
        for hash in [seen.as_deref(), None] {
            let e = p.resolve(&rule, hash, choice).await.unwrap_err();
            assert!(e.contains(RULES), "{e}");
        }
    }
    assert!(p.demote(&rule, seen.as_deref()).await.is_err());
    assert_eq!(p.files(), before);
    assert_eq!(p.entry(rule.id), rule);

    // 看到的是现状就可以;看到的条目版本也得是现状。
    let seen = p.only_rule().await.file_hash;
    let used = p
        .resolve(&rule, seen.as_deref(), RuleResolution::UseFile)
        .await
        .unwrap();
    assert_eq!(used.body, "手改二");
    assert_eq!(p.files(), before, "采用文件不写文件");
    assert_eq!(p.only_rule().await.drift, RuleDrift::None);
    for choice in [
        RuleResolution::UseFile,
        RuleResolution::UseEntry,
        RuleResolution::Demote,
    ] {
        assert!(p.resolve(&rule, seen.as_deref(), choice).await.is_err());
    }

    p.hand_edit("手改二", "手改三");
    let seen = p.only_rule().await.file_hash;
    p.resolve(&used, seen.as_deref(), RuleResolution::UseEntry)
        .await
        .unwrap();
    assert_eq!(p.files(), before);
    assert_eq!(p.only_rule().await.drift, RuleDrift::None);
}

#[tokio::test]
async fn a_pending_revision_or_a_demotion_stops_resolving_before_files_change() {
    let p = Project::start().await;
    let rule = p.rule("t", "原文").await;
    p.hand_edit("原文", "手改");
    let seen = p.only_rule().await.file_hash;
    p.write("t", "修订", "claude", None).await.unwrap();
    let revised = p.entry(rule.id);
    let before = p.files();
    for choice in [RuleResolution::UseFile, RuleResolution::UseEntry] {
        let e = p
            .resolve(&revised, seen.as_deref(), choice)
            .await
            .unwrap_err();
        assert!(e.contains("丢弃修订") && e.contains("移出规则"), "{e}");
    }
    let e = p
        .review(&revised, ReviewAction::AcceptRevision)
        .await
        .unwrap_err();
    assert!(e.contains("丢弃修订") && e.contains("移出规则"), "{e}");
    assert_eq!((p.files(), p.entry(rule.id)), (before, revised.clone()));

    let demoted = p
        .resolve(&revised, seen.as_deref(), RuleResolution::Demote)
        .await
        .unwrap();
    assert_eq!(demoted.review_state, ReviewState::Confirmed);
    assert!(demoted.revision.is_some());
    assert!(!p.read(RULES).contains("手改"));

    // 降级不换版本号,旧界面上的处理不能把它又变回规则。
    let confirmed = p
        .review(&demoted, ReviewAction::DiscardRevision)
        .await
        .unwrap();
    let before = p.files();
    for choice in [
        RuleResolution::UseFile,
        RuleResolution::UseEntry,
        RuleResolution::Demote,
    ] {
        assert!(p.resolve(&confirmed, None, choice).await.is_err());
        assert!(
            p.resolve(&confirmed, seen.as_deref(), choice)
                .await
                .is_err()
        );
    }
    assert_eq!((p.files(), p.entry(rule.id)), (before, confirmed));
}

#[tokio::test]
async fn using_a_file_section_without_a_heading_keeps_the_title() {
    let p = Project::start().await;
    let rule = p.rule("标题", "正文").await;
    p.hand_edit("## 标题\n", "");
    let listed = p.only_rule().await;
    assert_eq!(
        (listed.title.as_str(), listed.drift),
        ("标题", RuleDrift::Edited)
    );
    let used = p
        .resolve(&rule, listed.file_hash.as_deref(), RuleResolution::UseFile)
        .await
        .unwrap();
    assert_eq!((used.title.as_str(), used.body.as_str()), ("标题", "正文"));
    assert_eq!(p.only_rule().await.drift, RuleDrift::None);

    // 正文整个被删掉的不能采用:条目会变成空的。
    p.hand_edit("正文\n", "");
    let seen = p.only_rule().await.file_hash;
    let e = p
        .resolve(&used, seen.as_deref(), RuleResolution::UseFile)
        .await
        .unwrap_err();
    assert!(e.contains(RULES), "{e}");
    assert_eq!(p.entry(rule.id), used);
}

#[tokio::test]
async fn foreign_rules_are_listed_without_memory_id() {
    let p = Project::start().await;
    std::fs::create_dir(p.root.join("docs")).unwrap();
    let foreign = section("foreign", "同事的", "别动");
    p.put(RULES, &foreign);
    let rule = p.rule("t", "b").await;
    let rules = p.rules().await;
    assert_eq!(rules.len(), 2);
    assert_eq!(
        rules[0],
        ProjectRule {
            uuid: "foreign".into(),
            memory_id: None,
            title: "同事的".into(),
            file_body: Some("别动".into()),
            file_hash: rules[0].file_hash.clone(),
            drift: RuleDrift::None,
        }
    );
    assert_eq!(rules[1].memory_id, Some(rule.id));
    p.demote(&rule, rules[1].file_hash.as_deref())
        .await
        .unwrap();
    assert_eq!(p.read(RULES), foreign);
}

#[tokio::test]
async fn accept_revision_and_delete_on_a_rule_update_the_file() {
    let p = Project::start().await;
    let rule = p.rule("t", "一").await;
    let uuid = p.only_rule().await.uuid;
    let in_file = async |body: &str| {
        let listed = p.only_rule().await;
        assert_eq!(
            (listed.uuid.as_str(), listed.drift),
            (uuid.as_str(), RuleDrift::None)
        );
        assert_eq!(listed.file_body.as_deref(), Some(body));
        assert_eq!(p.entry(rule.id).body, body);
        assert_eq!(p.entry(rule.id).review_state, ReviewState::Rule);
    };

    p.write("t", "二", "claude", None).await.unwrap();
    // 接受的是没看过的修订:什么都不动。
    assert!(p.review(&rule, ReviewAction::AcceptRevision).await.is_err());
    in_file("一").await;
    let accepted = p
        .review(&p.entry(rule.id), ReviewAction::AcceptRevision)
        .await
        .unwrap();
    assert!(accepted.revision.is_none());
    in_file("二").await;

    // 人改正文;过期的编辑、写不进文件的正文在写文件之前就被拒。
    let edited = p
        .write("t", "三", "user", Some(accepted.version_ms()))
        .await
        .unwrap();
    in_file("三").await;
    assert!(
        p.write("t", "x", "user", Some(accepted.version_ms()))
            .await
            .is_err()
    );
    let marker = "<!-- dozer:rule:x:begin -->";
    assert!(
        p.write("t", marker, "user", Some(edited.version_ms()))
            .await
            .is_err()
    );
    in_file("三").await;

    // 新建撞上规则的标题:人没说要改规则,不能顺手改仓库里的文件。
    let before = (p.files(), p.entry(rule.id));
    let e = p.write("t", "四", "user", None).await.unwrap_err();
    assert!(e.contains(RULES) && e.contains("打开"), "{e}");
    assert_eq!((p.files(), p.entry(rule.id)), before);

    // 版本过期的删除不能把小节删掉。
    let delete = |ms: u64| Request::DeleteMemory {
        project_id: p.id,
        id: rule.id,
        actor: "user".into(),
        expected_ms: Some(ms),
    };
    let stale = p.d.send(&delete(accepted.version_ms())).await;
    assert!(
        matches!(&stale, Reply::Error { message } if message.contains("请重新加载")),
        "{stale:?}"
    );
    in_file("三").await;

    let other = p.rule("other", "留着").await;
    assert_eq!(p.d.send(&delete(edited.version_ms())).await, Reply::Ok);
    assert_eq!(p.only_rule().await.memory_id, Some(other.id));
    p.review(&other, ReviewAction::MarkObsolete).await.unwrap();
    assert_eq!(p.read(RULES), "# 项目规则\n");
}

/// 编辑、接受修订、用条目覆盖都没有预览,只能动规则文件;引用只由提升写。
#[tokio::test]
async fn changing_an_existing_rule_never_touches_the_reference_files() {
    let references = [
        // 用户删掉了。
        None,
        // 用户改了标记之间的内容。
        Some("# 我的\n\n<!-- dozer:rules:begin -->\n我改过\n<!-- dozer:rules:end -->\n"),
        // 标记坏了:这三个操作不碰它,所以也不该被它拦住。
        Some("<!-- dozer:rules:begin -->\n"),
    ];
    for reference in references {
        let p = Project::start().await;
        let rule = p.rule("t", "一").await;
        for rel in ["CLAUDE.md", "AGENTS.md"] {
            match reference {
                Some(text) => p.put(rel, text),
                None => std::fs::remove_file(p.root.join(rel)).unwrap(),
            }
        }
        let check = async |body: &str| {
            let listed = p.only_rule().await;
            assert_eq!(listed.drift, RuleDrift::None);
            assert_eq!(listed.file_body.as_deref(), Some(body));
            let expected = reference.map(String::from);
            assert_eq!(p.files()[1..], [expected.clone(), expected], "{body}");
        };

        p.write("t", "二", "user", Some(rule.version_ms()))
            .await
            .unwrap();
        check("二").await;

        p.write("t", "三", "claude", None).await.unwrap();
        let accepted = p
            .review(&p.entry(rule.id), ReviewAction::AcceptRevision)
            .await
            .unwrap();
        check("三").await;

        p.hand_edit("三", "手改");
        let hash = p.only_rule().await.file_hash;
        let kept = p
            .resolve(&accepted, hash.as_deref(), RuleResolution::UseEntry)
            .await
            .unwrap();
        check("三").await;

        // 整个规则文件没了也一样。
        std::fs::remove_file(p.root.join(RULES)).unwrap();
        let kept = p
            .resolve(&kept, None, RuleResolution::UseEntry)
            .await
            .unwrap();
        check("三").await;

        // 再次提升有预览,照旧补回引用。
        if reference.is_none() {
            p.promote(&kept, "t", "四").await.unwrap();
            assert!(p.read("CLAUDE.md").contains("@docs/dozer-rules.md"));
            assert!(p.read("AGENTS.md").contains(RULES));
        }
    }
}

#[tokio::test]
async fn agent_write_on_a_rule_leaves_the_file_alone() {
    let p = Project::start().await;
    let rule = p.rule("t", "b").await;
    let before = p.files();
    let got = p.write("t", "agent 的", "claude", None).await.unwrap();
    assert_eq!(
        (got.body.as_str(), got.review_state),
        ("b", ReviewState::Rule)
    );
    assert_eq!(got.revision.unwrap().body, "agent 的");
    assert_eq!(p.files(), before);
    assert_eq!(p.only_rule().await.drift, RuleDrift::None);

    // 漂移也不影响 agent 提修订。
    p.hand_edit("\nb\n", "\n手改\n");
    p.write("t", "又一版", "claude", None).await.unwrap();
    assert_eq!(p.entry(rule.id).revision.unwrap().body, "又一版");
}

#[tokio::test]
async fn a_failed_first_promotion_leaves_no_section_behind() {
    let p = Project::start().await;
    let entry = p.write("t", "b", "user", None).await.unwrap();
    let stored = p.entry(entry.id);
    let blocker = rusqlite::Connection::open(p.d.dir.path().join("d.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let e = p.promote(&entry, "t", "b").await.unwrap_err();
    assert!(e.contains(RULES), "{e}");
    assert_eq!(p.read(RULES), "# 项目规则\n");
    blocker.execute_batch("ROLLBACK").unwrap();
    assert_eq!(p.entry(entry.id), stored);

    p.promote(&entry, "t", "b").await.unwrap();
    assert_eq!(p.only_rule().await.memory_id, Some(entry.id));
}

#[tokio::test]
async fn promotion_adopts_an_unowned_identical_section() {
    let p = Project::start().await;
    std::fs::create_dir(p.root.join("docs")).unwrap();
    let orphan = section("orphan", "t", "b");
    p.put(RULES, &orphan);
    let entry = p.write("t", "b", "user", None).await.unwrap();
    // 内容不同的不认领。
    let Reply::RulePreview { changes } =
        p.d.send(&Request::PreviewRulePromotion {
            project_id: p.id,
            id: entry.id,
            title: "t".into(),
            body: "别的".into(),
        })
        .await
    else {
        panic!("应返回预览")
    };
    assert!(changes[0].text.contains("dozer:rule:new:begin"));

    let rule = p.promote(&entry, "t", "b").await.unwrap();
    let listed = p.only_rule().await;
    assert_eq!(
        (listed.uuid.as_str(), listed.memory_id, listed.drift),
        ("orphan", Some(rule.id), RuleDrift::None)
    );
    assert_eq!(p.read(RULES), orphan);

    // 已属于别的条目的小节,即使手改后内容恰好相同也不认领。
    p.hand_edit("## t\n\nb\n", "## t2\n\nb2\n");
    let second = p.write("t2", "b2", "user", None).await.unwrap();
    p.promote(&second, "t2", "b2").await.unwrap();
    let rules = p.rules().await;
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].memory_id, Some(rule.id));
    assert_eq!(rules[1].memory_id, Some(second.id));
}

impl Project {
    async fn reference_changes(&self) -> Vec<RuleFileChange> {
        match self
            .d
            .send(&Request::PreviewRuleReferences {
                project_id: self.id,
            })
            .await
        {
            Reply::RulePreview { changes } => changes,
            other => panic!("{other:?}"),
        }
    }

    async fn restore_references(&self, expected: Vec<RuleFileChange>) -> Reply {
        self.d
            .send(&Request::RestoreRuleReferences {
                project_id: self.id,
                expected,
            })
            .await
    }
}

#[tokio::test]
async fn lost_references_are_reported_and_restored_only_as_previewed() {
    let p = Project::start().await;
    p.rule("发版", "先 bump").await;
    assert!(p.reference_changes().await.is_empty());
    p.put("CLAUDE.md", "# 重写过的说明\n");
    let seen = p.reference_changes().await;
    assert_eq!(
        seen.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        ["CLAUDE.md"]
    );
    assert_eq!(p.read("CLAUDE.md"), "# 重写过的说明\n", "预览不落盘");

    // 看过预览之后文件又变了:不写。
    p.put("CLAUDE.md", "# 又改了\n");
    let refused = p.restore_references(seen).await;
    assert!(matches!(refused, Reply::Error { .. }), "{refused:?}");
    assert_eq!(p.read("CLAUDE.md"), "# 又改了\n");

    let seen = p.reference_changes().await;
    assert_eq!(p.restore_references(seen).await, Reply::Ok);
    assert!(p.read("CLAUDE.md").contains("@docs/dozer-rules.md"));
    assert!(p.reference_changes().await.is_empty());
}

#[tokio::test]
async fn briefing_lists_a_rule_only_when_agents_cannot_read_it() {
    let p = Project::start().await;
    p.rule("发版", "先 bump").await;
    p.rule("测试", "跑全量").await;
    let listed =
        |text: &str, title: &str| text.contains(&format!("- {title} | d | project | 项目规则"));
    let text = p.d.briefing().await;
    assert!(
        !text.contains("项目规则\n") && !listed(&text, "发版"),
        "{text}"
    );

    // 引用丢了:全部规则都读不到。
    let agents = p.read("AGENTS.md");
    p.put("AGENTS.md", "");
    let text = p.d.briefing().await;
    assert!(listed(&text, "发版") && listed(&text, "测试"), "{text}");
    p.put("AGENTS.md", &agents);

    // 只缺一个小节:只列它。
    let rules = p.rules().await;
    let gone = rules.iter().find(|r| r.title == "测试").unwrap();
    p.hand_edit(&section(&gone.uuid, "测试", "跑全量"), "");
    let text = p.d.briefing().await;
    assert!(listed(&text, "测试") && !listed(&text, "发版"), "{text}");

    // 规则文件读不出来:宁可多列。
    p.put(RULES, "<!-- dozer:rule:x:begin -->\n");
    let text = p.d.briefing().await;
    assert!(listed(&text, "发版") && listed(&text, "测试"), "{text}");
}
