//! agent 对话/用量摄取管线(spec 2026-08-20)。

mod bounded;
pub mod metrics;
pub mod parse;
pub mod scan;

use anyhow::{Context, Result};
use dozer_core::protocol::AgentKind;
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

dozer_core::scope!(LOG, module, "transcripts");

/// 从 transcript 文件路径派生 `conversation_id`(即文件名去掉扩展名)。
/// 注意 stem 只是“候选 id”:journal 三家(opencode/goose/aider)的 stem 是
/// dozer 会话 id,同一会话在多个项目目录下各写一份同名文件,stem 撞名时
/// 实际 id 由 `resolve_conversation_id` 决定(带 `@<项目目录 key>` 后缀)。
/// `ingest_session` 与 `dozerd::server` 的 `RecordSessionSummary`/
/// `CloseWithSummary` 处理器共用同一份派生逻辑,避免各自写一份、两处
/// 拼写分叉(2026-08-27 修正)。
pub fn conversation_id_for_path(file_path: &Path) -> Option<String> {
    file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(String::from)
}

/// 读 Codex rollout 文件头部的 `session_meta` 行,取出这个会话的项目 cwd。
/// Codex 不按项目建目录(见 `dozer_core::agent_paths::codex_sessions_dir_in`
/// 注释),项目归属只有这一个来源,所以"摄取时落库"(`ingest_session`)和
/// "按项目发现文件"(`scan::discover_project_transcript_files_in`)两条路都
/// 得靠它。
///
/// 只读文件头几行(`session_meta` 实测恒为第一行,留点余量),不为了拿 cwd 把
/// 十几 MB 的 rollout 整份读一遍;也刻意**不**走 `parsed_offset` 增量窗口——
/// 续摄取时 `session_meta` 早就不在窗口里了。
pub(crate) fn codex_session_cwd(file_path: &Path) -> Option<String> {
    const MAX_HEAD_LINES: usize = 8;
    let file = std::fs::File::open(file_path).ok()?;
    for line in std::io::BufReader::new(file.take((8 * 1024 * 1024) as u64))
        .lines()
        .take(MAX_HEAD_LINES)
    {
        let Ok(line) = line else {
            return None;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some("session_meta") {
            return v
                .get("payload")
                .and_then(|p| p.get("cwd"))
                .and_then(|c| c.as_str())
                .map(str::to_string);
        }
    }
    None
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 判定一份 transcript 文件该落在哪个 conversation_id 上。优先级:
/// 1. transcript_sources 已把该 id 注册给这个来源(source_key 完全相等)
///    ——续摄取、以及 journal 撞名回退后的后续批次都走这里;
/// 2. 老库数据(transcript_sources 表出现之前的行)靠 conversations.file_path
///    与本次文件路径相等认领——那些年月 stem 不会撞名,不认领会把同一份
///    文件重摄成两行;
/// 3. 两个表里都没有该 id 的行(全新来源)——注册 stem;
/// 4. stem 被别的来源占用——journal 三家(stem = dozer 会话 id,跨项目
///    目录同名是常态)回退到带项目目录 key 的限定 id,其余 agent 视为身份
///    冲突报错(rollout/claude 等 stem 天然唯一,撞名意味着数据异常)。
fn resolve_conversation_id(
    conn: &Connection,
    stem: &str,
    journal_key: Option<&str>,
    source_key: &str,
    file_path: &str,
) -> Result<String> {
    let source: Option<String> = conn
        .query_row(
            "SELECT source_key FROM transcript_sources WHERE conversation_id = ?1",
            [stem],
            |row| row.get(0),
        )
        .optional()?;
    let conv: Option<String> = conn
        .query_row(
            "SELECT file_path FROM conversations WHERE conversation_id = ?1",
            [stem],
            |row| row.get(0),
        )
        .optional()?;
    if source.as_deref() == Some(source_key)
        || (source.is_none() && conv.as_deref() == Some(file_path))
    {
        return Ok(stem.to_string());
    }
    if source.is_none() && conv.is_none() {
        return Ok(stem.to_string());
    }
    let Some(key) = journal_key else {
        anyhow::bail!(
            "transcript identity collision: conversation id already belongs to another source"
        );
    };
    let qualified = format!("{stem}@{key}");
    let source: Option<String> = conn
        .query_row(
            "SELECT source_key FROM transcript_sources WHERE conversation_id = ?1",
            [&qualified],
            |row| row.get(0),
        )
        .optional()?;
    let conv: Option<String> = conn
        .query_row(
            "SELECT file_path FROM conversations WHERE conversation_id = ?1",
            [&qualified],
            |row| row.get(0),
        )
        .optional()?;
    if source.as_deref() == Some(source_key)
        || (source.is_none() && conv.as_deref() == Some(file_path))
    {
        return Ok(qualified);
    }
    if source.is_none() && conv.is_none() {
        return Ok(qualified);
    }
    anyhow::bail!(
        "transcript identity collision: conversation id already belongs to another source"
    )
}

fn agent_to_str(a: AgentKind) -> &'static str {
    match a {
        // 历史写法,与 `label()` 的 "shell" 不同,保持以兼容已有库。
        AgentKind::Unknown => "unknown",
        other => other.label(),
    }
}

fn agent_from_str(s: &str) -> AgentKind {
    AgentKind::from_label(s).unwrap_or(AgentKind::Unknown)
}

/// 一条要落库的任务回合。`conversation_id`/`project_dir`/`task_title`/`role`/
/// `content` 五个 `&str` 相邻,位置参数极易串位,故具名。
pub(crate) struct TaskTurn<'a> {
    pub conversation_id: &'a str,
    pub agent: AgentKind,
    pub project_dir: &'a str,
    pub task_title: &'a str,
    pub role: &'a str,
    pub content: &'a str,
    pub is_error: bool,
}

/// 在调用方的事务里追加一条任务回合(conversations upsert + turn + 计数)。
/// `record_task_turns` 与 attempt 成功/失败落库共用,保证“回合 + attempt
/// 状态”可以在同一个 SQLite 事务里提交。
pub(crate) fn append_task_turn_tx(
    tx: &rusqlite::Transaction<'_>,
    turn: TaskTurn<'_>,
) -> anyhow::Result<()> {
    let TaskTurn {
        conversation_id,
        agent,
        project_dir,
        task_title,
        role,
        content,
        is_error,
    } = turn;
    let now = now_ms() as i64;
    tx.execute(
        "INSERT INTO conversations
         (conversation_id, agent_kind, dir, file_path, title, first_ts, last_ts,
          turn_count, parsed_offset, file_size_at_parse, cwd)
         VALUES (?1,?2,?3,'',?4,?5,?5,0,0,0,?3)
         ON CONFLICT(conversation_id) DO NOTHING",
        params![
            conversation_id,
            agent_to_str(agent),
            project_dir,
            task_title,
            now
        ],
    )?;
    let turn_index: i64 = tx.query_row(
        "SELECT COALESCE(MAX(turn_index), -1) + 1 FROM conversation_turns
         WHERE conversation_id = ?1",
        [conversation_id],
        |row| row.get(0),
    )?;
    let message_key = format!("{conversation_id}:{turn_index}");
    tx.execute(
        "INSERT INTO conversation_turns
         (conversation_id, turn_index, message_key, role, content, tools_summary,
          thinking, ts, tool_calls, mutating_tool_calls, files_touched,
          tokens_in, tokens_out, tokens_cache_read, tokens_cache_write, raw_json,
          is_error)
         VALUES (?1,?2,?3,?4,?5,'[]',0,?6,0,0,'[]',0,0,0,0,'{}',?7)",
        params![
            conversation_id,
            turn_index,
            message_key,
            role,
            content,
            now,
            i64::from(is_error)
        ],
    )?;
    let turn_count: u32 = tx.query_row(
        "SELECT COUNT(*) FROM conversation_turns WHERE conversation_id = ?1",
        [conversation_id],
        |row| row.get(0),
    )?;
    tx.execute(
        "UPDATE conversations SET last_ts = ?1, turn_count = ?2 WHERE conversation_id = ?3",
        params![now, turn_count, conversation_id],
    )?;
    Ok(())
}

/// `list_conversations_in` 两个查询分支(按 `dir` 的四家 / 按 `cwd` 的 Codex)
/// 共用的 SELECT 列表与行映射——列顺序两边必须一致,合成一份常量避免漂移。
const CONVERSATION_SUMMARY_COLUMNS: &str =
    "conversation_id, agent_kind, file_path, title, first_ts, last_ts, turn_count";

fn conversation_summary_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<dozer_core::protocol::ConversationSummary> {
    let agent_kind: String = row.get(1)?;
    Ok(dozer_core::protocol::ConversationSummary {
        conversation_id: row.get(0)?,
        agent: agent_from_str(&agent_kind),
        file_path: row.get(2)?,
        title: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        first_ts: row.get(4)?,
        last_ts: row.get(5)?,
        turn_count: row.get(6)?,
    })
}

pub struct TranscriptStore {
    pub ingestion: std::sync::OnceLock<crate::ingestion::Ingestion>,
    #[cfg(test)]
    parse_observer: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    conn: Mutex<Connection>,
    metrics: metrics::Metrics,
    ingest_locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

impl TranscriptStore {
    pub fn metrics(&self) -> metrics::Snapshot {
        self.metrics.snapshot()
    }

    pub fn ingestion(self: &std::sync::Arc<Self>) -> &crate::ingestion::Ingestion {
        self.ingestion
            .get_or_init(|| crate::ingestion::Ingestion::start(std::sync::Arc::downgrade(self)))
    }

    /// Import conversations from Codex's paginated SQLite history (Codex 0.16x+).
    ///
    /// Recent Codex builds keep `~/.codex/sessions` empty and store thread metadata
    /// and rendered history in `state_N.sqlite` / `thread_history_N.sqlite`.
    /// Keeping this reader here (rather than teaching the UI about Codex-private
    /// storage) preserves the existing conversations/usage query contract.
    ///
    /// rollout JSONL 仍然存在时(当前 Codex 版本两者并存,2026-10 实测)以
    /// JSONL 为准——它是唯一有 input/cache 拆分的精确口径;threads.id 键下的
    /// 重复会话行(旧版本本函数落下的)会被清掉。JSONL 缺失才退回
    /// `threads.tokens_used` 总量兜底。
    pub fn ingest_codex_sqlite(&self, cwd: Option<&str>) -> Result<u32> {
        self.ingest_codex_sqlite_in(&dozer_core::agent_paths::home_dir(), cwd)
    }

    fn ingest_codex_sqlite_in(&self, home: &Path, cwd: Option<&str>) -> Result<u32> {
        use rusqlite::OpenFlags;

        fn newest_numbered_db(root: &Path, prefix: &str) -> Option<std::path::PathBuf> {
            std::fs::read_dir(root)
                .ok()?
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter_map(|path| {
                    let name = path.file_name()?.to_str()?;
                    let version = name
                        .strip_prefix(prefix)?
                        .strip_suffix(".sqlite")?
                        .parse::<u64>()
                        .ok()?;
                    Some((version, path))
                })
                .max_by_key(|(version, _)| *version)
                .map(|(_, path)| path)
        }

        let codex = home.join(".codex");
        let Some(state_path) = newest_numbered_db(&codex, "state_") else {
            return Ok(0);
        };
        let Some(history_path) = newest_numbered_db(&codex, "thread_history_") else {
            return Ok(0);
        };
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let state = Connection::open_with_flags(&state_path, flags)
            .with_context(|| format!("打开 Codex 状态库失败: {}", state_path.display()))?;
        let history = Connection::open_with_flags(&history_path, flags)
            .with_context(|| format!("打开 Codex 历史库失败: {}", history_path.display()))?;

        // 注意这里**不过滤 archived**：归档线程同样可能是旧版本 sqlite 路径
        // 留下的重复会话行的来源,清理逻辑(见循环内)对它们也要生效;只是
        // 归档线程不再走 tokens_used 兜底导入。
        // thread_source 是子代理(collab)线程的权威标记(实测 2026-11 本机
        // state_5:值域 user/subagent/空);老版本库没有这一列时以空串处理,
        // 不让缺列拖垮整个 Codex 导入。
        let has_thread_source: bool = state
            .prepare("SELECT 1 FROM pragma_table_info('threads') WHERE name = 'thread_source'")?
            .exists([])?;
        let source_column = if has_thread_source {
            ", thread_source"
        } else {
            ", ''"
        };
        let sql = if cwd.is_some() {
            format!(
                "SELECT id, cwd, title, created_at, updated_at, tokens_used, rollout_path, archived{source_column}
                 FROM threads WHERE cwd = ?1 ORDER BY updated_at"
            )
        } else {
            format!(
                "SELECT id, cwd, title, created_at, updated_at, tokens_used, rollout_path, archived{source_column}
                 FROM threads ORDER BY updated_at"
            )
        };
        let mut stmt = state.prepare(sql.as_str())?;
        let map_thread = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, u64>(3)?,
                row.get::<_, u64>(4)?,
                row.get::<_, u64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, u64>(7)?,
                row.get::<_, String>(8)?,
            ))
        };
        let threads = if let Some(cwd) = cwd {
            stmt.query_map([cwd], map_thread)?
        } else {
            stmt.query_map([], map_thread)?
        };

        let mut imported = 0u32;
        for thread in threads {
            if self.ingestion.get().is_some_and(|w| w.stopped()) {
                anyhow::bail!("Codex import cancelled");
            }
            let (
                id,
                thread_cwd,
                title,
                created,
                updated,
                tokens_used,
                rollout_path,
                archived,
                thread_source,
            ) = thread?;
            let subagent = thread_source == "subagent";
            // Codex(2026-10 实测,rollout JSONL 与 state_N.sqlite 并存写入)
            // 把逐次 API 用量的**精确拆分**(`token_usage_record` 行:
            // input/cache_read/cache_write/output 互不重叠)写进 rollout,
            // 而 `threads.tokens_used` 只是含缓存命中在内的总量。总量塞进
            // tokens_in 会让 Input/Output 虚高、Cache 归零,且本函数用
            // threads.id 当 conversation_id、rollout 摄取用文件名 stem,同一
            // 会话会落成两行被用量汇总双重计入(2026-10-08 用户报告)。
            // rollout 文件还在时一律走 JSONL 增量摄取,并清掉旧版本落在
            // threads.id 键下的重复行;文件不在了才退回 tokens_used 兜底。
            let rollout_file = std::path::Path::new(&rollout_path);
            if rollout_file.is_file() && self.ingest_session(AgentKind::Codex, rollout_file).is_ok()
            {
                // 子代理线程的 rollout 双生行也要打上 is_subagent(state 库是
                // 权威来源,兜住标记还没落到首批里的窗口)。
                if subagent && let Some(twin) = conversation_id_for_path(rollout_file) {
                    let conn = self.conn.lock_recover("transcripts.db");
                    conn.execute(
                        "UPDATE conversations SET is_subagent = 1 WHERE conversation_id = ?1",
                        [&twin],
                    )?;
                }
                // twin(文件名 stem 会话)真拿到了 token 拆分行,或线程自身
                // 也没有任何用量(启动即弃的空会话,tokens_used 为 0)时,
                // UUID 键的重复行没有增量价值——清掉且不再导入。极端情形
                // (rollout 无 usage 行但 threads 有总量)保留兜底,不丢总量口径。
                let twin_id = conversation_id_for_path(rollout_file);
                let twin_has_usage = twin_id.is_some_and(|stem| {
                    let conn = self.conn.lock_recover("transcripts.db");
                    conn.query_row(
                        "SELECT 1 FROM conversation_turns
                         WHERE conversation_id = ?1 AND role = 'token_usage' LIMIT 1",
                        [&stem],
                        |_| Ok(()),
                    )
                    .optional()
                    .unwrap_or(None)
                    .is_some()
                });
                if twin_has_usage || tokens_used == 0 {
                    let mut conn = self.conn.lock_recover("transcripts.db");
                    let tx = conn.transaction()?;
                    tx.execute(
                        "DELETE FROM conversation_turns WHERE conversation_id = ?1",
                        [&id],
                    )?;
                    tx.execute(
                        "DELETE FROM conversations WHERE conversation_id = ?1",
                        [&id],
                    )?;
                    tx.commit()?;
                    imported += 1;
                    continue;
                }
            }
            if archived != 0 {
                continue;
            }
            let (item_count,item_bytes):(u64,u64)=history.query_row("SELECT COUNT(*),COALESCE(SUM(length(CAST(item_json AS BLOB))),0) FROM thread_items WHERE thread_id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            anyhow::ensure!(
                item_count <= 100_000 && item_bytes <= 8 * 1024 * 1024,
                "Limit: Codex SQLite thread exceeds import budget"
            );
            let mut item_stmt = history.prepare(
                "SELECT item_id, created_at_ms, item_type, item_json
                 FROM thread_items WHERE thread_id = ?1 ORDER BY rollout_ordinal",
            )?;
            let items = item_stmt.query_map([&id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            let mut turns = Vec::new();
            for item in items {
                let (item_id, ts, item_type, raw_json) = item?;
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw_json) else {
                    continue;
                };
                let (role, content, tool_calls, mutating, files) = match item_type.as_str() {
                    "userMessage" => {
                        let text = value
                            .get("content")
                            .and_then(|v| v.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|b| b.get("text").and_then(|v| v.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if text.trim().is_empty() {
                            continue;
                        }
                        ("human", text, 0, 0, Vec::new())
                    }
                    "agentMessage" => {
                        let text = value.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        if text.trim().is_empty() {
                            continue;
                        }
                        ("ai", text.to_string(), 0, 0, Vec::new())
                    }
                    "commandExecution" => {
                        let command = value.get("command").and_then(|v| v.as_str()).unwrap_or("");
                        ("ai", String::new(), 1, 0, Vec::from([command.to_string()]))
                    }
                    "fileChange" => {
                        let files = value
                            .get("changes")
                            .and_then(|v| v.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|change| change.get("path").and_then(|v| v.as_str()))
                            .map(str::to_string)
                            .collect::<Vec<_>>();
                        ("ai", String::new(), 1, 1, files)
                    }
                    _ => continue,
                };
                turns.push(parse::ParsedTurn {
                    message_key: item_id,
                    role: role.into(),
                    content,
                    tool_calls,
                    mutating_tool_calls: mutating,
                    files_touched: files,
                    ts: Some(ts),
                    raw_json,
                    ..Default::default()
                });
            }
            // The paginated history DB does not expose the old per-response token
            // breakdown. Preserve Codex's authoritative thread total as one usage
            // row so totals continue to work without inventing an input/output split.
            turns.push(parse::ParsedTurn {
                message_key: format!("codex-sqlite-usage:{id}"),
                role: "token_usage".into(),
                tokens_in: tokens_used,
                ts: Some(updated.saturating_mul(1000)),
                raw_json: "{\"type\":\"codex_sqlite_usage\"}".into(),
                ..Default::default()
            });

            let mut conn = self.conn.lock_recover("transcripts.db");
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM conversation_turns WHERE conversation_id = ?1",
                [&id],
            )?;
            for (index, turn) in turns.iter().enumerate() {
                tx.execute(
                    "INSERT INTO conversation_turns
                     (conversation_id, turn_index, message_key, role, content, tools_summary,
                      thinking, ts, tool_calls, mutating_tool_calls, files_touched,
                      tokens_in, tokens_out, tokens_cache_read, tokens_cache_write, raw_json, is_error)
                     VALUES (?1,?2,?3,?4,?5,'[]',0,?6,?7,?8,?9,?10,0,0,0,?11,0)",
                    params![id, index as i64, turn.message_key, turn.role, turn.content,
                        turn.ts, turn.tool_calls, turn.mutating_tool_calls,
                        serde_json::to_string(&turn.files_touched).unwrap_or_else(|_| "[]".into()),
                        turn.tokens_in, turn.raw_json],
                )?;
            }
            tx.execute(
                "INSERT INTO conversations
                 (conversation_id,agent_kind,dir,file_path,title,first_ts,last_ts,turn_count,
                  parsed_offset,file_size_at_parse,cwd,is_subagent)
                 VALUES (?1,'codex','',?2,?3,?4,?5,?6,0,0,?7,?8)
                 ON CONFLICT(conversation_id) DO UPDATE SET agent_kind='codex', file_path=excluded.file_path,
                    title=excluded.title, first_ts=excluded.first_ts, last_ts=excluded.last_ts,
                    turn_count=excluded.turn_count, cwd=excluded.cwd,
                    is_subagent=excluded.is_subagent",
                params![id, rollout_path, title, created.saturating_mul(1000),
                    updated.saturating_mul(1000), turns.len() as u32, thread_cwd,
                    i64::from(subagent)],
            )?;
            tx.commit()?;
            imported += 1;
        }
        Ok(imported)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("建库目录")?;
        }
        let conn = Connection::open(path).context("打开 SQLite")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversations (
                conversation_id TEXT PRIMARY KEY,
                agent_kind TEXT NOT NULL,
                dir TEXT NOT NULL,
                file_path TEXT NOT NULL,
                title TEXT,
                first_ts INTEGER NOT NULL,
                last_ts INTEGER NOT NULL,
                turn_count INTEGER NOT NULL DEFAULT 0,
                parsed_offset INTEGER NOT NULL DEFAULT 0,
                file_size_at_parse INTEGER NOT NULL DEFAULT 0,
                cwd TEXT,
                is_subagent INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_conversations_dir ON conversations(dir);
            CREATE TABLE IF NOT EXISTS conversation_turns (
                conversation_id TEXT NOT NULL,
                turn_index INTEGER NOT NULL,
                message_key TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                tools_summary TEXT NOT NULL DEFAULT '[]',
                thinking INTEGER NOT NULL DEFAULT 0,
                ts INTEGER,
                tool_calls INTEGER NOT NULL DEFAULT 0,
                mutating_tool_calls INTEGER NOT NULL DEFAULT 0,
                files_touched TEXT NOT NULL DEFAULT '[]',
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                tokens_cache_read INTEGER NOT NULL DEFAULT 0,
                tokens_cache_write INTEGER NOT NULL DEFAULT 0,
                raw_json TEXT NOT NULL,
                is_error INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (conversation_id, message_key)
            );
            CREATE INDEX IF NOT EXISTS idx_turns_order
                ON conversation_turns(conversation_id, turn_index);",
        )
        .context("建表")?;
        // 老库(建表时还没有 is_error 列)迁移：CREATE TABLE IF NOT EXISTS
        // 对已存在的表不生效，新列需要单独补。SQLite 的
        // ALTER TABLE ADD COLUMN 没有 IF NOT EXISTS 语法(老版本不支持)，
        // 靠 PRAGMA table_info 先查有没有再决定要不要补。
        let has_is_error: bool = conn
            .prepare(
                "SELECT 1 FROM pragma_table_info('conversation_turns') WHERE name = 'is_error'",
            )?
            .exists([])?;
        if !has_is_error {
            conn.execute(
                "ALTER TABLE conversation_turns ADD COLUMN is_error INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .context("迁移 is_error 列")?;
        }
        // Codex 的项目归属列(老库同样要单独补)。其余四家的 `dir` 就是它们
        // 各自的项目存储目录,天然能按项目查;Codex 的目录按日期建
        // (`~/.codex/sessions/YYYY/MM/DD/`,见
        // `dozer_core::agent_paths::codex_sessions_dir_in` 注释),`dir` 里没有
        // 项目信息,只能把 `session_meta.payload.cwd` 单独存一列,查询侧按它
        // 过滤(`list_conversations_in`)。
        let has_cwd: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'cwd'")?
            .exists([])?;
        if !has_cwd {
            conn.execute("ALTER TABLE conversations ADD COLUMN cwd TEXT", [])
                .context("迁移 cwd 列")?;
        }
        // Codex collab 子代理线程标记(2026-11-04):老库同样单独补。标了
        // is_subagent=1 的行不再进会话面板(一次 collab 编排能生成几十个只有
        // 片段回复的线程,面板里全是“没有内容”的噪音),回合与用量数据照常
        // 入库,用量面板不受影响。
        let has_is_subagent: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'is_subagent'")?
            .exists([])?;
        if !has_is_subagent {
            conn.execute(
                "ALTER TABLE conversations ADD COLUMN is_subagent INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .context("迁移 is_subagent 列")?;
        }
        // 索引建在 ALTER 之后:写进上面那段批量 CREATE 里的话,老库(还没补出
        // cwd 列)会直接报 "no such column: cwd"。
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_conversations_cwd ON conversations(cwd)",
        )
        .context("建 cwd 索引")?;
        // 一次性数据修复(user_version 0 → 1):Codex 解析器是 2026-09-21 才
        // 落地的,在那之前 `parse_chunk` 对 Codex 恒返回空 Vec,但 dozerd 已经
        // 按常规流程把线上 Codex 会话整份"消费"过一遍——`parsed_offset` 推到
        // 了接近 EOF,而增量摄取只读 offset 之后的字节,这些会话于是永久停在
        // 0 回合(实测线上库 3 条:11 MB 的文件 unread 只剩 2 KB)。这里把
        // offset 归零、连带删掉旧回合重解析一次。
        //
        // 必须连 `conversation_turns` 一起删,不能只归零 offset:Codex 的
        // message 大多没有 `payload.id`(实测 43 份 rollout:234 条 user 消息
        // 里 213 条没有),`message_key` 走 `fallback_key`=`{会话id}:{序号}`,
        // 而序号从"库里已有回合的最大序号+1"起算——留着旧回合再从头解析,
        // 同一批消息会拿到新序号、UPSERT 撞不上主键,直接翻倍。
        //
        // `file_path <> ''` 是为了放过 `record_task_turns` 建的 headless 任务
        // 占位行(那种行没有真实 transcript 文件,`file_path` 恒为空串,删了
        // 就再也补不回来)。
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);
        if user_version < 1 {
            conn.execute_batch(
                "DELETE FROM conversation_turns WHERE conversation_id IN (
                     SELECT conversation_id FROM conversations
                     WHERE agent_kind = 'codex' AND file_path <> ''
                 );
                 UPDATE conversations
                    SET parsed_offset = 0, turn_count = 0, title = NULL
                  WHERE agent_kind = 'codex' AND file_path <> '';",
            )
            .context("重置 Codex 摄取进度")?;
            conn.execute_batch("PRAGMA user_version = 1")
                .context("写 user_version")?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS transcript_sources (
            conversation_id TEXT PRIMARY KEY, source_key TEXT NOT NULL,
            identity TEXT NOT NULL, generation INTEGER NOT NULL DEFAULT 1, parse_index INTEGER NOT NULL DEFAULT -1
        )",
        )?;
        if !conn
            .prepare(
                "SELECT 1 FROM pragma_table_info('transcript_sources') WHERE name='parse_index'",
            )?
            .exists([])?
        {
            conn.execute_batch("ALTER TABLE transcript_sources ADD COLUMN parse_index INTEGER NOT NULL DEFAULT -1;")?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            metrics: metrics::Metrics::default(),
            ingest_locks: Mutex::new(HashMap::new()),
            ingestion: std::sync::OnceLock::new(),
            #[cfg(test)]
            parse_observer: Mutex::new(None),
        })
    }

    /// 摄取(或增量续摄取)一份 transcript 文件。`conversation_id` 从
    /// 文件名(不含扩展名)派生——这是磁盘上天然唯一的会话标识,不依赖
    /// dozerd 自己的 PTY session id(两者是不同的 id 空间:后者只在
    /// agent 活着时存在,回填历史文件时根本没有)。
    /// 由 (agent, transcript 路径) 解析这份文件当前的 conversation_id——
    /// summary 落库(RecordSessionSummary / 关机兜底)用它对齐 ingest 侧的
    /// 实际 id:journal 三家跨项目 stem 撞名时,ingest 可能把这份文件注册到了
    /// 带 @<项目目录 key> 后缀的限定 id 上,直接按 stem 派会把总结挂到别的
    /// 项目的会话行。路径打不开/未注册过时退回 stem 派生,与 ingest 首次注册
    /// 的口径一致。
    pub fn conversation_id_for_source(&self, agent: AgentKind, file_path: &Path) -> Option<String> {
        let stem = conversation_id_for_path(file_path)?;
        let Ok(canonical) = file_path.canonicalize() else {
            return Some(stem);
        };
        let source_key = format!("{}:{}", agent_to_str(agent), canonical.display());
        let journal_key = dozer_core::agent_paths::journal_project_key_in(&canonical);
        let file_path_str = file_path.to_string_lossy().into_owned();
        let conn = self.conn.lock_recover("transcripts.db");
        resolve_conversation_id(
            &conn,
            &stem,
            journal_key.as_deref(),
            &source_key,
            &file_path_str,
        )
        .ok()
    }
    pub fn ingest_session(&self, agent: AgentKind, file_path: &Path) -> Result<()> {
        self.ingest_session_inner(agent, file_path, false, false)
            .map(|_| ())
    }
    pub(crate) fn ingest_final(&self, agent: AgentKind, file_path: &Path) -> Result<()> {
        self.ingest_session_inner(agent, file_path, true, false)
            .map(|_| ())
    }
    pub(crate) fn ingest_batch(&self, agent: AgentKind, path: &Path) -> Result<bool> {
        self.ingest_session_inner(agent, path, false, true)
    }
    fn ingest_session_inner(
        &self,
        agent: AgentKind,
        file_path: &Path,
        finalizing: bool,
        once: bool,
    ) -> Result<bool> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let stem = conversation_id_for_path(file_path)
            .ok_or_else(|| anyhow::anyhow!("无法从文件名派生 conversation_id"))?;
        let canonical = file_path.canonicalize()?;
        let file_path_str = file_path.to_string_lossy().into_owned();
        let source_key = format!("{}:{}", agent_to_str(agent), canonical.display());
        // journal 三家(opencode/goose/aider)的文件名 stem 是 dozer 会话 id,
        // 同一会话在多个项目目录下各写一份同名文件是常态(实测 2026-11:一个
        // 长存活会话在 4 个项目目录下各有一份),stem 并不全局唯一——撞名时
        // 回退到带项目目录 key 的限定 id,详见 `resolve_conversation_id`。
        let journal_key = dozer_core::agent_paths::journal_project_key_in(&canonical);
        // 同一来源(同一文件)串行化，弱引用表不永久保留所有历史路径。
        let gate = {
            let mut locks = self.ingest_locks.lock_recover("source locks");
            locks.retain(|_, entry| entry.strong_count() > 0);
            match locks.get(&source_key).and_then(Weak::upgrade) {
                Some(gate) => gate,
                None => {
                    let gate = Arc::new(Mutex::new(()));
                    locks.insert(source_key.clone(), Arc::downgrade(&gate));
                    gate
                }
            }
        };
        let _source = gate.lock_recover("source lock");
        let dir = file_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cwd = if agent == AgentKind::Codex {
            codex_session_cwd(&canonical)
        } else {
            None
        };
        let mut subagent = false;
        loop {
            if std::time::Instant::now() >= deadline {
                anyhow::bail!("Timeout: ingestion budget exhausted; resume from committed offset");
            }
            if !finalizing && self.ingestion.get().is_some_and(|worker| worker.stopped()) {
                anyhow::bail!("ingestion cancelled; resume from committed offset");
            }
            let mut raw = std::fs::File::open(&canonical)?;
            let meta = raw.metadata()?;
            let file_size = meta.len();
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt;
                format!("{}:{}", meta.dev(), meta.ino())
            };
            #[cfg(not(unix))]
            let identity = format!("{:?}", meta.created().ok());
            let (conversation_id, existing, captured_source, starting_turn_index) = {
                let conn = self.conn.lock_recover("transcripts.db");
                let conversation_id = resolve_conversation_id(
                    &conn,
                    &stem,
                    journal_key.as_deref(),
                    &source_key,
                    &file_path_str,
                )?;
                let existing: Option<(u64, Option<u64>, Option<String>)> = conn.query_row(
                    "SELECT parsed_offset,first_ts,title FROM conversations WHERE conversation_id=?1",
                    [&conversation_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
                ).optional()?;
                let source: Option<(String,String,i64,i64)> = conn.query_row(
                    "SELECT source_key,identity,parse_index,generation FROM transcript_sources WHERE conversation_id=?1",
                    [&conversation_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
                ).optional()?;
                let index: i64 = conn.query_row(
                    "SELECT COALESCE(MAX(turn_index),-1)+1 FROM conversation_turns WHERE conversation_id=?1",
                    [&conversation_id], |r| r.get(0))?;
                (conversation_id, existing, source, index)
            };
            let captured_offset = existing.as_ref().map(|e| e.0);
            let (mut parsed_offset, existing_first_ts, existing_title) =
                existing.unwrap_or((0, None, None));
            let reset = file_size < parsed_offset
                || captured_source
                    .as_ref()
                    .is_some_and(|(key, id, ..)| key != &source_key || id != &identity);
            if reset {
                parsed_offset = 0;
            }
            raw.seek(SeekFrom::Start(parsed_offset))?;
            // 文件读取和 JSON 解析不持 DB 锁；每批只有完整记录。
            let chunk = bounded::read_batch(&mut raw, file_size.saturating_sub(parsed_offset))?;
            if chunk.is_empty() {
                return Ok(false);
            }
            let consumable = chunk.len();
            self.metrics
                .bytes
                .fetch_add(consumable as u64, std::sync::atomic::Ordering::Relaxed);
            self.metrics
                .max_batch
                .fetch_max(consumable as u64, std::sync::atomic::Ordering::Relaxed);
            // Codex collab 子代理线程的标记(inter_agent_communication_metadata
            // 行 / task_started 带非空 parent_turn_id)逐批累积;标了
            // is_subagent 的行不进会话面板,数据照常入库。
            if agent == AgentKind::Codex {
                subagent = subagent || parse::codex_chunk_marks_subagent(&chunk);
            }
            let parse_index = if reset {
                0
            } else {
                captured_source
                    .as_ref()
                    .map(|source| source.2)
                    .filter(|index| *index >= 0)
                    .unwrap_or(starting_turn_index)
            };
            #[cfg(test)]
            if let Some(observe) = self
                .parse_observer
                .lock_recover("transcripts.parse_observer")
                .clone()
            {
                observe();
            }
            let turns = parse::parse_chunk(agent, &chunk, &conversation_id, parse_index);
            let current_meta = std::fs::metadata(&canonical)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if current_meta.dev() != meta.dev()
                    || current_meta.ino() != meta.ino()
                    || current_meta.len() < parsed_offset + consumable as u64
                {
                    continue;
                }
            }
            let mut conn = self.conn.lock_recover("transcripts.db");
            let lock_started = std::time::Instant::now();
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current_offset: Option<u64> = tx
                .query_row(
                    "SELECT parsed_offset FROM conversations WHERE conversation_id=?1",
                    [&conversation_id],
                    |r| r.get(0),
                )
                .optional()?;
            let current_index: i64 = tx.query_row(
                "SELECT COALESCE(MAX(turn_index),-1)+1 FROM conversation_turns WHERE conversation_id=?1", [&conversation_id], |r| r.get(0))?;
            let current_generation: Option<i64> = tx
                .query_row(
                    "SELECT generation FROM transcript_sources WHERE conversation_id=?1",
                    [&conversation_id],
                    |r| r.get(0),
                )
                .optional()?;
            if current_offset != captured_offset
                || current_index != starting_turn_index
                || current_generation != captured_source.as_ref().map(|source| source.3)
            {
                drop(tx);
                drop(conn);
                continue;
            }
            let mut first_human_content: Option<String> = None;
            let mut next_index = starting_turn_index;
            for t in &turns {
                let existing_index:Option<i64>=tx.query_row("SELECT turn_index FROM conversation_turns WHERE conversation_id=?1 AND message_key=?2",params![conversation_id,t.message_key],|r|r.get(0)).optional()?;
                let turn_index = existing_index.unwrap_or_else(|| {
                    let index = next_index;
                    next_index += 1;
                    index
                });
                if first_human_content.is_none() && t.role == "human" {
                    first_human_content = Some(t.content.clone());
                }
                tx.execute(
                    "INSERT INTO conversation_turns
                 (conversation_id, turn_index, message_key, role, content, tools_summary,
                  thinking, ts, tool_calls, mutating_tool_calls, files_touched,
                  tokens_in, tokens_out, tokens_cache_read, tokens_cache_write, raw_json,
                  is_error)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
                 ON CONFLICT(conversation_id, message_key) DO UPDATE SET
                    turn_index=excluded.turn_index, role=excluded.role,
                    content=excluded.content, tools_summary=excluded.tools_summary,
                    thinking=excluded.thinking, ts=excluded.ts,
                    tool_calls=excluded.tool_calls,
                    mutating_tool_calls=excluded.mutating_tool_calls,
                    files_touched=excluded.files_touched,
                    tokens_in=excluded.tokens_in, tokens_out=excluded.tokens_out,
                    tokens_cache_read=excluded.tokens_cache_read,
                    tokens_cache_write=excluded.tokens_cache_write,
                    raw_json=excluded.raw_json, is_error=excluded.is_error",
                    params![
                        conversation_id,
                        turn_index,
                        t.message_key,
                        t.role,
                        t.content,
                        serde_json::to_string(&t.tools_summary).unwrap_or_else(|_| "[]".into()),
                        t.thinking as i64,
                        t.ts,
                        t.tool_calls,
                        t.mutating_tool_calls,
                        serde_json::to_string(&t.files_touched).unwrap_or_else(|_| "[]".into()),
                        t.tokens_in,
                        t.tokens_out,
                        t.tokens_cache_read,
                        t.tokens_cache_write,
                        t.raw_json,
                        t.is_error as i64,
                    ],
                )?;
            }

            let turn_count: u32 = tx.query_row(
                "SELECT COUNT(*) FROM conversation_turns WHERE conversation_id = ?1",
                [&conversation_id],
                |row| row.get(0),
            )?;
            let last_ts_from_turns: Option<u64> = turns.iter().filter_map(|t| t.ts).max();
            let now = now_ms();
            let new_parsed_offset = parsed_offset + consumable as u64;
            let title =
                existing_title.or(first_human_content.map(|c| c.chars().take(80).collect()));
            let first_ts = existing_first_ts.unwrap_or(now);
            tx.execute(
                "INSERT INTO conversations
             (conversation_id, agent_kind, dir, file_path, title, first_ts, last_ts,
              turn_count, parsed_offset, file_size_at_parse, cwd, is_subagent)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(conversation_id) DO UPDATE SET
                dir=excluded.dir, file_path=excluded.file_path,
                title=COALESCE(conversations.title, excluded.title),
                last_ts=excluded.last_ts, turn_count=excluded.turn_count,
                parsed_offset=excluded.parsed_offset,
                file_size_at_parse=excluded.file_size_at_parse,
                cwd=COALESCE(excluded.cwd, conversations.cwd),
                is_subagent=MAX(conversations.is_subagent, excluded.is_subagent)",
                params![
                    conversation_id,
                    agent_to_str(agent),
                    dir,
                    file_path_str,
                    title,
                    first_ts,
                    last_ts_from_turns.unwrap_or(now),
                    turn_count,
                    new_parsed_offset,
                    file_size,
                    cwd,
                    i64::from(subagent),
                ],
            )?;
            tx.execute("INSERT INTO transcript_sources(conversation_id,source_key,identity,parse_index) VALUES(?1,?2,?3,?4)
            ON CONFLICT(conversation_id) DO UPDATE SET source_key=excluded.source_key,identity=excluded.identity,
            parse_index=excluded.parse_index,generation=transcript_sources.generation+1",
            params![conversation_id,source_key,identity,parse_index+turns.len() as i64])?;
            tx.commit()?;
            self.metrics
                .batches
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.metrics.max_lock_us.fetch_max(
                lock_started.elapsed().as_micros() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            drop(conn);
            if once {
                return Ok(true);
            }
            // 已提交 offset 是唯一续读位置；下一批重新采样文件身份/长度。
        }
    }

    /// headless 任务处理专用:确保 `conversation_id` 对应的 `conversations`
    /// 占位行存在(`file_path` 用空字符串——这个会话没有真实 transcript
    /// 文件,和"扫描磁盘文件"的摄取路径完全独立),再插入一条人类回合 +
    /// 一条 AI 回合。`turn_index` 从该 `conversation_id` 现有最大值 + 1 起
    /// 连续分配,`message_key` 用 `"{conversation_id}:{turn_index}"` 保证
    /// 主键不冲突。
    /// 把一次任务处理的 human+AI 回合追加到同一会话。保留旧行为(两条一起
    /// 写),新执行路径改用“先写 human,成功/失败时再原子写 AI + attempt”。
    pub fn record_task_turns(
        &self,
        conversation_id: &str,
        agent: AgentKind,
        project_dir: &str,
        task_title: &str,
        human_content: &str,
        ai_content: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock_recover("transcripts.db");
        let tx = conn.transaction()?;
        append_task_turn_tx(
            &tx,
            TaskTurn {
                conversation_id,
                agent,
                project_dir,
                task_title,
                role: "human",
                content: human_content,
                is_error: false,
            },
        )?;
        append_task_turn_tx(
            &tx,
            TaskTurn {
                conversation_id,
                agent,
                project_dir,
                task_title,
                role: "ai",
                content: ai_content,
                is_error: false,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 执行前只持久化人类输入;即使进程随后崩溃,用户也能看到本次输入。
    pub fn record_task_human_turn(
        &self,
        conversation_id: &str,
        agent: AgentKind,
        project_dir: &str,
        task_title: &str,
        human_content: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock_recover("transcripts.db");
        let tx = conn.transaction()?;
        append_task_turn_tx(
            &tx,
            TaskTurn {
                conversation_id,
                agent,
                project_dir,
                task_title,
                role: "human",
                content: human_content,
                is_error: false,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 最新人类回合索引;没有会话/回合时返回 `-1`。用于 attempt 的
    /// `input_generation` 与“失败后是否有新输入”的判断。
    pub fn latest_human_turn_index(&self, conversation_id: &str) -> Result<i64> {
        let conn = self.conn.lock_recover("transcripts.db");
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(turn_index), -1) FROM conversation_turns
             WHERE conversation_id = ?1 AND role = 'human'",
            [conversation_id],
            |row| row.get(0),
        )?)
    }

    /// 只查最新一条回合的 role,供轮询器做待处理判定,避免拉取完整轨迹。
    pub fn latest_turn_role(&self, conversation_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock_recover("transcripts.db");
        Ok(conn
            .query_row(
                "SELECT role FROM conversation_turns
                 WHERE conversation_id = ?1 ORDER BY turn_index DESC LIMIT 1",
                [conversation_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// keyset 分页:返回 `turn_index > after_turn_index` 的前 `limit` 条。
    /// `after_turn_index` 传 `-1` 表示从第一条开始。JOIN `conversations`
    /// 拿 `agent_kind` 只为了给 `parse::extract_turn_trace_detail` 挑对
    /// 解析形状——不新增参数(client/protocol 签名都不用改),`raw_json`
    /// 每行都读一次、当场解析,不落新列(见 spec"读时解析"一节)。token 四列
    /// (`tokens_in`/`tokens_out`/`tokens_cache_read`/`tokens_cache_write`)
    /// 直接落库读出,不用读时解析——摄取阶段(`parse_claude_shaped_chunk`)
    /// 已经从 `message.usage` 抽好存了(2026-08-23 起补进 `TurnRecord`,
    /// 供审阅面板"轨迹"统计用)。
    pub fn get_conversation_turns(
        &self,
        conversation_id: &str,
        after_turn_index: i64,
        limit: u32,
    ) -> Result<Vec<dozer_core::protocol::TurnRecord>> {
        let raw = {
            let conn = self.conn.lock_recover("transcripts.db");
            let mut stmt = conn.prepare(
                "SELECT t.turn_index, t.role, t.content, t.thinking, t.ts, t.is_error,
                    t.raw_json, c.agent_kind, t.tokens_in, t.tokens_out,
                    t.tokens_cache_read, t.tokens_cache_write
             FROM conversation_turns t
             JOIN conversations c ON c.conversation_id = t.conversation_id
             WHERE t.conversation_id = ?1 AND t.turn_index > ?2
             ORDER BY t.turn_index ASC LIMIT ?3",
            )?;
            let rows =
                stmt.query_map(params![conversation_id, after_turn_index, limit], |row| {
                    let raw_json: String = row.get(6)?;
                    let agent_kind: String = row.get(7)?;
                    Ok((
                        raw_json,
                        agent_kind,
                        dozer_core::protocol::TurnRecord {
                            turn_index: row.get(0)?,
                            role: row.get(1)?,
                            content: row.get(2)?,
                            tool_calls: Vec::new(),
                            thinking: row.get::<_, i64>(3)? != 0,
                            thinking_text: None,
                            ts: row.get(4)?,
                            is_error: row.get::<_, i64>(5)? != 0,
                            tool_result_call_id: None,
                            tokens_in: row.get(8)?,
                            tokens_out: row.get(9)?,
                            tokens_cache_read: row.get(10)?,
                            tokens_cache_write: row.get(11)?,
                        },
                    ))
                })?;
            dozer_services::query_budget::collect_with_limits(
                rows,
                |row: &(String, String, dozer_core::protocol::TurnRecord)| {
                    row.0.len() + row.1.len() + row.2.content.len()
                },
                10_000,
                24 * 1024 * 1024,
            )?
        };
        Ok(raw
            .into_iter()
            .map(|(json, agent, mut turn)| {
                let detail = parse::extract_turn_trace_detail(&json, agent_from_str(&agent));
                turn.tool_calls = detail.tool_calls;
                turn.thinking_text = detail.thinking_text;
                turn.tool_result_call_id = detail.tool_result_call_id;
                turn
            })
            .collect())
    }

    /// 任务 prompt 只取最近完整回合，不加载 raw_json/轨迹；超预算明确标注省略。
    pub fn task_context(&self, conversation_id: &str, budget: usize) -> Result<String> {
        let conn = self.conn.lock_recover("transcripts.db");
        let mut stmt = conn.prepare(
            "SELECT role,content FROM conversation_turns
            WHERE conversation_id=?1 ORDER BY turn_index DESC LIMIT 513",
        )?;
        let mut rows = stmt.query([conversation_id])?;
        let mut parts = Vec::new();
        let mut bytes = 0usize;
        let mut omitted = false;
        while let Some(row) = rows.next()? {
            let role: String = row.get(0)?;
            let content: String = row.get(1)?;
            let text = format!(
                "{}: {}",
                if role == "human" { "人类" } else { "AI" },
                content
            );
            if parts.len() == 512
                || bytes.saturating_add(text.len() + 1) > budget.saturating_sub(64)
            {
                omitted = true;
                break;
            }
            bytes += text.len() + 1;
            parts.push(text);
        }
        if omitted && budget >= 64 {
            parts.push("[较早或超预算的历史回合已省略]".into());
        }
        parts.reverse();
        Ok(parts.join("\n"))
    }

    /// 分页循环读取一个 conversation 的完整 transcript 快照(spec 2026-09-26
    /// 第 6 节"固定读取快照"):内部按 `get_conversation_turns` 的 keyset 分页
    /// 逐页拉取,直到取完或超过 `max_turns` 上限。上限不是截断语义,而是
    /// "防御性熔断"——正常会话远达不到,一旦达到说明数据异常或调用方没把
    /// 预算切成更小的块,报错而不是静默返回半截。
    pub fn refresh_conversation(&self, conversation_id: &str) -> Result<()> {
        let source: Option<(String, String)> = {
            let conn = self.conn.lock_recover("transcripts.db");
            conn.query_row(
                "SELECT agent_kind,file_path FROM conversations WHERE conversation_id=?1",
                [conversation_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        };
        if let Some((agent, path)) = source
            && Path::new(&path).is_file()
        {
            self.ingest_session(agent_from_str(&agent), Path::new(&path))?;
        }
        Ok(())
    }

    pub fn get_conversation_turns_all(
        &self,
        conversation_id: &str,
        max_turns: u32,
    ) -> Result<Vec<dozer_core::protocol::TurnRecord>> {
        const PAGE: u32 = 512;
        let mut all: Vec<dozer_core::protocol::TurnRecord> = Vec::new();
        let mut after: i64 = -1;
        loop {
            let page = self.get_conversation_turns(conversation_id, after, PAGE)?;
            if page.is_empty() {
                return Ok(all);
            }
            after = page.last().map(|t| t.turn_index).unwrap_or(after);
            all.extend(page);
            if all.len() as u32 > max_turns {
                anyhow::bail!(
                    "conversation {conversation_id} 回合数超过上限 {max_turns},拒绝一次性整读"
                );
            }
        }
    }

    /// 按需回填单个项目的 agent transcript 历史(区别于 `crate::backfill::
    /// backfill_all` 的"daemon 启动全量回填")——`OpenProject` 之外的独立
    /// 请求(`Request::BackfillProjectTranscripts`,见 `server.rs`),供"新建
    /// 项目"/"修复项目"按需触发。返回本次实际摄取的文件数,0 不代表出错
    /// (可能这个项目此前已经全部摄取过)。
    pub fn backfill_project(&self, cwd: &str) -> u32 {
        self.backfill_project_report(cwd).imported_files
    }

    /// 与 [`Self::backfill_project`] 同一流程,多带回失败明细(含 Codex SQLite 来源)。
    pub fn backfill_project_report(&self, cwd: &str) -> dozer_core::protocol::BackfillReport {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let keep = || {
            std::time::Instant::now() < deadline
                && !self.ingestion.get().is_some_and(|worker| worker.stopped())
        };
        let mut report = dozer_core::protocol::BackfillReport::default();
        let discovery = scan::visit_project_cancellable(
            &dozer_core::agent_paths::home_dir(),
            Path::new(cwd),
            keep,
            |agent, path| {
                match self.ingest_session(agent, &path) {
                    Ok(()) => report.imported_files += 1,
                    Err(error) => report
                        .record_failure(path.to_string_lossy().into_owned(), error.to_string()),
                };
                keep()
            },
        );
        if discovery.failed > 0 {
            report.record_failure(
                "Transcript discovery".into(),
                format!("{} directory discovery operations failed", discovery.failed),
            );
        }
        if !keep() {
            report.record_failure(
                cwd.into(),
                "Timeout or cancellation: project backfill incomplete; retry to resume".into(),
            );
            return report;
        }
        match self.ingest_codex_sqlite(Some(cwd)) {
            Ok(count) => report.imported_files = report.imported_files.saturating_add(count),
            Err(e) => {
                dozer_core::log_warn!(LOG, error = %e, "Codex SQLite 项目回填失败");
                report.record_failure("Codex SQLite".into(), e.to_string());
            }
        }
        report
    }

    /// 生产入口,内部用 `dozer_core::agent_paths::home_dir()`。按项目根目录
    /// `cwd` 算出的三家 agent 存储目录，删掉这些目录下已摄取的
    /// conversations 与对应 conversation_turns;Codex 不按项目建目录,单独按
    /// `cwd` 列删。返回被删的 conversations 行数(各家加总)。
    pub fn delete_project_transcripts(&self, cwd: &str) -> Result<u32> {
        self.delete_project_transcripts_in(&dozer_core::agent_paths::home_dir(), cwd)
    }

    /// `home` 显式传入版本，测试用。
    pub fn delete_project_transcripts_in(&self, home: &Path, cwd: &str) -> Result<u32> {
        let cwd_path = Path::new(cwd);
        let dirs: Vec<std::path::PathBuf> = AgentKind::known()
            .filter_map(|a| dozer_core::agent_paths::project_session_dir_in(a, home, cwd_path))
            .collect();

        let mut conn = self.conn.lock_recover("transcripts.db");
        let tx = conn.transaction()?;
        let mut deleted = 0u32;
        for dir in &dirs {
            let d = dir.to_string_lossy().into_owned();
            tx.execute(
                "DELETE FROM conversation_turns WHERE conversation_id IN
                 (SELECT conversation_id FROM conversations WHERE dir = ?1)",
                [&d],
            )?;
            let affected = tx.execute("DELETE FROM conversations WHERE dir = ?1", [&d])?;
            deleted = deleted.saturating_add(affected as u32);
        }
        // Codex 按 cwd 删,不按 dir:它的 `dir` 是日期目录
        // (`~/.codex/sessions/YYYY/MM/DD/`),同一目录下混着所有项目的会话,
        // 按 dir 删会把别的项目一起清掉。
        tx.execute(
            "DELETE FROM conversation_turns WHERE conversation_id IN
             (SELECT conversation_id FROM conversations
              WHERE agent_kind = 'codex' AND cwd = ?1)",
            [cwd],
        )?;
        let affected = tx.execute(
            "DELETE FROM conversations WHERE agent_kind = 'codex' AND cwd = ?1",
            [cwd],
        )?;
        deleted = deleted.saturating_add(affected as u32);
        tx.commit()?;
        Ok(deleted)
    }

    /// 生产入口,内部用 `dozer_core::agent_paths::home_dir()`。
    pub fn list_conversations(
        &self,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<dozer_core::protocol::ConversationSummary>> {
        self.list_conversations_in(
            &dozer_core::agent_paths::home_dir(),
            cwd,
            agent,
            limit,
            offset,
        )
    }

    /// 会话面板口径的列表:在 `list_conversations_in` 的基础上剔除两类
    /// "打开就是空白"的行——没有任何非 token_usage 回合的会话(启动即弃的
    /// 空 rollout、纯用量兜底行),以及标了 is_subagent 的 Codex collab 子代理
    /// 线程(一次编排能生成几十个只有片段回复的线程)。summary/用量等内部
    /// 调用方继续用不过滤的 `list_conversations`,只有 ListConversations 与
    /// ListConversationsWithSummaries 两个面向面板的请求走这里。
    pub fn list_reviewable_conversations(
        &self,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<dozer_core::protocol::ConversationSummary>> {
        self.list_reviewable_conversations_in(
            &dozer_core::agent_paths::home_dir(),
            cwd,
            agent,
            limit,
            offset,
        )
    }

    /// `home` 显式传入版本,测试用。
    pub fn list_reviewable_conversations_in(
        &self,
        home: &Path,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<dozer_core::protocol::ConversationSummary>> {
        self.list_conversations_filtered(home, cwd, agent, limit, offset, true)
    }

    /// `home` 显式传入版本,测试用。
    pub fn list_conversations_in(
        &self,
        home: &Path,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<dozer_core::protocol::ConversationSummary>> {
        self.list_conversations_filtered(home, cwd, agent, limit, offset, false)
    }

    fn list_conversations_filtered(
        &self,
        home: &Path,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
        reviewable_only: bool,
    ) -> Result<Vec<dozer_core::protocol::ConversationSummary>> {
        let cwd_path = Path::new(cwd);
        let conn = self.conn.lock_recover("transcripts.db");
        let mut out = Vec::new();
        // 会话面板的过滤条件:非子代理,且至少有一条非 token_usage 的回合。
        let visible = if reviewable_only {
            " AND conversations.is_subagent = 0 AND EXISTS (SELECT 1 FROM conversation_turns t
                WHERE t.conversation_id = conversations.conversation_id
                  AND t.role <> 'token_usage')"
        } else {
            ""
        };

        // 按 `dir` 查的 agent(有按项目目录的,见 `agent_paths::project_session_dir_in`):
        // 它们的 `dir` 本身就是各自的项目存储目录,天然能按项目过滤。Codex 不在
        // 这里——它的 `dir` 是日期目录(`~/.codex/sessions/YYYY/MM/DD/`),项目归属
        // 存在 `cwd` 列,走下面独立的按 cwd 分支(见
        // `agent_paths::codex_sessions_dir_in` 注释)。
        let dir_candidates: Vec<(AgentKind, String)> = AgentKind::known()
            .filter(|a| agent.is_none() || agent == Some(*a))
            .filter_map(|a| {
                dozer_core::agent_paths::project_session_dir_in(a, home, cwd_path)
                    .map(|d| (a, d.to_string_lossy().into_owned()))
            })
            .collect();
        for (_, dir) in &dir_candidates {
            let mut stmt = conn.prepare(&format!(
                "SELECT {CONVERSATION_SUMMARY_COLUMNS}
                 FROM conversations WHERE dir = ?1{visible} ORDER BY last_ts DESC"
            ))?;
            let rows = stmt.query_map([dir], conversation_summary_from_row)?;
            for r in rows {
                out.push(r?);
            }
        }

        // Codex 按 `cwd` 查:`agent_kind = 'codex'` 固定,再限定项目 cwd。上面
        // 的 `dir_candidates` 已把 agent==Some(其余四家)时该不该查 Codex 的
        // 情况排除干净,这里只需判断"要不要查 Codex":None(全部)或显式 Codex。
        let want_codex = agent.is_none() || agent == Some(AgentKind::Codex);
        if want_codex {
            let mut stmt = conn.prepare(&format!(
                "SELECT {CONVERSATION_SUMMARY_COLUMNS}
                 FROM conversations
                 WHERE agent_kind = 'codex' AND cwd = ?1{visible} ORDER BY last_ts DESC"
            ))?;
            let rows = stmt.query_map([cwd], conversation_summary_from_row)?;
            for r in rows {
                out.push(r?);
            }
        }

        // Headless Todo conversations have no transcript file and use their
        // project cwd directly, regardless of which agent processed the task.
        let mut task_sql = format!(
            "SELECT {CONVERSATION_SUMMARY_COLUMNS} FROM conversations
             WHERE file_path = '' AND cwd = ?1{visible}"
        );
        if agent.is_some() {
            task_sql.push_str(" AND agent_kind = ?2");
        }
        task_sql.push_str(" ORDER BY last_ts DESC");
        let mut stmt = conn.prepare(&task_sql)?;
        if let Some(agent) = agent {
            let rows = stmt.query_map(
                params![cwd, agent_to_str(agent)],
                conversation_summary_from_row,
            )?;
            for row in rows {
                let row = row?;
                if !out.iter().any(|c| c.conversation_id == row.conversation_id) {
                    out.push(row);
                }
            }
        } else {
            let rows = stmt.query_map([cwd], conversation_summary_from_row)?;
            for row in rows {
                let row = row?;
                if !out.iter().any(|c| c.conversation_id == row.conversation_id) {
                    out.push(row);
                }
            }
        }

        out.sort_by_key(|c| std::cmp::Reverse(c.last_ts));
        let start = (offset as usize).min(out.len());
        let end = (start + limit as usize).min(out.len());
        Ok(out[start..end].to_vec())
    }

    /// 用量聚合,`cwd` → 该项目在各 agent 下的存储目录;`since_ts` 非空时
    /// 只统计 `last_ts >= since_ts` 的会话。
    pub fn get_usage_summary(
        &self,
        cwd: &str,
        since_ts: Option<u64>,
    ) -> Result<
        Vec<(
            dozer_core::protocol::ConversationSummary,
            dozer_core::protocol::UsagePayload,
        )>,
    > {
        self.get_usage_summary_in(&dozer_core::agent_paths::home_dir(), cwd, since_ts)
    }

    /// `home` 显式传入版本,测试用。
    ///
    /// 曾经的实现在 `for c in conversations` 循环里每条会话各 `prepare`
    /// 一次带 `owners` CTE 的查询——`owners` 本身是对**全库**
    /// `conversation_turns`(不限 cwd,机器上所有项目、所有 agent 的全部
    /// 回合)做一次 `GROUP BY message_key`,一个项目有 N 条会话就等于把这
    /// 个全库扫描重跑 N 遍,是"打开用量面板很慢"的根因(2026-08-21 验收
    /// 反馈定位)。改成只 `prepare`/扫描一次:`owners` 的 `WHERE
    /// t.conversation_id IN (...)` 限定在这次查询实际涉及的会话集合内,
    /// 一条 SQL 把所有会话的回合一次取回,按 `conversation_id` 分桶聚合。
    pub fn get_usage_summary_in(
        &self,
        home: &Path,
        cwd: &str,
        since_ts: Option<u64>,
    ) -> Result<
        Vec<(
            dozer_core::protocol::ConversationSummary,
            dozer_core::protocol::UsagePayload,
        )>,
    > {
        // Codex 的实时用量可能滞后于 daemon 上次摄取:rollout JSONL 持续追加
        // (当前版本),state_N.sqlite 的 threads.tokens_used 也在更新。查询前
        // 刷新一次(rollout 存在走 JSONL 增量摄取,否则 tokens_used 兜底)。
        // Keep it best-effort so a Codex schema/read failure cannot hide other agents.
        if let Err(e) = self.ingest_codex_sqlite_in(home, Some(cwd)) {
            dozer_core::log_warn!(
                LOG,
                error = %e,
                cwd,
                "查询用量前刷新 Codex SQLite 失败，继续使用已有缓存"
            );
        }
        let mut conversations = self.list_conversations_in(home, cwd, None, u32::MAX, 0)?;
        if let Some(since) = since_ts {
            conversations.retain(|c| c.last_ts >= since);
        }
        if conversations.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = conversations
            .iter()
            .map(|c| c.conversation_id.clone())
            .collect();
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let conn = self.conn.lock_recover("transcripts.db");
        let sql = format!(
            "WITH owners AS (
                SELECT t.message_key,
                       MIN(printf('%020lld|', c2.first_ts) || c2.conversation_id) AS owner_key
                FROM conversation_turns t
                JOIN conversations c2 ON c2.conversation_id = t.conversation_id
                WHERE t.conversation_id IN ({placeholders})
                GROUP BY t.message_key
             )
             SELECT t.conversation_id, t.role, t.tool_calls, t.mutating_tool_calls,
                    t.files_touched, t.tokens_in, t.tokens_out, t.tokens_cache_read,
                    t.tokens_cache_write
             FROM conversation_turns t
             JOIN conversations c1 ON c1.conversation_id = t.conversation_id
             JOIN owners o ON o.message_key = t.message_key
             WHERE t.conversation_id IN ({placeholders})
               AND (printf('%020lld|', c1.first_ts) || c1.conversation_id) = o.owner_key"
        );
        let mut stmt = conn.prepare(&sql)?;
        // 两处 IN (...) 各用一份完整的 ids 列表——占位符在 SQL 里出现两次,
        // 绑定参数也要给两份,`chain` 直接拼接,不需要两次 prepare。
        let rows = stmt.query_map(
            rusqlite::params_from_iter(ids.iter().chain(ids.iter())),
            |row| {
                let files_json: String = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                    row.get::<_, u32>(3)?,
                    files_json,
                    row.get::<_, u64>(5)?,
                    row.get::<_, u64>(6)?,
                    row.get::<_, u64>(7)?,
                    row.get::<_, u64>(8)?,
                ))
            },
        )?;
        let mut by_conversation: std::collections::HashMap<
            String,
            dozer_core::protocol::UsagePayload,
        > = std::collections::HashMap::new();
        for r in rows {
            let (conversation_id, role, tool_calls, mutating, files_json, tin, tout, tcr, tcw) = r?;
            let payload = by_conversation.entry(conversation_id).or_default();
            // "回合"只统计 human 发言数:P1j 时代的呈现口径(每一条 user 消息
            // 算一个回合),AI 回合/工具调用不计入这一项(2026-08-27 调整)。
            if role == "human" {
                payload.turns += 1;
            }
            payload.tool_calls += tool_calls;
            payload.mutating_tool_calls += mutating;
            payload.tokens_in += tin;
            payload.tokens_out += tout;
            payload.tokens_cache_read += tcr;
            payload.tokens_cache_write += tcw;
            if let Ok(files) = serde_json::from_str::<Vec<String>>(&files_json) {
                payload.files_touched.extend(files);
            }
        }
        let out = conversations
            .into_iter()
            .map(|c| {
                let payload = by_conversation
                    .remove(&c.conversation_id)
                    .unwrap_or_default();
                (c, payload)
            })
            .collect();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `agent_to_str`/`agent_from_str` 是写入/读回 `conversations.agent_kind` 的编码。
    /// `Unknown` 在这里历史上写作 "unknown"(不是 `label()` 的 "shell"),必须保持。
    #[test]
    fn agent_str_round_trips_every_agent_and_keeps_unknown_spelling() {
        for a in AgentKind::ALL {
            assert_eq!(agent_from_str(agent_to_str(a)), a, "{a:?}");
        }
        assert_eq!(agent_to_str(AgentKind::Unknown), "unknown");
        assert_eq!(agent_from_str("something-new"), AgentKind::Unknown);
    }

    /// qodercn 的 transcript 是 Claude 同款 JSONL,现在走 Claude 解析器摄取:
    /// 应建出会话行 + 回合行,且 `agent_kind` 记成 `qodercn`。
    #[test]
    fn ingesting_a_qodercn_transcript_creates_conversation_and_turns() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        let file = tmp
            .path()
            .join("11111111-2222-3333-4444-555555555555.jsonl");
        std::fs::write(
            &file,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":100,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();

        store.ingest_session(AgentKind::Qodercn, &file).unwrap();

        let conn = store.conn.lock().unwrap();
        let conversations: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap();
        let turns: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversation_turns", [], |r| r.get(0))
            .unwrap();
        assert_eq!((conversations, turns), (1, 1), "qodercn 现在应被摄取");
        let agent: String = conn
            .query_row(
                "SELECT agent_kind FROM conversations WHERE conversation_id = ?1",
                ["11111111-2222-3333-4444-555555555555"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(agent, "qodercn");
    }

    fn fixture(dir: &Path, name: &str, content: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    #[test]
    fn ingest_codex_sqlite_imports_paginated_history_and_usage() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let state = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        state
            .execute_batch(
                "CREATE TABLE threads (
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                tokens_used INTEGER NOT NULL, rollout_path TEXT NOT NULL,
                archived INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO threads VALUES
                ('c1','/work/project','最近的 Codex 会话',100,200,321,'/gone/rollout.jsonl',0),
                ('other','/work/other','别的项目',100,300,999,'/gone/other.jsonl',0);",
            )
            .unwrap();
        let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        history.execute_batch(
            "CREATE TABLE thread_items (
                thread_id TEXT NOT NULL, item_id TEXT NOT NULL,
                rollout_ordinal INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
                item_type TEXT NOT NULL, item_json TEXT NOT NULL
             );
             INSERT INTO thread_items VALUES
                ('c1','u1',1,101000,'userMessage',
                 '{\"type\":\"userMessage\",\"content\":[{\"type\":\"text\",\"text\":\"帮我修复统计\"}]}'),
                ('c1','a1',2,102000,'agentMessage',
                 '{\"type\":\"agentMessage\",\"text\":\"已经修复\"}');",
        )
        .unwrap();
        drop(state);
        drop(history);

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        assert_eq!(
            store
                .ingest_codex_sqlite_in(tmp.path(), Some("/work/project"))
                .unwrap(),
            1
        );
        let rows = store
            .list_conversations_in(tmp.path(), "/work/project", Some(AgentKind::Codex), 10, 0)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].conversation_id, "c1");
        assert_eq!(rows[0].title, "最近的 Codex 会话");
        let turns = store.get_conversation_turns("c1", -1, 10).unwrap();
        assert_eq!(turns.iter().filter(|t| t.role == "human").count(), 1);
        let usage = store
            .get_usage_summary_in(tmp.path(), "/work/project", None)
            .unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].1.turns, 1);
        assert_eq!(usage[0].1.tokens_in, 321);
    }

    /// journal 三家(opencode)的 stem 是 dozer 会话 id:同一会话在多个项目
    /// 目录各写一份同名文件时(2026-11-04 用户报告:主用的 opencode 会话因
    /// stem 被另一项目的副本占用,在本项目里完全看不到),第二份必须回退到
    /// 带项目 key 的限定 id,而不是被身份冲突永远拒收。
    #[test]
    fn journal_same_stem_across_projects_ingests_both_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let alpha = dozer_core::agent_paths::opencode_project_dir_in(
            tmp.path(),
            std::path::Path::new("/work/alpha"),
        );
        let beta = dozer_core::agent_paths::opencode_project_dir_in(
            tmp.path(),
            std::path::Path::new("/work/beta"),
        );
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::write(
            alpha.join("shared-session.jsonl"),
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"alpha 的问题\"}}\n",
        )
        .unwrap();
        std::fs::write(
            beta.join("shared-session.jsonl"),
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"beta 的问题\"}}\n",
        )
        .unwrap();

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        store
            .ingest_session(AgentKind::Opencode, &alpha.join("shared-session.jsonl"))
            .unwrap();
        store
            .ingest_session(AgentKind::Opencode, &beta.join("shared-session.jsonl"))
            .unwrap();

        let alpha_rows = store
            .list_conversations_in(tmp.path(), "/work/alpha", None, 10, 0)
            .unwrap();
        assert_eq!(alpha_rows.len(), 1);
        assert_eq!(alpha_rows[0].conversation_id, "shared-session");
        let beta_rows = store
            .list_conversations_in(tmp.path(), "/work/beta", None, 10, 0)
            .unwrap();
        assert_eq!(beta_rows.len(), 1);
        assert_eq!(beta_rows[0].conversation_id, "shared-session@-work-beta");

        // 两份的正文各归各的项目,没有互相吞掉。
        let alpha_turns = store
            .get_conversation_turns("shared-session", -1, 10)
            .unwrap();
        assert_eq!(alpha_turns.len(), 1);
        assert_eq!(alpha_turns[0].content, "alpha 的问题");
        let beta_turns = store
            .get_conversation_turns("shared-session@-work-beta", -1, 10)
            .unwrap();
        assert_eq!(beta_turns.len(), 1);
        assert_eq!(beta_turns[0].content, "beta 的问题");

        // summary 侧按 (agent, 路径) 解析,与 ingest 落库的 id 一致。
        assert_eq!(
            store.conversation_id_for_source(
                AgentKind::Opencode,
                &beta.join("shared-session.jsonl"),
            ),
            Some("shared-session@-work-beta".into())
        );
        assert_eq!(
            store.conversation_id_for_source(
                AgentKind::Opencode,
                &alpha.join("shared-session.jsonl"),
            ),
            Some("shared-session".into())
        );
    }

    /// transcript_sources 表出现之前的老行没有 source 注册:同一文件的
    /// 续摄取靠 conversations.file_path 认领,不能退化成撞名回退(那会把
    /// 同一份文件摄成两行)。
    #[test]
    fn legacy_row_without_source_registration_keeps_stem_on_reingest() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        let path = fixture(
            tmp.path(),
            "legacy-conv.jsonl",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"老行\"}}\n",
        );
        store.ingest_session(AgentKind::Claude, &path).unwrap();
        {
            let conn = store.conn.lock().expect("db lock");
            conn.execute("DELETE FROM transcript_sources", []).unwrap();
        }
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"老行\"}}\n",
                "{\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"role\":\"user\",\"content\":\"新的一句\"}}\n"
            ),
        )
        .unwrap();
        store.ingest_session(AgentKind::Claude, &path).unwrap();

        // 同一个 stem 下追加到 2 条,而不是另起一行。
        let turns = store.get_conversation_turns("legacy-conv", -1, 10).unwrap();
        assert_eq!(turns.len(), 2);
        let qualified = store
            .get_conversation_turns("legacy-conv@whatever", -1, 10)
            .unwrap();
        assert!(qualified.is_empty());
    }

    /// 会话面板口径:启动即弃的空 rollout(0 回合)、collab 子代理线程
    /// 都不进 ListConversations;数据仍在库里,detail/用量照常可查。
    #[test]
    fn reviewable_list_hides_empty_and_subagent_conversations() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join(".codex/sessions/2026/11/03");
        std::fs::create_dir_all(&sessions).unwrap();
        let meta = "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n";
        std::fs::write(
            sessions.join("rollout-2026-11-03T01-00-00-empty.jsonl"),
            meta,
        )
        .unwrap();
        std::fs::write(
            sessions.join("rollout-2026-11-03T02-00-00-sub.jsonl"),
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n",
                "{\"type\":\"inter_agent_communication_metadata\",\"payload\":{\"trigger_turn\":true}}\n",
                "{\"timestamp\":\"2026-11-03T02:00:01.000Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"子代理收到的活\"}]}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            sessions.join("rollout-2026-11-03T03-00-00-real.jsonl"),
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n",
                "{\"timestamp\":\"2026-11-03T03:00:01.000Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"真实会话\"}]}}\n"
            ),
        )
        .unwrap();

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        for name in [
            "rollout-2026-11-03T01-00-00-empty.jsonl",
            "rollout-2026-11-03T02-00-00-sub.jsonl",
            "rollout-2026-11-03T03-00-00-real.jsonl",
        ] {
            store
                .ingest_session(AgentKind::Codex, &sessions.join(name))
                .unwrap();
        }

        let all = store
            .list_conversations_in(tmp.path(), "/work/project", Some(AgentKind::Codex), 10, 0)
            .unwrap();
        assert_eq!(all.len(), 3);
        let reviewable = store
            .list_reviewable_conversations_in(
                tmp.path(),
                "/work/project",
                Some(AgentKind::Codex),
                10,
                0,
            )
            .unwrap();
        assert_eq!(reviewable.len(), 1);
        assert_eq!(
            reviewable[0].conversation_id,
            "rollout-2026-11-03T03-00-00-real"
        );

        // 子代理与空会话的回合数据仍在,详情/用量口径可查。
        let sub_turns = store
            .get_conversation_turns("rollout-2026-11-03T02-00-00-sub", -1, 10)
            .unwrap();
        assert_eq!(sub_turns.len(), 1);
        {
            let conn = store.conn.lock().expect("db lock");
            let flagged: i64 = conn
                .query_row(
                    "SELECT is_subagent FROM conversations
                     WHERE conversation_id = 'rollout-2026-11-03T02-00-00-sub'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(flagged, 1);
        }
    }

    /// 启动即弃的空线程(rollout 只有 session_meta、threads.tokens_used=0):
    /// UUID 键的兜底行以前照样建出来,在会话面板里渲染成一条"没有内容"的
    /// 重复会话;现在必须跳过导入(2026-11-04 用户报告的噪音来源之一)。
    #[test]
    fn codex_sqlite_skips_uuid_twin_for_abandoned_empty_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join(".codex");
        let sessions = codex.join("sessions/2026/11/03");
        std::fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("rollout-2026-11-03T01-00-00-ab1.jsonl");
        std::fs::write(
            &rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n",
        )
        .unwrap();
        let rollout_display = rollout.display();
        let state = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        state
            .execute_batch(&format!(
                "CREATE TABLE threads (
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                    tokens_used INTEGER NOT NULL, rollout_path TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0, thread_source TEXT NOT NULL DEFAULT 'user'
                 );
                 INSERT INTO threads VALUES
                    ('ab1','/work/project','',100,200,0,'{rollout_display}',0,'user');"
            ))
            .unwrap();
        let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        history
            .execute_batch(
                "CREATE TABLE thread_items (
                    thread_id TEXT NOT NULL, item_id TEXT NOT NULL,
                    rollout_ordinal INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
                    item_type TEXT NOT NULL, item_json TEXT NOT NULL
                 );",
            )
            .unwrap();

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        store.ingest_codex_sqlite_in(tmp.path(), None).unwrap();

        // UUID 兜底行不再建出来;rollout 双生行保留(数据不丢,但面板不显示)。
        let all = store
            .list_conversations_in(tmp.path(), "/work/project", Some(AgentKind::Codex), 10, 0)
            .unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].conversation_id, "rollout-2026-11-03T01-00-00-ab1");
        let reviewable = store
            .list_reviewable_conversations_in(
                tmp.path(),
                "/work/project",
                Some(AgentKind::Codex),
                10,
                0,
            )
            .unwrap();
        assert!(reviewable.is_empty());
    }

    /// thread_source='subagent' 且 rollout 缺失的线程:uuid 兜底行照常入库
    /// (用量面板还要用),但标 is_subagent=1,不进会话面板。
    #[test]
    fn codex_sqlite_flags_subagent_threads_in_uuid_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let state = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        state
            .execute_batch(
                "CREATE TABLE threads (
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                    tokens_used INTEGER NOT NULL, rollout_path TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0, thread_source TEXT NOT NULL DEFAULT 'user'
                 );
                 INSERT INTO threads VALUES
                    ('sub1','/work/project','',100,200,1000,'/gone/rollout.jsonl',0,'subagent');",
            )
            .unwrap();
        let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        history
            .execute_batch(
                "CREATE TABLE thread_items (
                    thread_id TEXT NOT NULL, item_id TEXT NOT NULL,
                    rollout_ordinal INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
                    item_type TEXT NOT NULL, item_json TEXT NOT NULL
                 );
                 INSERT INTO thread_items VALUES
                    ('sub1','i1',0,100,'userMessage',
                     '{\"content\":[{\"text\":\"子代理收到的活\"}]}');",
            )
            .unwrap();

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        store.ingest_codex_sqlite_in(tmp.path(), None).unwrap();

        let all = store
            .list_conversations_in(tmp.path(), "/work/project", Some(AgentKind::Codex), 10, 0)
            .unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].conversation_id, "sub1");
        let reviewable = store
            .list_reviewable_conversations_in(
                tmp.path(),
                "/work/project",
                Some(AgentKind::Codex),
                10,
                0,
            )
            .unwrap();
        assert!(reviewable.is_empty());
        // 用量口径不受面板过滤影响。
        let usage = store
            .get_usage_summary_in(tmp.path(), "/work/project", None)
            .unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].0.conversation_id, "sub1");
        assert_eq!(usage[0].1.tokens_in, 1000);
    }

    #[test]
    fn usage_query_refreshes_codex_sqlite_updated_after_daemon_start() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let state = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        state
            .execute_batch(
                "CREATE TABLE threads (
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                    tokens_used INTEGER NOT NULL, rollout_path TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO threads VALUES
                    ('c1','/work/project','Codex 会话',100,200,10,'/gone/rollout.jsonl',0);",
            )
            .unwrap();
        let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        history
            .execute_batch(
                "CREATE TABLE thread_items (
                    thread_id TEXT NOT NULL, item_id TEXT NOT NULL,
                    rollout_ordinal INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
                    item_type TEXT NOT NULL, item_json TEXT NOT NULL
                 );",
            )
            .unwrap();

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        let first = store
            .get_usage_summary_in(tmp.path(), "/work/project", None)
            .unwrap();
        assert_eq!(first[0].1.tokens_in, 10);

        state
            .execute(
                "UPDATE threads SET tokens_used = 25, updated_at = 300 WHERE id = 'c1'",
                [],
            )
            .unwrap();
        let refreshed = store
            .get_usage_summary_in(tmp.path(), "/work/project", None)
            .unwrap();
        assert_eq!(refreshed[0].1.tokens_in, 25);
        assert_eq!(refreshed[0].0.last_ts, 300_000);
    }

    #[test]
    fn ingest_codex_sqlite_prefers_rollout_jsonl_breakdown_and_cleans_legacy_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join(".codex");
        let sessions = codex.join("sessions/2026/10/08");
        std::fs::create_dir_all(&sessions).unwrap();
        // rollout 文件存在且带精确拆分:input 1500 里 1200 是缓存命中,
        // cache_write 100,out 50。threads.tokens_used=1600 是含缓存的总量,
        // 决不能整份塞进 tokens_in。
        let rollout = sessions.join("rollout-2026-10-08T10-00-00-aaa.jsonl");
        std::fs::write(
            &rollout,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n",
                "{\"timestamp\":\"2026-10-08T02:00:00.000Z\",\"type\":\"response_item\",",
                "\"payload\":{\"type\":\"message\",\"role\":\"user\",",
                "\"content\":[{\"type\":\"input_text\",\"text\":\"帮我修统计\"}]}}\n",
                "{\"timestamp\":\"2026-10-08T02:00:05.000Z\",\"type\":\"token_usage_record\",",
                "\"payload\":{\"response_id\":\"resp1\",\"usage\":{\"input_tokens\":1500,",
                "\"cached_input_tokens\":1200,\"cache_write_input_tokens\":100,",
                "\"output_tokens\":50,\"total_tokens\":1600}}}\n",
            ),
        )
        .unwrap();
        let state = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        state
            .execute_batch(&format!(
                "CREATE TABLE threads (
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                tokens_used INTEGER NOT NULL, rollout_path TEXT NOT NULL,
                archived INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO threads VALUES
                ('c1','/work/project','最近的 Codex 会话',100,200,1600,'{}',0);",
                rollout.display()
            ))
            .unwrap();
        let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        history
            .execute_batch(
                "CREATE TABLE thread_items (
                thread_id TEXT NOT NULL, item_id TEXT NOT NULL,
                rollout_ordinal INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
                item_type TEXT NOT NULL, item_json TEXT NOT NULL
             );",
            )
            .unwrap();
        drop(state);
        drop(history);

        let store = TranscriptStore::open(&tmp.path().join("dozer.db")).unwrap();
        // 预置旧版本留下的 UUID 键重复会话行:同名 c1 会话 + 把总量塞进
        // tokens_in 的 usage 行(旧 sqlite 路径的真实产物)。
        let legacy = tmp.path().join("c1.jsonl");
        std::fs::write(
            &legacy,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n",
                "{\"timestamp\":\"2026-10-08T02:00:05.000Z\",\"type\":\"token_usage_record\",",
                "\"payload\":{\"response_id\":\"resp_legacy\",\"usage\":{\"input_tokens\":1600,",
                "\"cached_input_tokens\":0,\"cache_write_input_tokens\":0,",
                "\"output_tokens\":0,\"total_tokens\":1600}}}\n",
            ),
        )
        .unwrap();
        store.ingest_session(AgentKind::Codex, &legacy).unwrap();

        assert_eq!(
            store
                .ingest_codex_sqlite_in(tmp.path(), Some("/work/project"))
                .unwrap(),
            1
        );
        // UUID 键重复行被清掉,只剩 rollout 文件名 stem 那份。
        let ids: Vec<String> = store
            .list_conversations_in(tmp.path(), "/work/project", Some(AgentKind::Codex), 10, 0)
            .unwrap()
            .into_iter()
            .map(|c| c.conversation_id)
            .collect();
        assert_eq!(ids, ["rollout-2026-10-08T10-00-00-aaa"]);
        // 用量来自 JSONL 精确拆分,而不是 tokens_used 总量。
        let usage = store
            .get_usage_summary_in(tmp.path(), "/work/project", None)
            .unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].1.turns, 1);
        assert_eq!(usage[0].1.tokens_in, 300);
        assert_eq!(usage[0].1.tokens_out, 50);
        assert_eq!(usage[0].1.tokens_cache_read, 1200);
        assert_eq!(usage[0].1.tokens_cache_write, 100);
    }

    #[test]
    fn open_on_pre_existing_db_without_is_error_column_adds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("old.db");
        // 模拟老库：手写不带 is_error 列的旧表结构。
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversations (
                    conversation_id TEXT PRIMARY KEY, agent_kind TEXT NOT NULL,
                    dir TEXT NOT NULL, file_path TEXT NOT NULL, title TEXT,
                    first_ts INTEGER NOT NULL, last_ts INTEGER NOT NULL,
                    turn_count INTEGER NOT NULL DEFAULT 0,
                    parsed_offset INTEGER NOT NULL DEFAULT 0,
                    file_size_at_parse INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE conversation_turns (
                    conversation_id TEXT NOT NULL, turn_index INTEGER NOT NULL,
                    message_key TEXT NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL,
                    tools_summary TEXT NOT NULL DEFAULT '[]', thinking INTEGER NOT NULL DEFAULT 0,
                    ts INTEGER, tool_calls INTEGER NOT NULL DEFAULT 0,
                    mutating_tool_calls INTEGER NOT NULL DEFAULT 0,
                    files_touched TEXT NOT NULL DEFAULT '[]',
                    tokens_in INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT 0,
                    tokens_cache_read INTEGER NOT NULL DEFAULT 0,
                    tokens_cache_write INTEGER NOT NULL DEFAULT 0, raw_json TEXT NOT NULL,
                    PRIMARY KEY (conversation_id, message_key)
                );",
            )
            .unwrap();
        }
        // open() 应该在老库上补出 is_error 列，不报错。
        let store = TranscriptStore::open(&db_path).unwrap();
        let conn = store.conn.lock().unwrap();
        let has_col: bool = conn
            .prepare("SELECT is_error FROM conversation_turns LIMIT 0")
            .is_ok();
        assert!(has_col, "老库 open() 后应该已经补上 is_error 列");
    }

    #[test]
    fn ingested_tool_result_is_error_flag_persists_and_is_queryable() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let text = concat!(
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":100,\"message\":{\"role\":\"user\",",
            "\"content\":\"帮我查一下\"}}\n",
            "{\"type\":\"user\",\"uuid\":\"u2\",\"timestamp\":200,\"message\":{\"role\":\"user\",",
            "\"content\":[{\"type\":\"tool_result\",\"is_error\":true,",
            "\"content\":\"boom\"}]}}\n"
        );
        let path = fixture(tmp.path(), "conv1.jsonl", text);
        store.ingest_session(AgentKind::Claude, &path).unwrap();
        let conversation_id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let turns = store
            .get_conversation_turns(&conversation_id, -1, 100)
            .unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].role, "tool_result");
        assert!(turns[1].is_error);
        assert!(!turns[0].is_error);
    }

    #[test]
    fn ingest_incremental_then_append() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let file = fixture(
            tmp.path(),
            "s1.jsonl",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"第一句\"}}\n",
        );

        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let turns = store.get_conversation_turns("s1", -1, 100).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "第一句");

        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        use std::io::Write;
        writeln!(
            f,
            "{{\"type\":\"assistant\",\"uuid\":\"u2\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"回复\"}}]}}}}"
        )
        .unwrap();
        drop(f);

        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let turns = store.get_conversation_turns("s1", -1, 100).unwrap();
        assert_eq!(turns.len(), 2, "增量摄取应该只新增第二条,不重复第一条");
        assert_eq!(turns[1].content, "回复");
    }

    #[test]
    fn half_written_line_is_not_consumed_until_completed() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let file = fixture(tmp.path(), "s1.jsonl", "{\"type\":\"user\",\"uuid\":\"u1\"");
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        assert!(
            store
                .get_conversation_turns("s1", -1, 100)
                .unwrap()
                .is_empty()
        );

        std::fs::write(
            &file,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"补完了\"}}\n",
        )
        .unwrap();
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let turns = store.get_conversation_turns("s1", -1, 100).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "补完了");
    }

    #[test]
    fn truncated_file_resets_cursor_and_upserts_without_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let file = fixture(
            tmp.path(),
            "s1.jsonl",
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"一\"}}\n",
                "{\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"role\":\"user\",\"content\":\"二\"}}\n",
            ),
        );
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        assert_eq!(
            store.get_conversation_turns("s1", -1, 100).unwrap().len(),
            2
        );

        // 截断成更短的内容(模拟文件被重写)。
        std::fs::write(
            &file,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"一(改过)\"}}\n",
        )
        .unwrap();
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let turns = store.get_conversation_turns("s1", -1, 100).unwrap();
        // u1 被 upsert 覆盖成新内容;u2 是"孤儿行"——按 spec"不做孤儿行
        // 清理"策略保留,不删除。
        let u1 = turns.iter().find(|t| t.content.contains("一(改过)"));
        assert!(u1.is_some(), "截断后重新解析应该覆盖 u1 的内容");
    }

    #[test]
    fn list_conversations_merges_three_agents_sorted_by_last_ts() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let claude_dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        let codebuddy_dir = dozer_core::agent_paths::codebuddy_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&codebuddy_dir).unwrap();
        let f1 = fixture(
            &claude_dir,
            "a.jsonl",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"claude 对话\"}}\n",
        );
        let f2 = fixture(
            &codebuddy_dir,
            "b.jsonl",
            "{\"id\":\"m1\",\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"codebuddy 对话\"}]}\n",
        );
        store.ingest_session(AgentKind::Claude, &f1).unwrap();
        store.ingest_session(AgentKind::Codebuddy, &f2).unwrap();

        let list = store
            .list_conversations_in(home.path(), "/proj", None, 10, 0)
            .unwrap();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|c| c.agent == AgentKind::Claude));
        assert!(list.iter().any(|c| c.agent == AgentKind::Codebuddy));

        let claude_only = store
            .list_conversations_in(home.path(), "/proj", Some(AgentKind::Claude), 10, 0)
            .unwrap();
        assert_eq!(claude_only.len(), 1);
        assert_eq!(claude_only[0].agent, AgentKind::Claude);
    }

    /// 回归测试：`list_conversations_in` 曾经完全没有 V8agent 的候选目录
    /// 分支（`Some(V8agent)` 落进 `_ => return Ok(Vec::new())`，`None`
    /// 分支的候选列表里压根没有它），导致哪怕 `conversations` 表里已经有
    /// 真实的 v8agent 数据，按项目查询也永远查不到——数据在库里，UI 却
    /// 看不到。
    #[test]
    fn list_conversations_includes_v8agent() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let v8agent_dir = dozer_core::agent_paths::v8agent_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&v8agent_dir).unwrap();
        let f = fixture(
            &v8agent_dir,
            "a.jsonl",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"v8agent 对话\"}}\n",
        );
        store.ingest_session(AgentKind::V8agent, &f).unwrap();

        let all = store
            .list_conversations_in(home.path(), "/proj", None, 10, 0)
            .unwrap();
        assert!(all.iter().any(|c| c.agent == AgentKind::V8agent));

        let v8agent_only = store
            .list_conversations_in(home.path(), "/proj", Some(AgentKind::V8agent), 10, 0)
            .unwrap();
        assert_eq!(v8agent_only.len(), 1);
        assert_eq!(v8agent_only[0].agent, AgentKind::V8agent);
    }

    /// Goose 的 transcript 是按项目建目录的 journal
    /// (`~/.dozer/agents/goose/projects/<cwd-key>/<session>.jsonl`),应像
    /// 其余四家按 `dir` 查询一样被 `list_conversations_in` 命中。
    #[test]
    fn list_conversations_includes_goose_by_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let goose_dir = dozer_core::agent_paths::goose_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&goose_dir).unwrap();
        let f = fixture(
            &goose_dir,
            "ds.jsonl",
            "{\"schema_version\":1,\"type\":\"goose_hook\",\"event\":\"UserPromptSubmit\",\"ts_ms\":1,\"dozer_session_id\":\"ds\",\"payload\":{\"message\":\"goose 对话\"}}\n",
        );
        store.ingest_session(AgentKind::Goose, &f).unwrap();

        let all = store
            .list_conversations_in(home.path(), "/proj", None, 10, 0)
            .unwrap();
        assert!(all.iter().any(|c| c.agent == AgentKind::Goose));

        let goose_only = store
            .list_conversations_in(home.path(), "/proj", Some(AgentKind::Goose), 10, 0)
            .unwrap();
        assert_eq!(goose_only.len(), 1);
        assert_eq!(goose_only[0].agent, AgentKind::Goose);
    }

    /// Aider 的 transcript 也是按项目建目录的 canonical JSONL
    /// (`~/.dozer/agents/aider/projects/<cwd-key>/<session>.jsonl`),应被
    /// `list_conversations_in` 命中。
    #[test]
    fn list_conversations_includes_aider_by_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let aider_dir = dozer_core::agent_paths::aider_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&aider_dir).unwrap();
        let f = fixture(
            &aider_dir,
            "ds.jsonl",
            "{\"schema_version\":1,\"type\":\"aider_message\",\"message_id\":\"m1\",\"role\":\"human\",\"content\":\"aider 对话\",\"ts_ms\":1}\n",
        );
        store.ingest_session(AgentKind::Aider, &f).unwrap();

        let all = store
            .list_conversations_in(home.path(), "/proj", None, 10, 0)
            .unwrap();
        assert!(all.iter().any(|c| c.agent == AgentKind::Aider));

        let aider_only = store
            .list_conversations_in(home.path(), "/proj", Some(AgentKind::Aider), 10, 0)
            .unwrap();
        assert_eq!(aider_only.len(), 1);
        assert_eq!(aider_only[0].agent, AgentKind::Aider);
    }

    /// 回归测试：`list_conversations_in` 曾经没有 Codex 的按 cwd 查询分支
    /// （`Some(Codex)` 落进 `_ => return Ok(Vec::new())`，`None` 分支只有四家
    /// 的 dir 候选，压根不碰 `cwd` 列），导致哪怕 `conversations` 表里已有
    /// 带 cwd 的真实 codex 数据，按项目查询也永远查不到。
    #[test]
    fn list_conversations_includes_codex_by_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        // Codex 不按项目建目录,直接放临时目录模拟——`ingest_session` 读文件头
        // `session_meta.payload.cwd` 落库,查询侧按 cwd 过滤,跟文件放哪无关。
        let f = fixture(
            tmp.path(),
            "rollout-1.jsonl",
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/proj/a\"}}\n",
                "{\"timestamp\":\"2026-09-21T02:50:44.030Z\",\"type\":\"response_item\",",
                "\"payload\":{\"type\":\"message\",\"id\":\"m1\",\"role\":\"user\",",
                "\"content\":[{\"type\":\"input_text\",\"text\":\"codex 对话\"}]}}\n",
            ),
        );
        store.ingest_session(AgentKind::Codex, &f).unwrap();

        let a = store
            .list_conversations_in(home.path(), "/proj/a", None, 10, 0)
            .unwrap();
        assert!(a.iter().any(|c| c.agent == AgentKind::Codex));

        let b = store
            .list_conversations_in(home.path(), "/proj/b", None, 10, 0)
            .unwrap();
        assert!(!b.iter().any(|c| c.agent == AgentKind::Codex));

        let codex_only = store
            .list_conversations_in(home.path(), "/proj/a", Some(AgentKind::Codex), 10, 0)
            .unwrap();
        assert_eq!(codex_only.len(), 1);
        assert_eq!(codex_only[0].agent, AgentKind::Codex);
    }

    #[test]
    fn list_conversations_respects_limit_and_offset() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let claude_dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&claude_dir).unwrap();
        for i in 0..3 {
            let f = fixture(
                &claude_dir,
                &format!("s{i}.jsonl"),
                &format!(
                    "{{\"type\":\"user\",\"uuid\":\"u{i}\",\"message\":{{\"role\":\"user\",\"content\":\"第{i}条\"}}}}\n"
                ),
            );
            store.ingest_session(AgentKind::Claude, &f).unwrap();
        }
        let page = store
            .list_conversations_in(home.path(), "/proj", None, 2, 0)
            .unwrap();
        assert_eq!(page.len(), 2);
    }

    #[test]
    fn get_conversation_turns_paginates_by_keyset() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let mut jsonl = String::new();
        for i in 0..5 {
            jsonl.push_str(&format!(
                "{{\"type\":\"user\",\"uuid\":\"u{i}\",\"message\":{{\"role\":\"user\",\"content\":\"第{i}条\"}}}}\n"
            ));
        }
        let file = fixture(tmp.path(), "s1.jsonl", &jsonl);
        store.ingest_session(AgentKind::Claude, &file).unwrap();

        let first_page = store.get_conversation_turns("s1", -1, 2).unwrap();
        assert_eq!(first_page.len(), 2);
        assert_eq!(first_page[0].turn_index, 0);
        assert_eq!(first_page[1].turn_index, 1);

        let last_seen = first_page[1].turn_index;
        let second_page = store.get_conversation_turns("s1", last_seen, 2).unwrap();
        assert_eq!(second_page.len(), 2);
        assert_eq!(second_page[0].turn_index, 2);
        assert_eq!(second_page[1].turn_index, 3);
    }

    #[test]
    fn get_conversation_turns_surfaces_thinking_text_and_tool_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let text = concat!(
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":100,\"message\":{\"role\":\"user\",",
            "\"content\":\"改一下 README\"}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":110,\"message\":{\"content\":[",
            "{\"type\":\"thinking\",\"thinking\":\"先看看现有内容\"},",
            "{\"type\":\"tool_use\",\"name\":\"Edit\",\"input\":{\"file_path\":\"README.md\"}},",
            "{\"type\":\"text\",\"text\":\"改好了\"}],",
            "\"usage\":{\"input_tokens\":100,\"output_tokens\":50,",
            "\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":2}}}\n"
        );
        let file = fixture(tmp.path(), "s2.jsonl", text);
        store.ingest_session(AgentKind::Claude, &file).unwrap();

        let turns = store.get_conversation_turns("s2", -1, 10).unwrap();
        let ai_turn = turns.iter().find(|t| t.role == "ai").unwrap();
        assert_eq!(ai_turn.thinking_text.as_deref(), Some("先看看现有内容"));
        assert_eq!(ai_turn.tool_calls.len(), 1);
        assert_eq!(ai_turn.tool_calls[0].summary, "Edit README.md");
        assert!(
            ai_turn.tool_calls[0]
                .input_json
                .as_deref()
                .unwrap()
                .contains("README.md")
        );
        // token 四列摄取阶段就落库了(`parse_claude_shaped_chunk` 抽
        // `message.usage`),`get_conversation_turns` 直接读列,不用像
        // thinking_text/tool_calls 那样读时重新解析 raw_json。
        assert_eq!(ai_turn.tokens_in, 100);
        assert_eq!(ai_turn.tokens_out, 50);
        assert_eq!(ai_turn.tokens_cache_read, 5);
        assert_eq!(ai_turn.tokens_cache_write, 2);
    }

    #[test]
    fn get_conversation_turns_surfaces_tool_call_and_result_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let text = concat!(
            "{\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":100,\"message\":{\"content\":[",
            "{\"type\":\"tool_use\",\"id\":\"toolu_01abc\",\"name\":\"Edit\",",
            "\"input\":{\"file_path\":\"README.md\"}},",
            "{\"type\":\"text\",\"text\":\"改好了\"}]}}\n",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":200,\"message\":{\"role\":\"user\",",
            "\"content\":[{\"tool_use_id\":\"toolu_01abc\",\"type\":\"tool_result\",",
            "\"content\":\"done\"}]}}\n"
        );
        let file = fixture(tmp.path(), "s3.jsonl", text);
        store.ingest_session(AgentKind::Claude, &file).unwrap();

        let turns = store.get_conversation_turns("s3", -1, 10).unwrap();
        let ai_turn = turns.iter().find(|t| t.role == "ai").unwrap();
        assert_eq!(ai_turn.tool_calls[0].id.as_deref(), Some("toolu_01abc"));
        let result_turn = turns.iter().find(|t| t.role == "tool_result").unwrap();
        assert_eq!(
            result_turn.tool_result_call_id.as_deref(),
            Some("toolu_01abc")
        );
    }

    #[test]
    fn backfill_project_ingests_only_that_projects_transcripts() {
        let home = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&db_dir.path().join("t.db")).unwrap();
        let cwd = "/proj/a";
        let claude_dir =
            dozer_core::agent_paths::claude_project_dir_in(home.path(), std::path::Path::new(cwd));
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("s1.jsonl"),
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"你好\"}}\n",
        )
        .unwrap();

        // `backfill_project` 内部用真实 `home_dir()`,这个测试没法直接控制
        // `HOME` 环境变量、也不该在单测里改全局状态——直接调用
        // `scan::discover_project_transcript_files_in` + `backfill::ingest_files`
        // 这条底层组合验证"两个函数拼起来行为对不对",`backfill_project`
        // 本身只是这两行的固定拼接,不单独测(实现阶段如果签名变化,这个测试
        // 需要跟着挪)。
        let files = super::scan::discover_project_transcript_files_in(
            home.path(),
            std::path::Path::new(cwd),
        );
        let n = crate::backfill::ingest_files(&store, files);
        assert_eq!(n, 1);
        assert_eq!(store.get_conversation_turns("s1", -1, 10).unwrap().len(), 1);
    }

    #[test]
    fn delete_project_transcripts_in_removes_only_that_project() {
        let home = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&home.path().join("t.db")).unwrap();

        let cwd_project = "/work/proj-a";
        let cwd_other = "/work/proj-b";

        let claude_a = dozer_core::agent_paths::claude_project_dir_in(
            home.path(),
            std::path::Path::new(cwd_project),
        );
        let claude_b = dozer_core::agent_paths::claude_project_dir_in(
            home.path(),
            std::path::Path::new(cwd_other),
        );
        std::fs::create_dir_all(&claude_a).unwrap();
        std::fs::create_dir_all(&claude_b).unwrap();
        std::fs::write(
            claude_a.join("s1.jsonl"),
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"你好\"}}\n",
        )
        .unwrap();
        std::fs::write(
            claude_b.join("s2.jsonl"),
            "{\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"role\":\"user\",\"content\":\"别的项目\"}}\n",
        )
        .unwrap();

        let files_a = super::scan::discover_project_transcript_files_in(
            home.path(),
            std::path::Path::new(cwd_project),
        );
        let files_b = super::scan::discover_project_transcript_files_in(
            home.path(),
            std::path::Path::new(cwd_other),
        );
        crate::backfill::ingest_files(&store, files_a);
        crate::backfill::ingest_files(&store, files_b);
        assert_eq!(
            store
                .list_conversations_in(home.path(), cwd_project, None, 100, 0)
                .unwrap()
                .len(),
            1
        );

        // 删 proj-a：它的对话(含 turns)被删，别的项目不受影响。
        let deleted = store
            .delete_project_transcripts_in(home.path(), cwd_project)
            .unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(
            store
                .list_conversations_in(home.path(), cwd_project, None, 100, 0)
                .unwrap()
                .len(),
            0
        );
        assert_eq!(store.get_conversation_turns("s1", -1, 10).unwrap().len(), 0);
        assert_eq!(
            store
                .list_conversations_in(home.path(), cwd_other, None, 100, 0)
                .unwrap()
                .len(),
            1
        );
    }

    /// 钉住 Digger 的「删除项目只清副本」(收尾计划 D1=A)依赖的事实:这个接口只删
    /// 数据库里的副本,用户 home 下的 transcript 原文件原样留着。真正会把 agent 缓存
    /// 目录移进回收站的是项目面板的 `spawn_delete_project`,不是这里。
    #[test]
    fn delete_project_transcripts_in_leaves_the_source_files_untouched() {
        let home = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&home.path().join("t.db")).unwrap();
        let cwd = "/work/proj-a";
        let dir =
            dozer_core::agent_paths::claude_project_dir_in(home.path(), std::path::Path::new(cwd));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("s1.jsonl");
        let body = "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"你好\"}}\n";
        std::fs::write(&source, body).unwrap();
        let files = super::scan::discover_project_transcript_files_in(
            home.path(),
            std::path::Path::new(cwd),
        );
        crate::backfill::ingest_files(&store, files);

        let deleted = store
            .delete_project_transcripts_in(home.path(), cwd)
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(
            store
                .get_conversation_turns("s1", -1, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            body,
            "原文件不能被动"
        );
        assert!(dir.is_dir(), "项目的 agent 存储目录也不能被动");
    }

    /// Codex 删除按 cwd 不按 dir(它的 dir 是日期目录,同目录混着所有项目),
    /// 删一个项目不能把同日期目录下别的项目的 Codex 会话一起清掉。
    #[test]
    fn delete_project_transcripts_in_removes_codex_by_cwd_only() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let codex_a = fixture(
            tmp.path(),
            "rollout-a.jsonl",
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/proj/a\"}}\n",
        );
        let codex_b = fixture(
            tmp.path(),
            "rollout-b.jsonl",
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/proj/b\"}}\n",
        );
        store.ingest_session(AgentKind::Codex, &codex_a).unwrap();
        store.ingest_session(AgentKind::Codex, &codex_b).unwrap();

        let deleted = store
            .delete_project_transcripts_in(home.path(), "/proj/a")
            .unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(
            store
                .list_conversations_in(home.path(), "/proj/a", None, 100, 0)
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            store
                .list_conversations_in(home.path(), "/proj/b", None, 100, 0)
                .unwrap()
                .len(),
            1
        );
    }

    /// 回归:项目删除曾用手写五家清单,漏了 v8agent,导致删项目后 v8agent 会话残留。
    #[test]
    fn delete_project_transcripts_in_also_removes_v8agent_and_spares_other_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let line = "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n";

        let a = std::path::Path::new("/proj/a");
        let b = std::path::Path::new("/proj/b");
        let a_dir = dozer_core::agent_paths::v8agent_project_dir_in(home.path(), a);
        let b_dir = dozer_core::agent_paths::v8agent_project_dir_in(home.path(), b);
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();
        let fa = fixture(&a_dir, "a.jsonl", line);
        let fb = fixture(&b_dir, "b.jsonl", line);
        store.ingest_session(AgentKind::V8agent, &fa).unwrap();
        store.ingest_session(AgentKind::V8agent, &fb).unwrap();

        let deleted = store
            .delete_project_transcripts_in(home.path(), "/proj/a")
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(
            store
                .list_conversations_in(home.path(), "/proj/a", None, 10, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .list_conversations_in(home.path(), "/proj/b", None, 10, 0)
                .unwrap()
                .len(),
            1,
            "别的项目的 v8agent 会话不能被波及"
        );
    }

    #[test]
    fn get_usage_summary_dedupes_forked_message_key_by_earliest_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&dir).unwrap();

        let original = fixture(
            &dir,
            "original.jsonl",
            "{\"type\":\"assistant\",\"uuid\":\"shared-1\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5},\"content\":[]}}\n",
        );
        store.ingest_session(AgentKind::Claude, &original).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(5));
        let forked = fixture(
            &dir,
            "forked.jsonl",
            concat!(
                "{\"type\":\"assistant\",\"uuid\":\"shared-1\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5},\"content\":[]}}\n",
                "{\"type\":\"assistant\",\"uuid\":\"new-1\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1},\"content\":[]}}\n",
            ),
        );
        store.ingest_session(AgentKind::Claude, &forked).unwrap();

        let rows = store
            .get_usage_summary_in(home.path(), "/proj", None)
            .unwrap();
        assert_eq!(rows.len(), 2);
        let original_row = rows
            .iter()
            .find(|(c, _)| c.conversation_id == "original")
            .unwrap();
        let forked_row = rows
            .iter()
            .find(|(c, _)| c.conversation_id == "forked")
            .unwrap();
        assert_eq!(original_row.1.tokens_in, 10, "原始会话拥有 shared-1 的用量");
        assert_eq!(
            forked_row.1.tokens_in, 3,
            "forked 会话里复制来的 shared-1 不重复计入,只有自己新增的 new-1 计入"
        );
    }

    #[test]
    fn get_usage_summary_breaks_first_ts_ties_deterministically() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&dir).unwrap();

        let a = fixture(
            &dir,
            "a.jsonl",
            "{\"type\":\"assistant\",\"uuid\":\"shared-tie\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":0},\"content\":[]}}\n",
        );
        let b = fixture(
            &dir,
            "b.jsonl",
            "{\"type\":\"assistant\",\"uuid\":\"shared-tie\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":0},\"content\":[]}}\n",
        );
        store.ingest_session(AgentKind::Claude, &a).unwrap();
        store.ingest_session(AgentKind::Claude, &b).unwrap();

        let rows = store
            .get_usage_summary_in(home.path(), "/proj", None)
            .unwrap();
        let total_tokens_in: u64 = rows.iter().map(|(_, u)| u.tokens_in).sum();
        assert_eq!(
            total_tokens_in, 10,
            "无论 first_ts 是否平局,shared-tie 只能被恰好一个会话计入一次"
        );
    }

    #[test]
    fn get_usage_summary_batches_multiple_conversations_without_cross_contamination() {
        // 单条 SQL 一次取回所有会话的回合、按 conversation_id 分桶聚合
        // (2026-08-21 重写，此前是每条会话各查一次、每次都重新全库扫描
        // owners CTE)——这个测试锁死"分桶不串台"这条正确性要求。
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&dir).unwrap();

        let a = fixture(
            &dir,
            "a.jsonl",
            "{\"type\":\"assistant\",\"uuid\":\"a-1\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1},\"content\":[]}}\n",
        );
        let b = fixture(
            &dir,
            "b.jsonl",
            "{\"type\":\"assistant\",\"uuid\":\"b-1\",\"message\":{\"usage\":{\"input_tokens\":20,\"output_tokens\":2},\"content\":[]}}\n",
        );
        // c 会话只有人类发言,没有 assistant usage——应该仍然出现在结果
        // 里,payload 是默认零值,不能因为没有匹配行就从结果集里消失。
        let c = fixture(
            &dir,
            "c.jsonl",
            "{\"type\":\"user\",\"uuid\":\"c-1\",\"message\":{\"role\":\"user\",\"content\":\"你好\"}}\n",
        );
        store.ingest_session(AgentKind::Claude, &a).unwrap();
        store.ingest_session(AgentKind::Claude, &b).unwrap();
        store.ingest_session(AgentKind::Claude, &c).unwrap();

        let rows = store
            .get_usage_summary_in(home.path(), "/proj", None)
            .unwrap();
        assert_eq!(rows.len(), 3);
        let usage_of = |id: &str| -> u64 {
            rows.iter()
                .find(|(c, _)| c.conversation_id == id)
                .unwrap()
                .1
                .tokens_in
        };
        assert_eq!(usage_of("a"), 10);
        assert_eq!(usage_of("b"), 20);
        assert_eq!(
            usage_of("c"),
            0,
            "没有 assistant usage 的会话仍应出现,只是用量为零"
        );
    }

    #[test]
    fn usage_turns_counts_human_messages_only() {
        // "回合"口径 2026-08-27 调整为只统计 human 发言数:AI 回合(assistant,
        // 即便带 usage)和工具调用的 tool_result 都不计入 `turns`,只有
        // `role == "human"` 的 user 消息才算。
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let cwd = std::path::Path::new("/proj");
        let dir = dozer_core::agent_paths::claude_project_dir_in(home.path(), cwd);
        std::fs::create_dir_all(&dir).unwrap();

        // 2 条 human + 1 条 ai(带 usage) + 1 条 tool_result。
        let lines = concat!(
            "{\"type\":\"user\",\"uuid\":\"h1\",\"timestamp\":100,\"message\":{\"role\":\"user\",\"content\":\"第一问\"}}\n",
            "{\"type\":\"user\",\"uuid\":\"h2\",\"timestamp\":200,\"message\":{\"role\":\"user\",\"content\":\"第二问\"}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":300,\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5},\"content\":[{\"type\":\"text\",\"text\":\"答复\"}]}}\n",
            "{\"type\":\"user\",\"uuid\":\"tr1\",\"timestamp\":400,\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"content\":\"结果\"}]}}\n"
        );
        fixture(&dir, "s.jsonl", lines);
        let path = dir.join("s.jsonl");
        store.ingest_session(AgentKind::Claude, &path).unwrap();

        // 全部回合数是 4,但 "回合"统计只算 human 的 2 条。
        let all = store.get_conversation_turns("s", -1, 100).unwrap();
        assert_eq!(all.len(), 4, "入库的原始回合是 4 条");

        let rows = store
            .get_usage_summary_in(home.path(), "/proj", None)
            .unwrap();
        assert_eq!(rows.len(), 1);
        let (_, usage) = &rows[0];
        assert_eq!(usage.turns, 2, "回合只统计 human 发言数");
        assert_eq!(
            usage.tokens_in, 10,
            "token 用量不受口径调整影响,仍按全量回合统计"
        );
        assert_eq!(usage.tool_calls, 0, "本夹具没有工具调用,tool_calls 仍为 0");
    }

    #[test]
    fn get_conversation_turns_returns_empty_without_matching_conversations_row() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        // 直接绕过 `ingest_session`,只手动插 conversation_turns,不插 conversations——
        // 复现"headless 任务处理如果忘记同时插 conversations 占位行"这个坑。
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO conversation_turns
                 (conversation_id, turn_index, message_key, role, content, tools_summary,
                  thinking, ts, tool_calls, mutating_tool_calls, files_touched,
                  tokens_in, tokens_out, tokens_cache_read, tokens_cache_write, raw_json, is_error)
                 VALUES ('orphan',0,'orphan:0','human','hi','[]',0,1,0,0,'[]',0,0,0,0,'{}',0)",
                [],
            )
            .unwrap();
        let turns = store.get_conversation_turns("orphan", -1, 10).unwrap();
        assert!(
            turns.is_empty(),
            "没有 conversations 行时,JOIN 应该拿不到任何数据"
        );
    }

    #[test]
    fn record_task_turns_creates_conversations_row_and_two_turns() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        store
            .record_task_turns(
                "task-session-1",
                AgentKind::Claude,
                "/tmp/proj",
                "修个 bug",
                "先看看这个 bug",
                "已经修好了,提交在 abc123",
            )
            .unwrap();
        let turns = store
            .get_conversation_turns("task-session-1", -1, 10)
            .unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, "human");
        assert_eq!(turns[1].role, "ai");
        assert_eq!(turns[1].content, "已经修好了,提交在 abc123");
    }

    #[test]
    fn record_task_turns_appends_on_second_call_without_duplicating_conversations_row() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&tmp.path().join("t.db")).unwrap();
        store
            .record_task_turns(
                "task-session-1",
                AgentKind::Claude,
                "/tmp/proj",
                "修个 bug",
                "第一句",
                "第一次回复",
            )
            .unwrap();
        store
            .record_task_turns(
                "task-session-1",
                AgentKind::Claude,
                "/tmp/proj",
                "修个 bug",
                "第二句",
                "第二次回复",
            )
            .unwrap();
        let turns = store
            .get_conversation_turns("task-session-1", -1, 10)
            .unwrap();
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[2].turn_index, 2);
        assert_eq!(turns[3].content, "第二次回复");
    }
    #[test]
    fn blocked_parse_does_not_hold_database_lock() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TranscriptStore::open(&dir.path().join("t.db")).unwrap());
        let file = fixture(
            dir.path(),
            "barrier.jsonl",
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"hello\"}}\n",
        );
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let a = entered.clone();
        let b = resume.clone();
        *store.parse_observer.lock().unwrap() = Some(Arc::new(move || {
            a.wait();
            b.wait();
        }));
        let copy = store.clone();
        let thread = std::thread::spawn(move || copy.ingest_session(AgentKind::Claude, &file));
        entered.wait();
        assert!(store.conn.try_lock().is_ok());
        assert!(
            store
                .get_conversation_turns("other", -1, 1)
                .unwrap()
                .is_empty()
        );
        resume.wait();
        thread.join().unwrap().unwrap();
    }
    #[test]
    fn different_sources_cannot_silently_share_conversation_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&dir.path().join("t.db")).unwrap();
        std::fs::create_dir(dir.path().join("other")).unwrap();
        let a = fixture(dir.path(), "same.jsonl", "{}\n");
        let b = fixture(&dir.path().join("other"), "same.jsonl", "{}\n");
        store.ingest_session(AgentKind::Claude, &a).unwrap();
        assert!(
            store
                .ingest_session(AgentKind::Claude, &b)
                .unwrap_err()
                .to_string()
                .contains("identity collision")
        );
    }
    #[test]
    fn large_source_commits_at_most_500_records_per_batch() {
        let dir = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&dir.path().join("t.db")).unwrap();
        let text=(0..1200).map(|i|format!("{{\"type\":\"user\",\"uuid\":\"u{i}\",\"message\":{{\"role\":\"user\",\"content\":\"record {i}\"}}}}\n")).collect::<String>();
        let file = fixture(dir.path(), "batch.jsonl", &text);
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        assert_eq!(
            store
                .get_conversation_turns("batch", -1, 2000)
                .unwrap()
                .len(),
            1200
        );
        let metrics = store.metrics();
        assert_eq!(metrics.committed_batches, 3);
        assert_eq!(metrics.read_bytes, text.len() as u64);
        assert!(metrics.max_batch_bytes <= 8 * 1024 * 1024);
    }
    fn json_line(id: &str, text: &str) -> String {
        format!(
            "{{\"type\":\"user\",\"uuid\":\"{id}\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n"
        )
    }
    #[test]
    fn replacement_preserves_distinct_indices_for_keyset_pagination() {
        let dir = tempfile::tempdir().unwrap();
        let store = TranscriptStore::open(&dir.path().join("t.db")).unwrap();
        let file = fixture(dir.path(), "replace.jsonl", &json_line("old", "old"));
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let replacement = fixture(dir.path(), "new.tmp", &json_line("new", "new"));
        std::fs::rename(replacement, &file).unwrap();
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        let first = store.get_conversation_turns("replace", -1, 1).unwrap();
        let second = store
            .get_conversation_turns("replace", first[0].turn_index, 1)
            .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].content, "new");
        assert!(second[0].turn_index > first[0].turn_index);
    }
    #[test]
    fn append_during_parse_is_consumed_once_without_holding_database_lock() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TranscriptStore::open(&dir.path().join("t.db")).unwrap());
        let file = fixture(dir.path(), "append.jsonl", &json_line("a", "first"));
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let a = entered.clone();
        let b = resume.clone();
        let first = std::sync::atomic::AtomicBool::new(true);
        *store.parse_observer.lock().unwrap() = Some(Arc::new(move || {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                a.wait();
                b.wait();
            }
        }));
        let copy = store.clone();
        let path = file.clone();
        let work = std::thread::spawn(move || copy.ingest_session(AgentKind::Claude, &path));
        entered.wait();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(json_line("b", "second").as_bytes())
            .unwrap();
        assert!(store.conn.try_lock().is_ok());
        resume.wait();
        work.join().unwrap().unwrap();
        store.ingest_session(AgentKind::Claude, &file).unwrap();
        assert_eq!(
            store
                .get_conversation_turns("append", -1, 10)
                .unwrap()
                .len(),
            2
        );
    }
    #[test]
    fn replacing_source_during_parse_does_not_commit_the_stale_batch() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TranscriptStore::open(&dir.path().join("t.db")).unwrap());
        let file = fixture(dir.path(), "race.jsonl", &json_line("old", "stale"));
        let entered = Arc::new(std::sync::Barrier::new(2));
        let resume = Arc::new(std::sync::Barrier::new(2));
        let a = entered.clone();
        let b = resume.clone();
        let first = std::sync::atomic::AtomicBool::new(true);
        *store.parse_observer.lock().unwrap() = Some(Arc::new(move || {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                a.wait();
                b.wait();
            }
        }));
        let copy = store.clone();
        let path = file.clone();
        let work = std::thread::spawn(move || copy.ingest_session(AgentKind::Claude, &path));
        entered.wait();
        let replacement = fixture(
            dir.path(),
            "replacement.tmp",
            &json_line("new", "replacement"),
        );
        std::fs::rename(replacement, &file).unwrap();
        resume.wait();
        work.join().unwrap().unwrap();
        let turns = store.get_conversation_turns("race", -1, 10).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "replacement");
    }
}
