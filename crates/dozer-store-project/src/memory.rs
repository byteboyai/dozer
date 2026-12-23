//! 共享记忆存储:project 级 SQLite,`memories`(现状)+ `memory_history`
//! (审计轨迹)两张表,与 `TodoStore` 共享同一个 `dozer.db`。
//! 详见设计 `docs/superpowers/specs/2026-09-23-agent-memory-sharing-design.md`。

use anyhow::{Context, Result};
use dozer_model::{
    MemoryDetail, MemoryHistoryEntry, MemoryInfo, MemoryRevision, MemorySource, MemoryWrite,
    ReviewAction, ReviewState,
};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;

pub struct MemoryStore {
    conn: Mutex<Connection>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 人看过之后条目变了(或没了)。
fn stale(title: &str) -> anyhow::Error {
    anyhow::anyhow!("记忆已变化,请重新加载后再操作: {title}")
}

fn id_not_found(id: i64) -> anyhow::Error {
    anyhow::anyhow!("记忆不存在: id={id}")
}

/// 规则条目与规则文件里那一段的对应:小节 uuid 和上次写入内容的哈希。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleLink {
    pub uuid: String,
    pub hash: String,
}

/// `write`/`mirror` 共用:一次写入的内容与署名。"内容" = kind + description + body。
struct Content<'a> {
    kind: &'a str,
    description: &'a str,
    body: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writer {
    /// 人新建:写下来就算确认,哪怕标题撞上已有条目。
    UserCreate,
    /// 人改眼前这一条:不改状态。
    UserEdit,
    Agent,
    Mirror,
}

impl Content<'_> {
    /// 同步内容的稳定指纹(落库,不能用 `DefaultHasher`)。每段前置长度,
    /// 避免字段边界挪动后撞值。
    fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        for part in [self.kind, self.description, self.body] {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part.as_bytes());
        }
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// 一条记忆的主表现状(不含历史)。
struct Entry {
    id: i64,
    project_id: i64,
    title: String,
    kind: String,
    description: String,
    body: String,
    created_ms: i64,
    created_by: String,
    updated_ms: i64,
    updated_by: String,
    review_state: ReviewState,
    source: MemorySource,
    revision: Option<MemoryRevision>,
    has_source_file: bool,
}

impl Entry {
    /// 同 `MemoryDetail::version_ms`。
    fn version_ms(&self) -> u64 {
        self.revision
            .as_ref()
            .map_or(self.updated_ms as u64, |r| r.ms)
    }

    /// 本次改动的时间戳,严格大于条目现有的版本号,同一毫秒内的两次改动
    /// 也分得出先后。
    fn next_ms(&self) -> i64 {
        now_ms().max(self.version_ms() + 1) as i64
    }

    fn is_confirmed(&self) -> bool {
        matches!(
            self.review_state,
            ReviewState::Confirmed | ReviewState::Rule
        )
    }

    fn same_content(&self, c: &Content<'_>) -> bool {
        self.kind == c.kind && self.description == c.description && self.body == c.body
    }

    fn revision_is(&self, c: &Content<'_>) -> bool {
        self.revision
            .as_ref()
            .is_some_and(|r| r.kind == c.kind && r.description == c.description && r.body == c.body)
    }

    fn into_detail(self, history: Vec<MemoryHistoryEntry>) -> MemoryDetail {
        MemoryDetail {
            id: self.id,
            project_id: self.project_id,
            title: self.title,
            kind: self.kind,
            description: self.description,
            body: self.body,
            created_ms: self.created_ms as u64,
            created_by: self.created_by,
            updated_ms: self.updated_ms as u64,
            updated_by: self.updated_by,
            history,
            review_state: self.review_state,
            source: self.source,
            revision: self.revision,
            has_source_file: self.has_source_file,
        }
    }
}

fn state_str(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Pending => "pending",
        ReviewState::Confirmed => "confirmed",
        ReviewState::Rule => "rule",
        ReviewState::Rejected => "rejected",
        ReviewState::Obsolete => "obsolete",
    }
}

/// 认不出的值按 `Pending` 处理:宁可让人再看一遍,也不当成已确认。
fn parse_state(s: &str) -> ReviewState {
    match s {
        "confirmed" => ReviewState::Confirmed,
        "rule" => ReviewState::Rule,
        "rejected" => ReviewState::Rejected,
        "obsolete" => ReviewState::Obsolete,
        _ => ReviewState::Pending,
    }
}

fn source_str(source: MemorySource) -> &'static str {
    match source {
        MemorySource::Agent => "agent",
        MemorySource::Mirror => "mirror",
        MemorySource::User => "user",
    }
}

fn parse_source(s: &str) -> MemorySource {
    match s {
        "mirror" => MemorySource::Mirror,
        "user" => MemorySource::User,
        _ => MemorySource::Agent,
    }
}

/// review 与项目规则改动给 `memories` 追加的列。
const ADDED_COLUMNS: [(&str, &str); 12] = [
    ("review_state", "TEXT NOT NULL DEFAULT 'pending'"),
    ("source", "TEXT NOT NULL DEFAULT 'agent'"),
    ("source_agent", "TEXT"),
    ("source_path", "TEXT"),
    ("source_hash", "TEXT"),
    ("rev_kind", "TEXT"),
    ("rev_description", "TEXT"),
    ("rev_body", "TEXT"),
    ("rev_by", "TEXT"),
    ("rev_ms", "INTEGER"),
    ("rule_uuid", "TEXT"),
    ("rule_hash", "TEXT"),
];

const CLEAR_REVISION: &str = "rev_kind = NULL, rev_description = NULL, rev_body = NULL,
    rev_by = NULL, rev_ms = NULL";

const CLEAR_RULE_LINK: &str = "rule_uuid = NULL, rule_hash = NULL";

const SOURCE_INDEX: &str = "memories_project_source";

/// 还缺哪些列,以及唯一索引是否缺失。只读。
fn missing_schema(conn: &Connection) -> Result<(Vec<(&'static str, &'static str)>, bool)> {
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(memories)")?
        .query_map([], |r| r.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    let missing = ADDED_COLUMNS
        .into_iter()
        .filter(|(name, _)| !columns.iter().any(|c| c == name))
        .collect();
    let has_index: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1)",
        [SOURCE_INDEX],
        |r| r.get(0),
    )?;
    Ok((missing, !has_index))
}

/// 给旧库补 review/来源/待审修订/规则链接列。已是新结构时不开写事务。存量状态的初始化
/// 只在加 `review_state` 列的那一次执行,之后人改过的状态不会被覆盖。
fn migrate(conn: &mut Connection) -> Result<()> {
    let (columns, index) = missing_schema(conn)?;
    if columns.is_empty() && !index {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // 拿到写锁后重查:别的进程可能刚迁移完。
    let (columns, index) = missing_schema(&tx)?;
    for (name, decl) in &columns {
        tx.execute_batch(&format!("ALTER TABLE memories ADD COLUMN {name} {decl}"))?;
    }
    if columns.iter().any(|(name, _)| *name == "review_state") {
        tx.execute(
            "UPDATE memories SET review_state = 'confirmed', source = 'user'
             WHERE updated_by = 'user'",
            [],
        )?;
    }
    if index {
        tx.execute_batch(&format!(
            "CREATE UNIQUE INDEX {SOURCE_INDEX}
                ON memories(project_id, source_agent, source_path)
                WHERE source_path IS NOT NULL"
        ))?;
    }
    tx.commit()?;
    Ok(())
}

const ENTRY_COLUMNS: &str = "id, project_id, title, kind, description, body, created_ms, created_by,
    updated_ms, updated_by, review_state, source, rev_kind, rev_description, rev_body, rev_by, rev_ms,
    source_path IS NOT NULL";

fn read_entry(r: &Row<'_>) -> rusqlite::Result<Entry> {
    let revision = match r.get::<_, Option<String>>(14)? {
        Some(body) => Some(MemoryRevision {
            kind: r.get(12)?,
            description: r.get(13)?,
            body,
            by: r.get(15)?,
            ms: r.get::<_, i64>(16)? as u64,
        }),
        None => None,
    };
    Ok(Entry {
        id: r.get(0)?,
        project_id: r.get(1)?,
        title: r.get(2)?,
        kind: r.get(3)?,
        description: r.get(4)?,
        body: r.get(5)?,
        created_ms: r.get(6)?,
        created_by: r.get(7)?,
        updated_ms: r.get(8)?,
        updated_by: r.get(9)?,
        review_state: parse_state(&r.get::<_, String>(10)?),
        source: parse_source(&r.get::<_, String>(11)?),
        revision,
        has_source_file: r.get(17)?,
    })
}

fn entry_by_id(conn: &Connection, project_id: i64, id: i64) -> Result<Entry> {
    conn.query_row(
        &format!("SELECT {ENTRY_COLUMNS} FROM memories WHERE id = ?1 AND project_id = ?2"),
        params![id, project_id],
        read_entry,
    )
    .optional()?
    .ok_or_else(|| id_not_found(id))
}

fn entry_by_title(conn: &Connection, project_id: i64, title: &str) -> Result<Option<Entry>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM memories WHERE project_id = ?1 AND title = ?2"),
            params![project_id, title],
            read_entry,
        )
        .optional()?)
}

fn record_history(
    conn: &Connection,
    entry: &Entry,
    content: &Content<'_>,
    changed_ms: i64,
    changed_by: &str,
    change_kind: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO memory_history
            (memory_id, project_id, changed_ms, changed_by, change_kind,
             title_snapshot, kind_snapshot, description_snapshot, body_snapshot)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            entry.id,
            entry.project_id,
            changed_ms,
            changed_by,
            change_kind,
            entry.title,
            content.kind,
            content.description,
            content.body
        ],
    )?;
    Ok(())
}

/// 新建一条(状态与来源由写入者决定)并记 `created` 历史,返回新行 id。
fn insert(
    conn: &Connection,
    project_id: i64,
    title: &str,
    content: &Content<'_>,
    actor: &str,
    writer: Writer,
) -> Result<i64> {
    let (state, source) = match writer {
        Writer::UserCreate | Writer::UserEdit => (ReviewState::Confirmed, MemorySource::User),
        Writer::Agent => (ReviewState::Pending, MemorySource::Agent),
        Writer::Mirror => (ReviewState::Pending, MemorySource::Mirror),
    };
    let now = now_ms() as i64;
    conn.execute(
        "INSERT INTO memories
            (project_id, title, kind, description, body, created_ms, created_by,
             updated_ms, updated_by, review_state, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, ?7, ?8, ?9)",
        params![
            project_id,
            title,
            content.kind,
            content.description,
            content.body,
            now,
            actor,
            state_str(state),
            source_str(source)
        ],
    )?;
    let entry = entry_by_id(conn, project_id, conn.last_insert_rowid())?;
    record_history(conn, &entry, content, now, actor, "created")?;
    Ok(entry.id)
}

/// 对已有条目施加一次写入。内容无变化时什么都不写。
fn apply(
    conn: &Connection,
    entry: &Entry,
    content: &Content<'_>,
    actor: &str,
    writer: Writer,
) -> Result<MirrorOutcome> {
    let unchanged = match writer {
        // 人把修订原样写进正文是真实改动,只有与现文相同才算没改。
        Writer::UserCreate | Writer::UserEdit => entry.same_content(content),
        Writer::Agent | Writer::Mirror => entry.same_content(content) || entry.revision_is(content),
    };
    if unchanged {
        if writer == Writer::UserCreate && !entry.is_confirmed() {
            conn.execute(
                "UPDATE memories SET review_state = ?2 WHERE id = ?1",
                params![entry.id, state_str(ReviewState::Confirmed)],
            )?;
            return Ok(MirrorOutcome::Updated);
        }
        // agent 主动写出了与同步来的待确认条目相同的内容:它本来就知道这条,
        // 改记为 agent 来源使其可见;不记历史,别的都不动。
        if writer == Writer::Agent
            && entry.review_state == ReviewState::Pending
            && entry.source == MemorySource::Mirror
            && entry.same_content(content)
        {
            conn.execute(
                "UPDATE memories SET source = ?2 WHERE id = ?1",
                params![entry.id, source_str(MemorySource::Agent)],
            )?;
        }
        return Ok(MirrorOutcome::Unchanged);
    }
    let now = entry.next_ms();
    if matches!(writer, Writer::Agent | Writer::Mirror) && entry.is_confirmed() {
        conn.execute(
            "UPDATE memories SET rev_kind = ?2, rev_description = ?3, rev_body = ?4,
                rev_by = ?5, rev_ms = ?6 WHERE id = ?1",
            params![
                entry.id,
                content.kind,
                content.description,
                content.body,
                actor,
                now
            ],
        )?;
        record_history(conn, entry, content, now, actor, "proposed")?;
        return Ok(MirrorOutcome::Proposed);
    }
    let state = match writer {
        Writer::UserCreate if !entry.is_confirmed() => ReviewState::Confirmed,
        Writer::UserCreate | Writer::UserEdit => entry.review_state,
        Writer::Agent | Writer::Mirror => ReviewState::Pending,
    };
    let source = match (writer, entry.source) {
        // 没人看过的文件内容顶替了正文,agent 此前的认领不再作数。
        (Writer::Mirror, _) => MemorySource::Mirror,
        (Writer::Agent, MemorySource::Mirror) => MemorySource::Agent,
        (_, source) => source,
    };
    // 新建撞上已有标题的人没见过挂着的修订,不能替他丢掉;修订跟着换版本号,
    // 因为它对照的正文变了。
    let unseen_revision =
        writer == Writer::UserCreate && entry.revision.is_some() && !entry.revision_is(content);
    let revision = if unseen_revision {
        "rev_ms = ?5"
    } else {
        CLEAR_REVISION
    };
    conn.execute(
        &format!(
            "UPDATE memories SET kind = ?2, description = ?3, body = ?4, updated_ms = ?5,
                updated_by = ?6, review_state = ?7, source = ?8, {revision}
             WHERE id = ?1"
        ),
        params![
            entry.id,
            content.kind,
            content.description,
            content.body,
            now,
            actor,
            state_str(state),
            source_str(source)
        ],
    )?;
    record_history(conn, entry, content, now, actor, "updated")?;
    Ok(MirrorOutcome::Updated)
}

/// 同步条目的标题撞名时依次尝试 `t`、`t (agent)`、`t (agent 2)`……
fn free_title(conn: &Connection, project_id: i64, title: &str, agent: &str) -> Result<String> {
    let mut candidate = title.to_string();
    let mut n = 1u32;
    while entry_by_title(conn, project_id, &candidate)?.is_some() {
        candidate = match n {
            1 => format!("{title} ({agent})"),
            _ => format!("{title} ({agent} {n})"),
        };
        n += 1;
    }
    Ok(candidate)
}

fn detail(conn: &Connection, project_id: i64, id: i64) -> Result<MemoryDetail> {
    let entry = entry_by_id(conn, project_id, id)?;
    let history = history_query(conn, project_id, id, 20)?;
    Ok(entry.into_detail(history))
}

/// 记忆文件同步的一次写入;按 `(project_id, agent, source_path)` 识别同一条。
pub struct MirrorWrite<'a> {
    pub project_id: i64,
    pub agent: &'a str,
    pub source_path: &'a str,
    pub title: &'a str,
    pub kind: &'a str,
    pub description: &'a str,
    pub body: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorOutcome {
    Created,
    Updated,
    Proposed,
    Unchanged,
}

impl MemoryStore {
    pub fn new(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("建库目录")?;
        }
        let mut conn = Connection::open(path).context("打开 SQLite")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS memories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL,
                title TEXT NOT NULL,
                kind TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                body TEXT NOT NULL,
                created_ms INTEGER NOT NULL,
                created_by TEXT NOT NULL,
                updated_ms INTEGER NOT NULL,
                updated_by TEXT NOT NULL
             );
             CREATE UNIQUE INDEX IF NOT EXISTS memories_project_title
                ON memories(project_id, title);
             CREATE TABLE IF NOT EXISTS memory_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                memory_id INTEGER NOT NULL,
                project_id INTEGER NOT NULL,
                changed_ms INTEGER NOT NULL,
                changed_by TEXT NOT NULL,
                change_kind TEXT NOT NULL,
                title_snapshot TEXT NOT NULL,
                kind_snapshot TEXT NOT NULL,
                description_snapshot TEXT NOT NULL,
                body_snapshot TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS memory_history_memory
                ON memory_history(memory_id, changed_ms);",
        )
        .context("建表")?;
        migrate(&mut conn).context("迁移记忆表")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn list(&self, project_id: i64) -> Result<Vec<MemoryInfo>> {
        let conn = self.conn.lock().expect("db lock");
        let mut stmt = conn.prepare(
            "SELECT id, project_id, title, kind, description, updated_ms, updated_by,
                    review_state, source, rev_body IS NOT NULL,
                    (SELECT MAX(COUNT(*) - 1, 0) FROM memory_history h
                     WHERE h.memory_id = memories.id)
             FROM memories WHERE project_id = ?1 ORDER BY updated_ms DESC",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok(MemoryInfo {
                id: r.get(0)?,
                project_id: r.get(1)?,
                title: r.get(2)?,
                kind: r.get(3)?,
                description: r.get(4)?,
                updated_ms: r.get::<_, i64>(5)? as u64,
                updated_by: r.get(6)?,
                review_state: parse_state(&r.get::<_, String>(7)?),
                source: parse_source(&r.get::<_, String>(8)?),
                has_revision: r.get(9)?,
                update_count: r.get(10)?,
            })
        })?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &MemoryInfo| {
                row.title.len() + row.kind.len() + row.description.len() + row.updated_by.len()
            },
        )?)
    }

    pub fn get(&self, project_id: i64, id: i64) -> Result<MemoryDetail> {
        let conn = self.conn.lock().expect("db lock");
        detail(&conn, project_id, id)
    }

    /// `list` 去掉 agent 不可见的条目。
    pub fn list_for_agents(&self, project_id: i64) -> Result<Vec<MemoryInfo>> {
        let mut memories = self.list(project_id)?;
        memories.retain(MemoryInfo::visible_to_agents);
        Ok(memories)
    }

    /// `get` 的 agent 视图:不可见的条目与不存在的报同一个错;不带待审修订,
    /// 历史只留元数据(历史里可能有从没被人看过的内容)。
    pub fn get_for_agents(&self, project_id: i64, id: i64) -> Result<MemoryDetail> {
        let mut detail = self.get(project_id, id)?;
        if !dozer_model::visible_to_agents(detail.review_state, detail.source) {
            return Err(id_not_found(id));
        }
        detail.revision = None;
        for h in &mut detail.history {
            h.kind.clear();
            h.description.clear();
            h.body.clear();
        }
        Ok(detail)
    }

    /// 按标题 upsert。`actor == "user"` 是人,直接改;其余是 agent,改到已确认/
    /// 规则条目时只存待审修订,正文不动。带 `expected_ms` 是编辑:条目不在了
    /// 或版本对不上就什么都不写。
    pub fn save(&self, project_id: i64, write: &MemoryWrite) -> Result<MemoryDetail> {
        let (title, actor) = (write.title.as_str(), write.actor.as_str());
        let writer = match (actor, write.expected_ms) {
            ("user", None) => Writer::UserCreate,
            ("user", Some(_)) => Writer::UserEdit,
            _ => Writer::Agent,
        };
        let content = Content {
            kind: &write.kind,
            description: &write.description,
            body: &write.body,
        };
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = entry_by_title(&tx, project_id, title)?;
        if let Some(expected_ms) = write.expected_ms
            && existing.as_ref().map(Entry::version_ms) != Some(expected_ms)
        {
            return Err(stale(title));
        }
        let id = match existing {
            Some(entry) => {
                apply(&tx, &entry, &content, actor, writer)?;
                entry.id
            }
            None => insert(&tx, project_id, title, &content, actor, writer)?,
        };
        let entry = entry_by_id(&tx, project_id, id)?;
        tx.commit()?;
        Ok(entry.into_detail(Vec::new()))
    }

    /// 记忆文件同步:按源文件路径找条目,从不按标题并进别人的条目。
    pub fn mirror(&self, m: MirrorWrite<'_>) -> Result<MirrorOutcome> {
        let content = Content {
            kind: m.kind,
            description: m.description,
            body: m.body,
        };
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let hash = content.hash();
        let existing = tx
            .query_row(
                &format!(
                    "SELECT {ENTRY_COLUMNS}, source_hash FROM memories
                     WHERE project_id = ?1 AND source_agent = ?2 AND source_path = ?3"
                ),
                params![m.project_id, m.agent, m.source_path],
                |r| Ok((read_entry(r)?, r.get::<_, Option<String>>("source_hash")?)),
            )
            .optional()?;
        let outcome = match existing {
            // 源文件没变:人之后做过什么(改正文、丢修订、驳回)都不回退。
            Some((_, Some(stored))) if stored == hash => MirrorOutcome::Unchanged,
            Some((entry, _)) => {
                let outcome = apply(&tx, &entry, &content, m.agent, Writer::Mirror)?;
                tx.execute(
                    "UPDATE memories SET source_hash = ?2 WHERE id = ?1",
                    params![entry.id, hash],
                )?;
                outcome
            }
            None => {
                let title = free_title(&tx, m.project_id, m.title, m.agent)?;
                let id = insert(&tx, m.project_id, &title, &content, m.agent, Writer::Mirror)?;
                tx.execute(
                    "UPDATE memories SET source_agent = ?2, source_path = ?3, source_hash = ?4
                     WHERE id = ?1",
                    params![id, m.agent, m.source_path, hash],
                )?;
                MirrorOutcome::Created
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    pub fn rule_link(&self, project_id: i64, id: i64) -> Result<Option<RuleLink>> {
        Ok(self
            .rule_links(project_id)?
            .into_iter()
            .find_map(|(entry_id, link)| (entry_id == id).then_some(link)))
    }

    /// 本项目里链接着规则小节的条目,按 id 升序。
    pub fn rule_links(&self, project_id: i64) -> Result<Vec<(i64, RuleLink)>> {
        let conn = self.conn.lock().expect("db lock");
        let mut stmt = conn.prepare(
            "SELECT id, rule_uuid, rule_hash FROM memories
             WHERE project_id = ?1 AND rule_uuid IS NOT NULL AND rule_hash IS NOT NULL
             ORDER BY id",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get(0)?,
                RuleLink {
                    uuid: r.get(1)?,
                    hash: r.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 标题为 `title` 的条目链接着规则小节时返回它的 id。
    pub fn rule_id_by_title(&self, project_id: i64, title: &str) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("db lock");
        Ok(conn
            .query_row(
                "SELECT id FROM memories
                 WHERE project_id = ?1 AND title = ?2 AND rule_uuid IS NOT NULL",
                params![project_id, title],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// 认领规则文件里一条还没有本机条目的规则:新建一条状态为 `Rule` 的记忆
    /// 并链接到该小节。已被别的条目认领、或标题与已有记忆冲突时拒绝。
    pub fn claim_rule(
        &self,
        project_id: i64,
        title: &str,
        body: &str,
        link: &RuleLink,
        actor: &str,
    ) -> Result<MemoryDetail> {
        if title.trim().is_empty() {
            return Err(anyhow::anyhow!("这条规则没有标题,无法认领"));
        }
        if body.trim().is_empty() {
            return Err(anyhow::anyhow!("这条规则没有正文,无法认领"));
        }
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let linked: Option<i64> = tx
            .query_row(
                "SELECT id FROM memories WHERE project_id = ?1 AND rule_uuid = ?2",
                params![project_id, link.uuid],
                |r| r.get(0),
            )
            .optional()?;
        if linked.is_some() {
            return Err(anyhow::anyhow!("这条规则已被本机记忆认领"));
        }
        let same_title: Option<i64> = tx
            .query_row(
                "SELECT id FROM memories WHERE project_id = ?1 AND title = ?2",
                params![project_id, title],
                |r| r.get(0),
            )
            .optional()?;
        if same_title.is_some() {
            return Err(anyhow::anyhow!(
                "已有同名记忆「{title}」,请先处理它再认领这条规则"
            ));
        }
        let now = now_ms() as i64;
        let content = Content {
            kind: "project",
            description: "",
            body,
        };
        tx.execute(
            "INSERT INTO memories
                (project_id, title, kind, description, body, created_ms, created_by,
                 updated_ms, updated_by, review_state, source, rule_uuid, rule_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                project_id,
                title,
                content.kind,
                content.description,
                content.body,
                now,
                actor,
                state_str(ReviewState::Rule),
                source_str(MemorySource::User),
                link.uuid,
                link.hash
            ],
        )?;
        let entry = entry_by_id(&tx, project_id, tx.last_insert_rowid())?;
        record_history(&tx, &entry, &content, now, actor, "created")?;
        let claimed = detail(&tx, project_id, entry.id)?;
        tx.commit()?;
        Ok(claimed)
    }

    /// 规则条目经 `save`/`review` 改过正文后更新小节哈希,别的都不动。
    pub fn set_rule_hash(&self, project_id: i64, id: i64, hash: &str) -> Result<()> {
        let conn = self.conn.lock().expect("db lock");
        let changed = conn.execute(
            "UPDATE memories SET rule_hash = ?3
             WHERE project_id = ?1 AND id = ?2 AND rule_uuid IS NOT NULL",
            params![project_id, id, hash],
        )?;
        if changed == 0 {
            return Err(anyhow::anyhow!("记忆不是项目规则: id={id}"));
        }
        Ok(())
    }

    /// `set_rule` 会不会拒绝,什么都不写。写规则文件之前先问。
    pub fn check_set_rule(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        title: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("db lock");
        check_rule_write(&conn, project_id, id, expected_ms, title)?;
        Ok(())
    }

    /// 状态置 `Rule`,标题与正文改为 `title`/`body`,记链接与历史。条目不在、
    /// 版本不符、已驳回或过时、有待审修订或标题撞到别的条目时拒绝。
    pub fn set_rule(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        title: &str,
        body: &str,
        link: &RuleLink,
    ) -> Result<MemoryDetail> {
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = check_rule_write(&tx, project_id, id, expected_ms, title)?.next_ms();
        tx.execute(
            "UPDATE memories SET title = ?2, body = ?3, updated_ms = ?4, updated_by = 'user',
                review_state = ?5, rule_uuid = ?6, rule_hash = ?7
             WHERE id = ?1",
            params![
                id,
                title,
                body,
                now,
                state_str(ReviewState::Rule),
                link.uuid,
                link.hash
            ],
        )?;
        let entry = entry_by_id(&tx, project_id, id)?;
        let content = Content {
            kind: &entry.kind,
            description: &entry.description,
            body: &entry.body,
        };
        record_history(&tx, &entry, &content, now, "user", "updated")?;
        let promoted = detail(&tx, project_id, id)?;
        tx.commit()?;
        Ok(promoted)
    }

    /// `Rule` -> `Confirmed`,清链接。内容与待审修订不动,版本号不变。
    pub fn clear_rule(&self, project_id: i64, id: i64, expected_ms: u64) -> Result<MemoryDetail> {
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let entry = entry_by_id(&tx, project_id, id)?;
        if entry.version_ms() != expected_ms || entry.review_state != ReviewState::Rule {
            return Err(stale(&entry.title));
        }
        tx.execute(
            &format!("UPDATE memories SET review_state = ?2, {CLEAR_RULE_LINK} WHERE id = ?1"),
            params![id, state_str(ReviewState::Confirmed)],
        )?;
        let demoted = detail(&tx, project_id, id)?;
        tx.commit()?;
        Ok(demoted)
    }

    /// 人的裁示。只改状态/修订,不记历史;驳回与过时顺带丢掉待审修订。
    ///
    /// `expected_ms` 是人看到的版本,取法见 `Request::ReviewMemory`。对不上
    /// 说明看过之后内容变了,什么都不改。
    pub fn review(
        &self,
        project_id: i64,
        id: i64,
        action: ReviewAction,
        expected_ms: u64,
    ) -> Result<MemoryDetail> {
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let entry = entry_by_id(&tx, project_id, id)?;
        let current_ms = match action {
            ReviewAction::AcceptRevision | ReviewAction::DiscardRevision => {
                entry.revision.as_ref().map(|r| r.ms)
            }
            ReviewAction::Confirm => Some(entry.updated_ms as u64),
            // 顺带丢掉修订,所以修订也得是看过的那份。
            ReviewAction::Reject | ReviewAction::MarkObsolete => Some(entry.version_ms()),
        };
        if current_ms != Some(expected_ms) {
            return Err(stale(&entry.title));
        }
        match action {
            ReviewAction::Confirm => {
                // 规则本就是确认过的;降级只走 `clear_rule`。
                tx.execute(
                    "UPDATE memories SET review_state = 'confirmed'
                     WHERE id = ?1 AND review_state != 'rule'",
                    [id],
                )?;
            }
            ReviewAction::Reject | ReviewAction::MarkObsolete => {
                let state = if action == ReviewAction::Reject {
                    ReviewState::Rejected
                } else {
                    ReviewState::Obsolete
                };
                tx.execute(
                    &format!(
                        "UPDATE memories SET review_state = ?2, {CLEAR_REVISION},
                            {CLEAR_RULE_LINK}
                         WHERE id = ?1"
                    ),
                    params![id, state_str(state)],
                )?;
            }
            ReviewAction::AcceptRevision => {
                tx.execute(
                    &format!(
                        "UPDATE memories SET kind = rev_kind, description = rev_description,
                            body = rev_body, updated_by = rev_by, updated_ms = ?2,
                            {CLEAR_REVISION}
                         WHERE id = ?1"
                    ),
                    params![id, entry.next_ms()],
                )?;
            }
            ReviewAction::DiscardRevision => {
                tx.execute(
                    &format!("UPDATE memories SET {CLEAR_REVISION} WHERE id = ?1"),
                    [id],
                )?;
            }
        }
        let reviewed = detail(&tx, project_id, id)?;
        tx.commit()?;
        Ok(reviewed)
    }

    /// 带 `expected_ms`(`MemoryDetail::version_ms`)时版本对不上就不删。
    pub fn delete(
        &self,
        project_id: i64,
        id: i64,
        actor: &str,
        expected_ms: Option<u64>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("db lock");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let entry = entry_by_id(&tx, project_id, id)?;
        if expected_ms.is_some_and(|ms| ms != entry.version_ms()) {
            return Err(stale(&entry.title));
        }
        let content = Content {
            kind: &entry.kind,
            description: &entry.description,
            body: &entry.body,
        };
        record_history(&tx, &entry, &content, now_ms() as i64, actor, "deleted")?;
        tx.execute("DELETE FROM memories WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn history(
        &self,
        project_id: i64,
        memory_id: i64,
        limit: i64,
    ) -> Result<Vec<MemoryHistoryEntry>> {
        let conn = self.conn.lock().expect("db lock");
        history_query(&conn, project_id, memory_id, limit)
    }
}

/// `check_set_rule`/`set_rule` 共用的拒绝条件,通过时返回现有条目。
fn check_rule_write(
    conn: &Connection,
    project_id: i64,
    id: i64,
    expected_ms: u64,
    title: &str,
) -> Result<Entry> {
    let entry = entry_by_id(conn, project_id, id)?;
    if entry.version_ms() != expected_ms {
        return Err(stale(&entry.title));
    }
    // 驳回/过时不换版本号,光比版本拦不住看旧界面的提升。
    if matches!(
        entry.review_state,
        ReviewState::Rejected | ReviewState::Obsolete
    ) {
        return Err(anyhow::anyhow!(
            "记忆已驳回或过时,不能提升为规则: {}",
            entry.title
        ));
    }
    if entry.revision.is_some() {
        return Err(anyhow::anyhow!(
            "记忆有待审修订,请先处理修订: {}",
            entry.title
        ));
    }
    if entry_by_title(conn, project_id, title)?.is_some_and(|other| other.id != id) {
        return Err(anyhow::anyhow!("标题已被另一条记忆占用: {title}"));
    }
    Ok(entry)
}

/// `get`(已持锁)和公开的 `history`(自己上锁)共用的查询体,避免
/// `Mutex` 二次加锁死锁。
fn history_query(
    conn: &Connection,
    project_id: i64,
    memory_id: i64,
    limit: i64,
) -> Result<Vec<MemoryHistoryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, memory_id, changed_ms, changed_by, change_kind,
                title_snapshot, kind_snapshot, description_snapshot, body_snapshot
         FROM memory_history
         WHERE project_id = ?1 AND memory_id = ?2
         ORDER BY changed_ms DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![project_id, memory_id, limit], |r| {
        Ok(MemoryHistoryEntry {
            id: r.get(0)?,
            memory_id: r.get(1)?,
            changed_ms: r.get::<_, i64>(2)? as u64,
            changed_by: r.get(3)?,
            change_kind: r.get(4)?,
            title: r.get(5)?,
            kind: r.get(6)?,
            description: r.get(7)?,
            body: r.get(8)?,
        })
    })?;
    Ok(dozer_services::query_budget::collect(
        rows,
        |row: &MemoryHistoryEntry| {
            row.title.len()
                + row.kind.len()
                + row.description.len()
                + row.body.len()
                + row.changed_by.len()
                + row.change_kind.len()
        },
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl MemoryStore {
        /// 不核对版本的写入。
        fn write(
            &self,
            project_id: i64,
            title: &str,
            kind: &str,
            description: &str,
            body: &str,
            actor: &str,
        ) -> Result<MemoryDetail> {
            self.save(
                project_id,
                &MemoryWrite {
                    title: title.into(),
                    kind: kind.into(),
                    description: description.into(),
                    body: body.into(),
                    actor: actor.into(),
                    expected_ms: None,
                },
            )
        }
    }

    fn store() -> (tempfile::TempDir, MemoryStore) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        let store = MemoryStore::new(&db).unwrap();
        (dir, store)
    }

    #[test]
    fn write_creates_then_updates_same_title() {
        let (_dir, store) = store();
        let created = store
            .write(1, "标题A", "project", "desc", "正文一", "claude")
            .unwrap();
        assert_eq!(created.body, "正文一");
        assert_eq!(created.created_by, "claude");

        let updated = store
            .write(1, "标题A", "project", "desc2", "正文二", "user")
            .unwrap();
        assert_eq!(updated.id, created.id, "同标题应该更新同一条,不新建");
        assert_eq!(updated.body, "正文二");
        assert_eq!(updated.updated_by, "user");

        let listed = store.list(1).unwrap();
        assert_eq!(listed.len(), 1, "upsert 不应产生第二行");
    }

    #[test]
    fn write_records_history_for_create_and_update() {
        let (_dir, store) = store();
        store
            .write(1, "标题A", "project", "d", "v1", "claude")
            .unwrap();
        store
            .write(1, "标题A", "project", "d", "v2", "codebuddy")
            .unwrap();
        let detail = store.get(1, 1).unwrap();
        let history = store.history(1, detail.id, 10).unwrap();
        assert_eq!(history.len(), 2, "两次写入各留一条历史");
        // 倒序:最新的在前。
        assert_eq!(history[0].change_kind, "updated");
        assert_eq!(history[0].body, "v2");
        assert_eq!(history[0].changed_by, "codebuddy");
        assert_eq!(history[1].change_kind, "created");
        assert_eq!(history[1].body, "v1");
    }

    #[test]
    fn empty_title_is_a_valid_independent_key() {
        let (_dir, store) = store();
        let a = store
            .write(1, "", "project", "", "空标题的内容", "claude")
            .unwrap();
        let b = store
            .write(1, "标题B", "project", "", "另一条", "claude")
            .unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(store.list(1).unwrap().len(), 2);
        // 空标题第二次写入应该更新同一条(和非空标题的 upsert 语义一致),
        // 不会因为标题是空串就退化成每次都新建。
        let a2 = store
            .write(1, "", "project", "", "空标题改了", "claude")
            .unwrap();
        assert_eq!(a2.id, a.id);
        assert_eq!(
            store.list(1).unwrap().len(),
            2,
            "空标题的 upsert 不应产生第三行"
        );
    }

    #[test]
    fn delete_removes_row_but_history_survives() {
        let (_dir, store) = store();
        let created = store
            .write(1, "标题A", "project", "d", "v1", "claude")
            .unwrap();
        let version = store.get(1, created.id).unwrap().version_ms();
        assert!(
            store
                .delete(1, created.id, "user", Some(version + 1))
                .is_err()
        );
        store.delete(1, created.id, "user", Some(version)).unwrap();

        assert!(store.list(1).unwrap().is_empty());
        assert!(store.get(1, created.id).is_err(), "删除后 get 应该报不存在");

        let history = store.history(1, created.id, 10).unwrap();
        assert_eq!(history.len(), 2, "创建 + 删除各一条历史");
        assert_eq!(history[0].change_kind, "deleted");
        assert_eq!(history[0].changed_by, "user");
        assert_eq!(history[0].body, "v1", "删除快照存的是删除前的最后内容");
    }

    #[test]
    fn projects_are_isolated_for_title_get_and_delete() {
        let (_dir, store) = store();
        let a = store
            .write(1, "同名", "project", "", "项目1的内容", "claude")
            .unwrap();
        let b = store
            .write(2, "同名", "project", "", "项目2的内容", "claude")
            .unwrap();
        assert_ne!(a.id, b.id, "不同 project 下同标题不冲突");

        assert!(store.get(2, a.id).is_err(), "不能跨项目读到别的项目的记忆");
        assert!(
            store.delete(2, a.id, "user", None).is_err(),
            "不能跨项目删掉别的项目的记忆"
        );

        // 确认没有被误删。
        assert_eq!(store.get(1, a.id).unwrap().body, "项目1的内容");
    }

    #[test]
    fn get_and_delete_unknown_id_error() {
        let (_dir, store) = store();
        assert!(store.get(1, 999).is_err());
        assert!(store.delete(1, 999, "user", None).is_err());
    }

    #[test]
    fn list_orders_by_updated_ms_desc() {
        let (_dir, store) = store();
        let a = store
            .write(1, "先写的", "project", "", "v", "claude")
            .unwrap();
        let b = store
            .write(1, "后写的", "project", "", "v", "claude")
            .unwrap();
        let listed = store.list(1).unwrap();
        assert_eq!(listed[0].id, b.id, "最近更新的排最前");
        assert_eq!(listed[1].id, a.id);
    }

    /// 本次改动之前的建表语句(没有 review/来源/修订列),用来造存量库。
    const OLD_SCHEMA: &str = "CREATE TABLE memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id INTEGER NOT NULL,
            title TEXT NOT NULL,
            kind TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL,
            created_ms INTEGER NOT NULL,
            created_by TEXT NOT NULL,
            updated_ms INTEGER NOT NULL,
            updated_by TEXT NOT NULL
         );
         CREATE UNIQUE INDEX memories_project_title ON memories(project_id, title);
         INSERT INTO memories VALUES (1, 1, '人写的', 'project', 'd', 'b', 1, 'user', 1, 'user');
         INSERT INTO memories VALUES (2, 1, 'agent 写的', 'project', 'd', 'b', 1, 'claude', 1, 'claude');";

    fn mirror<'a>(agent: &'a str, path: &'a str, title: &'a str, body: &'a str) -> MirrorWrite<'a> {
        MirrorWrite {
            project_id: 1,
            agent,
            source_path: path,
            title,
            kind: "project",
            description: "d",
            body,
        }
    }

    /// 以当前显示的版本做裁示(面板的正常路径)。
    fn review(store: &MemoryStore, id: i64, action: ReviewAction) -> Result<MemoryDetail> {
        let current = store.get(1, id)?;
        store.review(1, id, action, current.version_ms())
    }

    fn save(
        store: &MemoryStore,
        body: &str,
        actor: &str,
        expected_ms: Option<u64>,
    ) -> Result<MemoryDetail> {
        store.save(
            1,
            &MemoryWrite {
                title: "t".into(),
                kind: "project".into(),
                description: "d".into(),
                body: body.into(),
                actor: actor.into(),
                expected_ms,
            },
        )
    }

    /// 人在详情页编辑标题为 `t` 的条目(面板的正常路径)。
    fn edit(store: &MemoryStore, body: &str) -> MemoryDetail {
        let id = store
            .list(1)
            .unwrap()
            .iter()
            .find(|m| m.title == "t")
            .unwrap()
            .id;
        let seen = store.get(1, id).unwrap().version_ms();
        save(store, body, "user", Some(seen)).unwrap()
    }

    fn write(store: &MemoryStore, body: &str, actor: &str) -> MemoryDetail {
        store.write(1, "t", "project", "d", body, actor).unwrap()
    }

    fn info(store: &MemoryStore, id: i64) -> MemoryInfo {
        store
            .list(1)
            .unwrap()
            .into_iter()
            .find(|m| m.id == id)
            .unwrap()
    }

    #[test]
    fn migration_marks_user_rows_confirmed_and_agent_rows_pending() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("old.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch(OLD_SCHEMA)
            .unwrap();

        {
            let store = MemoryStore::new(&db).unwrap();
            let user = store.get(1, 1).unwrap();
            assert_eq!(user.review_state, ReviewState::Confirmed);
            assert_eq!(user.source, MemorySource::User);
            let agent = store.get(1, 2).unwrap();
            assert_eq!(agent.review_state, ReviewState::Pending);
            assert_eq!(agent.source, MemorySource::Agent);
            review(&store, 1, ReviewAction::MarkObsolete).unwrap();
            review(&store, 2, ReviewAction::Confirm).unwrap();
        }

        let store = MemoryStore::new(&db).unwrap();
        assert_eq!(store.get(1, 1).unwrap().review_state, ReviewState::Obsolete);
        assert_eq!(
            store.get(1, 2).unwrap().review_state,
            ReviewState::Confirmed
        );
    }

    #[test]
    fn new_entries_get_state_and_source_from_the_writer() {
        let (_dir, store) = store();
        let u = store.write(1, "u", "project", "", "v", "user").unwrap();
        assert_eq!(
            (u.review_state, u.source),
            (ReviewState::Confirmed, MemorySource::User)
        );
        let a = store.write(1, "a", "project", "", "v", "claude").unwrap();
        assert_eq!(
            (a.review_state, a.source),
            (ReviewState::Pending, MemorySource::Agent)
        );
        store.mirror(mirror("claude", "/m.md", "m", "v")).unwrap();
        let m = store
            .list(1)
            .unwrap()
            .into_iter()
            .find(|x| x.title == "m")
            .unwrap();
        assert_eq!(
            (m.review_state, m.source, m.updated_by.as_str()),
            (ReviewState::Pending, MemorySource::Mirror, "claude")
        );
    }

    #[test]
    fn agent_write_over_confirmed_keeps_body_and_stores_revision() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        for state in [ReviewState::Confirmed, ReviewState::Rule] {
            if state == ReviewState::Rule {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute("UPDATE memories SET review_state = 'rule'", [])
                    .unwrap();
            }
            let body = format!("new {state:?}");
            let got = write(&store, &body, "claude");
            assert_eq!(got.body, "v1");
            assert_eq!(got.updated_by, "user");
            assert_eq!(got.review_state, state);
            let revision = got.revision.expect("应有待审修订");
            assert_eq!(
                (revision.body.as_str(), revision.by.as_str()),
                (&*body, "claude")
            );
            assert_eq!(store.get(1, id).unwrap().body, "v1");
            assert_eq!(store.get(1, id).unwrap().revision.unwrap().body, body);
            assert!(info(&store, id).has_revision);
            let history = store.history(1, id, 10).unwrap();
            assert!(
                history
                    .iter()
                    .any(|h| h.change_kind == "proposed" && h.body == body)
            );
        }
        assert_eq!(info(&store, id).update_count, 2);
    }

    #[test]
    fn identical_write_adds_no_history() {
        let (_dir, store) = store();
        let first = write(&store, "v1", "claude");
        write(&store, "v1", "codebuddy");
        edit(&store, "v1");
        assert_eq!(store.history(1, first.id, 10).unwrap().len(), 1);
        assert_eq!(info(&store, first.id).update_count, 0);
        assert_eq!(store.get(1, first.id).unwrap().updated_by, "claude");

        // 与现有修订相同也不写。
        review(&store, first.id, ReviewAction::Confirm).unwrap();
        write(&store, "v2", "claude");
        write(&store, "v2", "codebuddy");
        write(&store, "v1", "codebuddy");
        assert_eq!(store.history(1, first.id, 10).unwrap().len(), 2);
        assert_eq!(
            store.get(1, first.id).unwrap().revision.unwrap().by,
            "claude"
        );
    }

    #[test]
    fn user_write_edits_in_place_and_clears_revision() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        write(&store, "v2", "claude");
        // 人把修订内容原样写进去:正文要真的换掉。
        let got = edit(&store, "v2");
        assert_eq!(got.body, "v2");
        assert_eq!(got.review_state, ReviewState::Confirmed);
        assert_eq!(got.revision, None);
        assert!(!info(&store, id).has_revision);
    }

    #[test]
    fn changed_write_reopens_rejected_entry_unchanged_write_does_not() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "claude").id;
        for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
            let closed = review(&store, id, action).unwrap();
            let same = write(&store, &closed.body, "claude");
            assert_eq!(same.review_state, closed.review_state);
            let changed = write(&store, &format!("{}+", closed.body), "claude");
            assert_eq!(changed.review_state, ReviewState::Pending);
            assert_eq!(store.get(1, id).unwrap().body, changed.body);
        }
    }

    #[test]
    fn accept_revision_replaces_body_discard_drops_it() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        assert!(review(&store, id, ReviewAction::AcceptRevision).is_err());
        assert!(review(&store, id, ReviewAction::DiscardRevision).is_err());

        store
            .write(1, "t", "feedback", "d2", "v2", "claude")
            .unwrap();
        let got = review(&store, id, ReviewAction::AcceptRevision).unwrap();
        assert_eq!(
            (&*got.kind, &*got.description, &*got.body, &*got.updated_by),
            ("feedback", "d2", "v2", "claude")
        );
        assert_eq!(got.review_state, ReviewState::Confirmed);
        assert_eq!(got.revision, None);

        write(&store, "v3", "claude");
        let got = review(&store, id, ReviewAction::DiscardRevision).unwrap();
        assert_eq!(got.body, "v2");
        assert_eq!(got.revision, None);
    }

    #[test]
    fn reject_and_obsolete_drop_the_revision_and_review_is_project_scoped() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        write(&store, "v2", "claude");
        let ms = store.get(1, id).unwrap().updated_ms;
        assert!(store.review(2, id, ReviewAction::Reject, ms).is_err());
        let got = review(&store, id, ReviewAction::MarkObsolete).unwrap();
        assert_eq!(got.revision, None);
    }

    #[test]
    fn mirror_is_keyed_by_source_path_and_never_merges_by_title() {
        let (_dir, store) = store();
        let own = write(&store, "原文", "codebuddy");
        let created = store.mirror(mirror("claude", "/a.md", "t", "a")).unwrap();
        assert_eq!(created, MirrorOutcome::Created);
        store.mirror(mirror("claude", "/b.md", "t", "b")).unwrap();
        store.mirror(mirror("claude", "/c.md", "t", "c")).unwrap();
        let mut titles: Vec<_> = store
            .list(1)
            .unwrap()
            .into_iter()
            .map(|m| m.title)
            .collect();
        titles.sort();
        // 第一次撞名用不带序号的后缀,之后从 2 递增。
        assert_eq!(titles, ["t", "t (claude 2)", "t (claude 3)", "t (claude)"]);
        assert_eq!(store.get(1, own.id).unwrap().body, "原文");

        // 同路径:按路径找,改名不新建。
        let same = store.mirror(mirror("claude", "/a.md", "x", "a")).unwrap();
        assert_eq!(same, MirrorOutcome::Unchanged);
        let updated = store.mirror(mirror("claude", "/a.md", "t", "a2")).unwrap();
        assert_eq!(updated, MirrorOutcome::Updated);
        assert_eq!(store.list(1).unwrap().len(), 4);

        let id = store
            .list(1)
            .unwrap()
            .into_iter()
            .find(|m| m.title == "t (claude)")
            .unwrap()
            .id;
        assert_eq!(store.get(1, id).unwrap().body, "a2");
        review(&store, id, ReviewAction::Confirm).unwrap();
        let proposed = store.mirror(mirror("claude", "/a.md", "t", "a3")).unwrap();
        assert_eq!(proposed, MirrorOutcome::Proposed);
        let again = store.mirror(mirror("claude", "/a.md", "t", "a3")).unwrap();
        assert_eq!(again, MirrorOutcome::Unchanged);
        assert_eq!(store.get(1, id).unwrap().body, "a2");
    }

    /// 整行快照,用来断言一次同步什么都没碰。
    fn snapshot(store: &MemoryStore, id: i64) -> (MemoryDetail, MemoryInfo) {
        (store.get(1, id).unwrap(), info(store, id))
    }

    fn sync(store: &MemoryStore, body: &str) -> MirrorOutcome {
        store.mirror(mirror("claude", "/a.md", "t", body)).unwrap()
    }

    fn assert_sync_is_ignored(store: &MemoryStore, id: i64, body: &str) {
        let before = snapshot(store, id);
        assert_eq!(sync(store, body), MirrorOutcome::Unchanged);
        assert_eq!(snapshot(store, id), before);
    }

    #[test]
    fn resyncing_an_unchanged_file_never_undoes_a_human_decision() {
        let (_dir, store) = store();
        sync(&store, "file v1");
        let id = store.list(1).unwrap()[0].id;

        // 人改了待确认的同步条目。
        edit(&store, "human");
        assert_sync_is_ignored(&store, id, "file v1");

        // 人确认后又改了正文。
        review(&store, id, ReviewAction::Confirm).unwrap();
        edit(&store, "human 2");
        assert_sync_is_ignored(&store, id, "file v1");

        // 文件变了照常走修订;丢弃后同一文件不再提出。
        assert_eq!(sync(&store, "file v2"), MirrorOutcome::Proposed);
        review(&store, id, ReviewAction::DiscardRevision).unwrap();
        assert_sync_is_ignored(&store, id, "file v2");

        for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
            review(&store, id, action).unwrap();
            assert_sync_is_ignored(&store, id, "file v2");
        }
    }

    #[test]
    fn a_changed_file_updates_the_stored_hash() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let id = store.list(1).unwrap()[0].id;
        assert_eq!(sync(&store, "v2"), MirrorOutcome::Updated);
        edit(&store, "human");
        assert_sync_is_ignored(&store, id, "v2");
        // 改回旧内容也是一次变化。
        assert_eq!(sync(&store, "v1"), MirrorOutcome::Updated);
        assert_eq!(store.get(1, id).unwrap().body, "v1");
    }

    #[test]
    fn identical_agent_write_claims_a_pending_mirrored_entry() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let id = store.list(1).unwrap()[0].id;
        let (before, before_info) = snapshot(&store, id);

        // 人原样保存、同一文件再同步,都不让它变成 agent 来源。
        edit(&store, "v1");
        sync(&store, "v1");
        assert_eq!(store.get(1, id).unwrap().source, MemorySource::Mirror);

        let got = write(&store, "v1", "codebuddy");
        assert_eq!(got.source, MemorySource::Agent);
        let (after, after_info) = snapshot(&store, id);
        assert_eq!(
            after,
            MemoryDetail {
                source: MemorySource::Agent,
                ..before
            }
        );
        assert_eq!(
            after_info,
            MemoryInfo {
                source: MemorySource::Agent,
                ..before_info
            }
        );
        assert!(after_info.visible_to_agents());
    }

    #[test]
    fn identical_agent_write_leaves_a_rejected_mirrored_entry_alone() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let id = store.list(1).unwrap()[0].id;
        review(&store, id, ReviewAction::Reject).unwrap();
        assert_eq!(write(&store, "v1", "claude").source, MemorySource::Mirror);
    }

    fn set_state(store: &MemoryStore, state: &str) {
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE memories SET review_state = ?1", [state])
            .unwrap();
    }

    #[test]
    fn unreviewed_file_content_hides_a_claimed_entry_again() {
        for state in ["pending", "rejected", "obsolete"] {
            let (_dir, store) = store();
            sync(&store, "v1");
            let id = store.list(1).unwrap()[0].id;
            write(&store, "v1", "codebuddy");
            assert!(info(&store, id).visible_to_agents());
            set_state(&store, state);

            assert_eq!(sync(&store, "v2"), MirrorOutcome::Updated, "{state}");
            let got = info(&store, id);
            assert_eq!(got.source, MemorySource::Mirror, "{state}");
            assert!(!got.visible_to_agents(), "{state}");
        }
    }

    #[test]
    fn changed_mirror_write_reopens_a_rejected_entry_as_hidden() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let id = store.list(1).unwrap()[0].id;
        set_state(&store, "rejected");
        assert_eq!(sync(&store, "v2"), MirrorOutcome::Updated);
        let got = store.get(1, id).unwrap();
        assert_eq!(
            (got.review_state, got.source, got.body.as_str()),
            (ReviewState::Pending, MemorySource::Mirror, "v2")
        );
        assert!(!info(&store, id).visible_to_agents());
    }

    #[test]
    fn mirror_write_onto_a_rule_entry_is_a_proposal() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let id = store.list(1).unwrap()[0].id;
        set_state(&store, "rule");
        assert_eq!(sync(&store, "v2"), MirrorOutcome::Proposed);
        let got = store.get(1, id).unwrap();
        assert_eq!(
            (got.review_state, got.body.as_str()),
            (ReviewState::Rule, "v1")
        );
        assert_eq!(got.revision.unwrap().body, "v2");
    }

    #[test]
    fn user_edit_keeps_the_state_of_unconfirmed_entries() {
        for (name, state) in [
            ("pending", ReviewState::Pending),
            ("rejected", ReviewState::Rejected),
            ("obsolete", ReviewState::Obsolete),
        ] {
            let (_dir, store) = store();
            let id = write(&store, "v1", "claude").id;
            set_state(&store, name);
            let got = edit(&store, "v2");
            assert_eq!((got.review_state, got.body.as_str()), (state, "v2"));
            assert_eq!(got.source, MemorySource::Agent);
            assert_eq!(store.get(1, id).unwrap().review_state, state);
        }
    }

    #[test]
    fn opening_a_migrated_database_takes_no_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        drop(MemoryStore::new(&db).unwrap());
        let other = Connection::open(&db).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        MemoryStore::new(&db).expect("别人持写锁时也应能打开已迁移的库");
    }

    fn assert_stale(store: &MemoryStore, id: i64, action: ReviewAction, expected_ms: u64) {
        let before = snapshot(store, id);
        let err = store.review(1, id, action, expected_ms).unwrap_err();
        assert!(err.to_string().contains("请重新加载"), "{action:?}: {err}");
        assert_eq!(snapshot(store, id), before, "{action:?}");
    }

    fn tick() {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    #[test]
    fn review_of_a_stale_entry_changes_nothing() {
        let (_dir, store) = store();
        let seen = write(&store, "v1", "claude");
        tick();
        let now = write(&store, "v2", "claude");
        for action in [
            ReviewAction::Confirm,
            ReviewAction::Reject,
            ReviewAction::MarkObsolete,
        ] {
            assert_stale(&store, seen.id, action, seen.updated_ms);
        }
        let got = store
            .review(1, seen.id, ReviewAction::Confirm, now.updated_ms)
            .unwrap();
        assert_eq!(got.review_state, ReviewState::Confirmed);
    }

    #[test]
    fn review_of_a_replaced_revision_changes_nothing() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        let seen = write(&store, "v2", "claude").revision.unwrap();
        tick();
        let now = write(&store, "v3", "claude").revision.unwrap();
        for action in [ReviewAction::AcceptRevision, ReviewAction::DiscardRevision] {
            assert_stale(&store, id, action, seen.ms);
        }
        let got = store
            .review(1, id, ReviewAction::AcceptRevision, now.ms)
            .unwrap();
        assert_eq!(got.body, "v3");
        // 修订已经没了(别处处理过),同样算过期。
        assert_stale(&store, id, ReviewAction::DiscardRevision, now.ms);
    }

    #[test]
    fn rejecting_needs_the_pending_revision_to_have_been_seen() {
        for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
            let (_dir, store) = store();
            let seen = write(&store, "v1", "user");
            let proposed = write(&store, "v2", "claude");
            assert_eq!(
                proposed.updated_ms, seen.updated_ms,
                "提出修订不动现文的时间"
            );
            assert_stale(&store, seen.id, action, seen.updated_ms);
            let got = store
                .review(1, seen.id, action, proposed.version_ms())
                .unwrap();
            assert_eq!(got.revision, None);
        }
    }

    #[test]
    fn a_stale_edit_is_refused_and_writes_nothing() {
        let (_dir, store) = store();
        let seen = write(&store, "v1", "claude");
        let assert_refused = |expected: u64| {
            let before = snapshot(&store, seen.id);
            let err = save(&store, "human", "user", Some(expected)).unwrap_err();
            assert!(err.to_string().contains("请重新加载"), "{err}");
            assert_eq!(snapshot(&store, seen.id), before);
        };
        // 正文在编辑期间被改掉(同一毫秒内也要认得出来)。
        let now = write(&store, "v2", "claude");
        assert_refused(seen.updated_ms);
        // 编辑期间来了一份没看过的修订。
        review(&store, seen.id, ReviewAction::Confirm).unwrap();
        let first = write(&store, "v3", "claude").version_ms();
        assert_refused(now.updated_ms);
        // 看过的修订又被换掉。
        let second = write(&store, "v4", "claude").version_ms();
        assert_refused(first);

        let got = save(&store, "human", "user", Some(second)).unwrap();
        assert_eq!((got.body.as_str(), got.revision), ("human", None));

        // 条目已被删掉:编辑不会把它重新建出来。
        store.delete(1, seen.id, "user", None).unwrap();
        assert!(save(&store, "human 2", "user", Some(got.updated_ms)).is_err());
        assert!(store.list(1).unwrap().is_empty());
    }

    #[test]
    fn creating_over_an_unconfirmed_title_confirms_it() {
        for state in ["pending", "rejected", "obsolete"] {
            for body in ["v1", "human"] {
                let (_dir, store) = store();
                let id = write(&store, "v1", "claude").id;
                set_state(&store, state);
                let got = save(&store, body, "user", None).unwrap();
                assert_eq!(got.id, id);
                assert_eq!(
                    (got.review_state, got.body.as_str()),
                    (ReviewState::Confirmed, body),
                    "{state}"
                );
                assert_eq!(store.get(1, id).unwrap().review_state, got.review_state);
            }
        }
        let (_dir, store) = store();
        write(&store, "v1", "claude");
        set_state(&store, "rule");
        let got = save(&store, "human", "user", None).unwrap();
        assert_eq!(got.review_state, ReviewState::Rule);
    }

    #[test]
    fn creating_over_a_title_keeps_a_revision_the_human_never_saw() {
        let (_dir, store) = store();
        write(&store, "v1", "user");
        write(&store, "proposed", "claude");
        let got = save(&store, "human", "user", None).unwrap();
        assert_eq!(got.body, "human");
        assert_eq!(got.revision.unwrap().body, "proposed");
        // 写的就是修订的内容:修订已经落实,不必再留。
        assert_eq!(
            save(&store, "proposed", "user", None).unwrap().revision,
            None
        );
    }

    #[test]
    fn a_claimed_entry_still_knows_it_has_a_source_file() {
        let (_dir, store) = store();
        sync(&store, "v1");
        let claimed = write(&store, "v1", "codebuddy");
        assert_eq!(claimed.source, MemorySource::Agent);
        assert!(claimed.has_source_file);
        assert!(store.get(1, claimed.id).unwrap().has_source_file);
        let own = store.write(1, "own", "project", "", "x", "claude").unwrap();
        assert!(!own.has_source_file);
    }

    #[test]
    fn agent_view_drops_hidden_entries_revisions_and_history_content() {
        let (_dir, store) = store();
        sync(&store, "secret v1");
        let id = store.list(1).unwrap()[0].id;
        assert!(store.list_for_agents(1).unwrap().is_empty());
        let hidden = store.get_for_agents(1, id).unwrap_err().to_string();
        let missing = store.get_for_agents(1, 999).unwrap_err().to_string();
        assert_eq!(hidden, missing.replace("999", &id.to_string()));

        // 人改写后确认,再来一份修订:正文可见,没被看过的内容都不带。
        edit(&store, "public");
        review(&store, id, ReviewAction::Confirm).unwrap();
        sync(&store, "secret v2");
        assert_eq!(store.list_for_agents(1).unwrap().len(), 1);
        let got = store.get_for_agents(1, id).unwrap();
        assert_eq!((got.body.as_str(), &got.revision), ("public", &None));
        assert!(!format!("{got:?}").contains("secret"), "{got:?}");
        let kinds: Vec<_> = got.history.iter().map(|h| h.change_kind.as_str()).collect();
        assert_eq!(kinds, ["proposed", "updated", "created"]);
        assert!(
            got.history
                .iter()
                .all(|h| h.changed_ms > 0 && !h.changed_by.is_empty())
        );
        assert!(format!("{:?}", store.get(1, id).unwrap()).contains("secret v2"));
    }

    #[test]
    fn agent_write_by_title_takes_over_a_mirrored_entry() {
        let (_dir, store) = store();
        store.mirror(mirror("claude", "/a.md", "t", "a")).unwrap();
        let got = write(&store, "b", "codebuddy");
        assert_eq!(got.source, MemorySource::Agent);
        assert_eq!(store.get(1, got.id).unwrap().source, MemorySource::Agent);
    }

    fn link(uuid: &str) -> RuleLink {
        RuleLink {
            uuid: uuid.into(),
            hash: format!("hash-{uuid}"),
        }
    }

    fn promote(store: &MemoryStore, id: i64, title: &str, body: &str) -> Result<MemoryDetail> {
        let seen = store.get(1, id)?.version_ms();
        store.set_rule(1, id, seen, title, body, &link("u1"))
    }

    /// 整张表(含链接与历史行数),用来断言拒绝时什么都没写。
    fn dump(store: &MemoryStore) -> Vec<String> {
        let conn = store.conn.lock().unwrap();
        let mut out = Vec::new();
        for table in ["memories", "memory_history"] {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
                .unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    let values = (0..n)
                        .map(|i| r.get::<_, rusqlite::types::Value>(i))
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(format!("{values:?}"))
                })
                .unwrap();
            out.extend(rows.map(|r| r.unwrap()));
        }
        out
    }

    #[test]
    fn set_rule_from_confirmed_and_pending_links_and_marks_rule() {
        for actor in ["user", "claude"] {
            let (_dir, store) = store();
            let before = write(&store, "v1", actor);
            let seen = before.version_ms();
            store
                .check_set_rule(1, before.id, seen, "规则标题")
                .unwrap();
            assert_eq!(store.rule_link(1, before.id).unwrap(), None);

            let got = promote(&store, before.id, "规则标题", "规则正文").unwrap();
            assert_eq!(
                (got.review_state, got.title.as_str(), got.body.as_str()),
                (ReviewState::Rule, "规则标题", "规则正文"),
                "{actor}"
            );
            assert_eq!(
                (got.kind.as_str(), got.description.as_str()),
                ("project", "d")
            );
            assert_eq!(got.updated_by, "user");
            assert!(got.version_ms() > seen, "正文变了,版本号要跟着变");
            assert_eq!(store.get(1, got.id).unwrap(), got);
            assert_eq!(got.history[0].title, "规则标题");
            assert_eq!(got.history[0].body, "规则正文");
            assert_eq!(got.history.len(), 2);
            assert_eq!(store.rule_link(1, got.id).unwrap(), Some(link("u1")));
            assert_eq!(store.rule_links(1).unwrap(), [(got.id, link("u1"))]);
            assert_eq!(store.rule_link(2, got.id).unwrap(), None);
            assert!(store.rule_links(2).unwrap().is_empty());

            // 已是规则的条目可以再次写入(处理漂移、人改规则)。
            let again = store
                .set_rule(
                    1,
                    got.id,
                    got.version_ms(),
                    "规则标题",
                    "新正文",
                    &link("u2"),
                )
                .unwrap();
            assert_eq!(again.body, "新正文");
            assert_eq!(store.rule_link(1, got.id).unwrap(), Some(link("u2")));
        }
    }

    #[test]
    fn set_rule_refuses_stale_version_pending_revision_and_title_collision() {
        let (_dir, store) = store();
        let entry = write(&store, "v1", "user");
        let other = store
            .write(1, "别人的", "project", "", "x", "user")
            .unwrap();
        let seen = entry.version_ms();

        let assert_refused = |id: i64, expected_ms: u64, title: &str, needle: &str| {
            let before = dump(&store);
            let checked = store
                .check_set_rule(1, id, expected_ms, title)
                .unwrap_err()
                .to_string();
            let set = store
                .set_rule(1, id, expected_ms, title, "body", &link("u1"))
                .unwrap_err()
                .to_string();
            assert!(checked.contains(needle), "{checked}");
            assert_eq!(checked, set);
            assert_eq!(dump(&store), before, "{needle}");
        };
        assert_refused(entry.id, seen + 1, "t", "请重新加载");
        assert_refused(entry.id, seen, &other.title, "已被另一条记忆占用");
        assert_refused(999, seen, "t", "记忆不存在");
        let revised = write(&store, "v2", "claude");
        assert_refused(entry.id, seen, "t", "请重新加载");
        assert_refused(entry.id, revised.version_ms(), "t", "待审修订");
        assert!(store.check_set_rule(2, entry.id, seen, "t").is_err());

        // 驳回与过时不动版本号,人在那之前看到的版本也不能把条目救回来。
        review(&store, entry.id, ReviewAction::DiscardRevision).unwrap();
        for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
            let before_review = store.get(1, entry.id).unwrap().version_ms();
            let closed = review(&store, entry.id, action).unwrap();
            assert_eq!(closed.version_ms(), before_review);
            assert_refused(entry.id, before_review, "t", "已驳回或过时");
            review(&store, entry.id, ReviewAction::Confirm).unwrap();
        }
    }

    #[test]
    fn clear_rule_returns_to_confirmed_without_link() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        let seen = store.get(1, id).unwrap().version_ms();
        assert!(store.clear_rule(1, id, seen).is_err(), "不是规则");

        let rule = promote(&store, id, "t", "v2").unwrap();
        let before = dump(&store);
        assert!(store.clear_rule(1, id, rule.version_ms() + 1).is_err());
        assert!(store.clear_rule(2, id, rule.version_ms()).is_err());
        assert_eq!(dump(&store), before);

        // 带待审修订也能降级,修订原样留着。
        let revised = write(&store, "v3", "claude");
        let got = store.clear_rule(1, id, revised.version_ms()).unwrap();
        assert_eq!(
            (got.review_state, got.body.as_str()),
            (ReviewState::Confirmed, "v2")
        );
        assert_eq!(got.revision.unwrap().body, "v3");
        assert_eq!(store.rule_link(1, id).unwrap(), None);
        assert!(store.rule_links(1).unwrap().is_empty());
    }

    #[test]
    fn reject_and_obsolete_drop_the_link() {
        for action in [ReviewAction::Reject, ReviewAction::MarkObsolete] {
            let (_dir, store) = store();
            let id = write(&store, "v1", "user").id;
            promote(&store, id, "t", "v1").unwrap();
            review(&store, id, action).unwrap();
            assert_eq!(store.rule_link(1, id).unwrap(), None, "{action:?}");
        }
    }

    #[test]
    fn other_review_actions_keep_a_rule_and_its_link() {
        let (_dir, store) = store();
        let id = write(&store, "v1", "user").id;
        promote(&store, id, "t", "v1").unwrap();
        // 降级只能走 `clear_rule`:确认不能把规则悄悄变回已确认。
        let got = review(&store, id, ReviewAction::Confirm).unwrap();
        assert_eq!(got.review_state, ReviewState::Rule);
        for action in [ReviewAction::AcceptRevision, ReviewAction::DiscardRevision] {
            write(&store, &format!("{action:?}"), "claude");
            let got = review(&store, id, action).unwrap();
            assert_eq!(got.review_state, ReviewState::Rule);
        }
        assert_eq!(store.rule_link(1, id).unwrap(), Some(link("u1")));
    }

    #[test]
    fn a_rule_is_found_by_title_and_its_hash_updated_alone() {
        let (_d, store) = store();
        let id = write(&store, "b", "user").id;
        let title = store.get(1, id).unwrap().title;
        assert_eq!(store.rule_id_by_title(1, &title).unwrap(), None);
        assert!(store.set_rule_hash(1, id, "h2").is_err());
        promote(&store, id, &title, "b").unwrap();
        let before = store.get(1, id).unwrap();
        assert_eq!(store.rule_id_by_title(1, &title).unwrap(), Some(id));
        assert_eq!(store.rule_id_by_title(2, &title).unwrap(), None);
        assert!(store.set_rule_hash(2, id, "h2").is_err());
        store.set_rule_hash(1, id, "h2").unwrap();
        assert_eq!(store.rule_link(1, id).unwrap().unwrap().hash, "h2");
        assert_eq!(store.get(1, id).unwrap(), before);
    }

    #[test]
    fn adding_rule_columns_keeps_existing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        let before = {
            let store = MemoryStore::new(&db).unwrap();
            let id = write(&store, "v1", "claude").id;
            review(&store, id, ReviewAction::Confirm).unwrap();
            write(&store, "v2", "claude");
            store.get(1, id).unwrap()
        };
        // 造出一期结构的库。
        Connection::open(&db)
            .unwrap()
            .execute_batch(
                "ALTER TABLE memories DROP COLUMN rule_uuid;
                 ALTER TABLE memories DROP COLUMN rule_hash;",
            )
            .unwrap();

        let store = MemoryStore::new(&db).unwrap();
        assert_eq!(store.get(1, before.id).unwrap(), before);
        assert_eq!(store.rule_link(1, before.id).unwrap(), None);
    }

    #[test]
    fn hidden_states_are_not_visible_to_agents() {
        use MemorySource::{Agent, Mirror, User};
        use ReviewState::{Confirmed, Obsolete, Pending, Rejected, Rule};
        for source in [Agent, Mirror, User] {
            assert!(!dozer_model::visible_to_agents(Rejected, source));
            assert!(!dozer_model::visible_to_agents(Obsolete, source));
            assert!(dozer_model::visible_to_agents(Confirmed, source));
            assert!(dozer_model::visible_to_agents(Rule, source));
        }
        assert!(!dozer_model::visible_to_agents(Pending, Mirror));
        assert!(dozer_model::visible_to_agents(Pending, Agent));

        let (_dir, store) = store();
        store.mirror(mirror("claude", "/a.md", "m", "a")).unwrap();
        assert!(!store.list(1).unwrap()[0].visible_to_agents());
    }
}
