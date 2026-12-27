//! Todo 存储:rusqlite,与 `ProjectStore`/`BookmarkStore`
//! 共享同一个 `dozer.db`(见 `main.rs` 里 `new` 时传入同一路径)。任务
//! 正文+全部元数据(派发记录/计划日期/完成时间)合并成一张表、一行一条
//! 任务,`id` 是稳定身份,取代 v1(`.dozer/todo.md` + `todo_meta.json`)
//! 靠"文本哈希"关联元数据的做法(2026-09-01 SQLite 迁移设计
//! `docs/superpowers/specs/2026-09-01-dozer-todo-sqlite-migration-design.md`)。

use anyhow::{Context, Result};
use dozer_core::protocol::{TodoInfo, TodoStoredStatus, TodoWorkState};
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, params};
use std::path::Path;
use std::sync::Mutex;

/// 新增任务时的可选项。
#[derive(Debug, Default, Clone, Copy)]
pub struct NewTodoOptions<'a> {
    pub actor: Option<&'a str>,
    pub category_id: Option<i64>,
    pub plan_date: Option<&'a str>,
    /// agent 写入、但由用户明确要求记录。
    pub user_requested: bool,
}

pub struct TodoStore {
    pub(crate) conn: Mutex<Connection>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn id_not_found(id: i64) -> anyhow::Error {
    anyhow::anyhow!("任务不存在: id={id}")
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

/// `YYYY-MM-DD` 严格格式(4 位年、2 位月日)且是合法公历日期。
fn parse_plan_date(s: &str) -> Option<(i64, u32, u32)> {
    let bytes = s.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// 把旧数据里的 `MM-DD`(也容忍缺前导零)补全为 `YYYY-MM-DD`:年份取任务
/// 创建时的年份;若该月日早于创建日 6 个月以上,算作下一年。
fn migrate_plan_date_value(value: &str, created_ms: u64) -> Option<String> {
    if parse_plan_date(value).is_some() {
        return None;
    }
    let (mm, dd) = value.split_once('-')?;
    if dd.contains('-') {
        return None;
    }
    let m: u32 = mm.trim().parse().ok()?;
    let d: u32 = dd.trim().parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let created_days = (created_ms / 86_400_000) as i64;
    let (cy, cm, cd) = civil_from_days(created_days);
    if d > days_in_month(cy, m) {
        return None;
    }
    // 创建日往前推 6 个月(月末夹到当月最后一天)。候选日期严格早于该
    // 阈值才算“早于创建日 6 个月以上”。
    let idx = cy * 12 + (cm as i64 - 1) - 6;
    let ty = idx.div_euclid(12);
    let tm = (idx.rem_euclid(12) + 1) as u32;
    let td = cd.min(days_in_month(ty, tm));
    let threshold = days_from_civil(ty, tm, td);
    let candidate = days_from_civil(cy, m, d);
    let year = if candidate < threshold { cy + 1 } else { cy };
    if d > days_in_month(year, m) {
        return None;
    }
    Some(format!("{year:04}-{m:02}-{d:02}"))
}

/// `RETURNING`/`SELECT` 都用这份列顺序,`query_row`/`query_map` 的行映射
/// 闭包与之一一对应。
/// `note` 的上限,与任务正文一致。
const MAX_NOTE_CHARS: usize = 10_000;

const TODO_COLUMNS: &str = "id, project_id, text, done, paused, rank, created_ms, \
    completed_at_ms, plan_date, dispatch_session_id, dispatch_at_ms, category_id, \
    assigned_agent, created_by, updated_by, work_state, note";

/// 只覆盖有 headless 适配器的四种(与 `dozerd::headless_agent::bare_program_name`
/// 覆盖面一致)——`assigned_agent` 列不会存其余三种。未识别字符串(理论上
/// 不会出现,防御性)落回 `None`,不是恐慌。
fn agent_from_label(s: &str) -> Option<dozer_core::protocol::AgentKind> {
    use dozer_core::protocol::AgentKind;
    match s {
        "claude" => Some(AgentKind::Claude),
        "codebuddy" => Some(AgentKind::Codebuddy),
        "opencode" => Some(AgentKind::Opencode),
        "goose" => Some(AgentKind::Goose),
        "aider" => Some(AgentKind::Aider),
        "v8agent" => Some(AgentKind::V8agent),
        _ => None,
    }
}

fn row_to_todo(row: &rusqlite::Row) -> rusqlite::Result<TodoInfo> {
    Ok(TodoInfo {
        id: row.get(0)?,
        project_id: row.get(1)?,
        text: row.get(2)?,
        done: row.get(3)?,
        paused: row.get(4)?,
        rank: row.get(5)?,
        created_ms: row.get::<_, i64>(6)? as u64,
        completed_at_ms: row.get::<_, Option<i64>>(7)?.map(|v| v as u64),
        plan_date: row.get(8)?,
        dispatch_session_id: row.get(9)?,
        dispatch_at_ms: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
        category_id: row.get(11)?,
        assigned_agent: row
            .get::<_, Option<String>>(12)?
            .and_then(|s| agent_from_label(&s)),
        created_by: row.get(13)?,
        updated_by: row.get(14)?,
        work_state: row
            .get::<_, Option<String>>(15)?
            .and_then(|s| TodoWorkState::from_wire(&s)),
        note: row.get(16)?,
    })
}

impl TodoStore {
    pub fn new(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("建库目录")?;
        }
        let conn = Connection::open(path).context("打开 SQLite")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS todos (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL,
                text TEXT NOT NULL,
                done INTEGER NOT NULL DEFAULT 0,
                paused INTEGER NOT NULL DEFAULT 0,
                rank INTEGER NOT NULL,
                created_ms INTEGER NOT NULL,
                completed_at_ms INTEGER,
                plan_date TEXT,
                dispatch_session_id TEXT,
                dispatch_at_ms INTEGER,
                category_id INTEGER,
                assigned_agent TEXT,
                created_by TEXT,
                updated_by TEXT,
                work_state TEXT,
                note TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_todos_project_order
                ON todos(project_id, done, paused, rank);
             CREATE INDEX IF NOT EXISTS idx_todos_dispatch_on_project
                ON todos(project_id, dispatch_at_ms);",
        )
        .context("建表")?;
        // 老库(建表时还没有 category_id/paused 列)迁移:CREATE TABLE IF NOT
        conn.execute_batch(crate::work_intervals::SCHEMA)
            .context("建工作时段表")?;
        conn.execute_batch(crate::commit_reviews::SCHEMA)
            .context("建复核结论表")?;
        conn.execute_batch(crate::requirement_reviews::SCHEMA)
            .context("建要求复核表")?;
        // EXISTS 对已存在的表不生效,新列需要单独补。SQLite 的 ALTER TABLE
        // ADD COLUMN 没有 IF NOT EXISTS 语法,靠 PRAGMA table_info 先查有没有
        // 再决定要不要补(同 transcripts.rs 的 is_error 列前例)。
        let has_category_id: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name = 'category_id'")?
            .exists([])?;
        if !has_category_id {
            conn.execute("ALTER TABLE todos ADD COLUMN category_id INTEGER", [])
                .context("迁移 category_id 列")?;
        }
        let has_paused: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name = 'paused'")?
            .exists([])?;
        if !has_paused {
            conn.execute(
                "ALTER TABLE todos ADD COLUMN paused INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .context("迁移 paused 列")?;
        }
        let has_assigned_agent: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name = 'assigned_agent'")?
            .exists([])?;
        if !has_assigned_agent {
            conn.execute("ALTER TABLE todos ADD COLUMN assigned_agent TEXT", [])
                .context("迁移 assigned_agent 列")?;
        }
        for column in ["created_by", "updated_by", "work_state", "note"] {
            let exists: bool = conn
                .prepare("SELECT 1 FROM pragma_table_info('todos') WHERE name = ?1")?
                .exists([column])?;
            if !exists {
                conn.execute(&format!("ALTER TABLE todos ADD COLUMN {column} TEXT"), [])
                    .with_context(|| format!("迁移 {column} 列"))?;
            }
        }
        // 一次性数据迁移:计划日期从旧 `MM-DD` 改为 `YYYY-MM-DD`。
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS todo_migrations (version INTEGER PRIMARY KEY);",
        )?;
        let migrated: i64 = conn.query_row(
            "SELECT COUNT(*) FROM todo_migrations WHERE version = 1",
            [],
            |r| r.get(0),
        )?;
        if migrated == 0 {
            let tx = conn.unchecked_transaction()?;
            let rows: Vec<(i64, String, i64)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, plan_date, created_ms FROM todos WHERE plan_date IS NOT NULL",
                )?;
                let mapped = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?;
                mapped.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (id, old, created_ms) in rows {
                if let Some(new_date) = migrate_plan_date_value(&old, created_ms.max(0) as u64) {
                    tx.execute(
                        "UPDATE todos SET plan_date = ?1 WHERE id = ?2",
                        params![new_date, id],
                    )?;
                }
            }
            tx.execute("INSERT INTO todo_migrations(version) VALUES (1)", [])?;
            tx.commit()?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 某项目全部任务:未完成的(含建议)按 rank 升序混排,新任务在最前;已完成沉底。
    pub fn list(&self, project_id: i64) -> Result<Vec<TodoInfo>> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!(
            "SELECT {TODO_COLUMNS} FROM todos WHERE project_id = ?1
             ORDER BY done ASC, rank ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([project_id], row_to_todo)?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &TodoInfo| {
                row.text.len()
                    + row.plan_date.as_ref().map_or(0, String::len)
                    + row.dispatch_session_id.as_ref().map_or(0, String::len)
            },
        )?)
    }

    /// 查单条任务(`SetTodoCategory` 校验分类归属用)。`id` 不存在返回
    /// `Err`。
    pub fn get(&self, id: i64) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!("SELECT {TODO_COLUMNS} FROM todos WHERE id = ?1");
        conn.query_row(&sql, [id], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 新增即置顶:新 rank = 当前待办最小 rank - 1(表内该项目还没有待办
    /// 时从 0 开始)。
    ///
    /// agent(或外部渠道)创建的任务以「建议」状态入库(`paused = 1`),等用户
    /// 在面板里接受(改成待办)或删除;`"user"` 与未声明写入方(`None`,旧客户端)
    /// 照旧直接是待办。
    pub fn add(&self, project_id: i64, text: &str, actor: Option<&str>) -> Result<TodoInfo> {
        self.add_with(
            project_id,
            text,
            NewTodoOptions {
                actor,
                ..Default::default()
            },
        )
    }

    pub fn add_with(
        &self,
        project_id: i64,
        text: &str,
        options: NewTodoOptions<'_>,
    ) -> Result<TodoInfo> {
        let NewTodoOptions {
            actor,
            category_id,
            plan_date,
            user_requested,
        } = options;
        if let Some(plan_date) = plan_date
            && parse_plan_date(plan_date).is_none()
        {
            anyhow::bail!("计划日期格式应为 YYYY-MM-DD: {plan_date}");
        }
        let conn = self.conn.lock_recover("todo.db");
        let min_rank: Option<i64> = conn.query_row(
            "SELECT MIN(rank) FROM todos WHERE project_id = ?1 AND done = 0",
            [project_id],
            |r| r.get(0),
        )?;
        let rank = min_rank.map(|r| r - 1).unwrap_or(0);
        let now = now_ms() as i64;
        let sql = format!(
            "INSERT INTO todos (project_id, text, done, paused, rank, created_ms, created_by, updated_by,
                                category_id, plan_date)
             VALUES (?1, ?2, 0, ?6, ?3, ?4, ?5, ?5, ?7, ?8) RETURNING {TODO_COLUMNS}"
        );
        let suggested = !user_requested && matches!(actor, Some(who) if who != "user");
        conn.query_row(
            &sql,
            params![
                project_id,
                text,
                rank,
                now,
                actor,
                suggested,
                category_id,
                plan_date
            ],
            row_to_todo,
        )
        .map_err(Into::into)
    }

    /// `done` 从假变真时写 `completed_at_ms = now`,真变假时清空——与现状
    /// `completed_at_for_toggle` 纯函数行为等价,合并进这一次 UPDATE。真
    /// (已完成)时同时清 `paused`(把一个已搁置任务勾成完成,不应同时残留
    /// "搁置"),假时不动 `paused`(取消勾选只回到待办/进行中,停不停搁置由
    /// 用户用状态下拉决定)。`id` 不存在 → `Err`。
    pub fn toggle(&self, id: i64, done: bool, actor: Option<&str>) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let completed_at_ms: Option<i64> = done.then(|| now_ms() as i64);
        let sql = format!(
            "UPDATE todos SET done = ?1,
                completed_at_ms = ?2,
                work_state = NULL,
                note = NULL,
                paused = CASE WHEN ?1 = 1 THEN 0 ELSE paused END,
                updated_by = ?4
             WHERE id = ?3 RETURNING {TODO_COLUMNS}"
        );
        let todo = conn
            .query_row(&sql, params![done, completed_at_ms, id, actor], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => anyhow::Error::from(e),
            })?;
        crate::work_intervals::close_open(&conn, id, now_ms());
        Ok(todo)
    }

    /// 把任务设为某个已存储逻辑状态(`TodoStoredStatus`),一次 UPDATE 原子落定
    /// (覆盖 `done`/`paused`/`work_state`/派发记录的组合,避免分两步落盘被打断
    /// 的脏状态)。语义:
    /// - `Todo`:撤销完成与搁置、清进行状态、摘派发(拿回即脱离会话)。
    /// - `Suspended`:撤销完成、置搁置、清进行状态、摘派发。
    /// - `InProgress` / `Review` / `Blocked`:撤销完成与搁置、写进行状态,派发记录保留。
    ///   只有用户能把**已完成**的任务改回这两种状态。
    /// - `Done`:置完成、撤销搁置、清进行状态、写 `completed_at_ms`。
    pub fn set_status(
        &self,
        id: i64,
        status: TodoStoredStatus,
        actor: Option<&str>,
    ) -> Result<TodoInfo> {
        self.set_status_with_note(id, status, actor, None)
    }

    /// 改状态,并记下 agent 的说明(`note` 字段,正文不动,只留最新一条):
    /// agent 设受阻时必填;设待验收时给了就写、没给就清掉;设进行中、以及
    /// 用户改任何状态都清掉。被拒绝时任务原样不变。
    pub fn set_status_with_note(
        &self,
        id: i64,
        status: TodoStoredStatus,
        actor: Option<&str>,
        note: Option<&str>,
    ) -> Result<TodoInfo> {
        let by_user = actor == Some("user");
        let note = note.filter(|note| !note.trim().is_empty());
        if note.is_some_and(|note| note.chars().count() > MAX_NOTE_CHARS) {
            anyhow::bail!("note 超过 {MAX_NOTE_CHARS} 字符,请精简: id={id}");
        }
        if status == TodoStoredStatus::Blocked && actor.is_some() && !by_user && note.is_none() {
            anyhow::bail!("设为受阻必须用 note 写明卡在哪里: id={id}");
        }
        let note = match status {
            TodoStoredStatus::Review | TodoStoredStatus::Blocked if !by_user => note,
            _ => None,
        };
        let conn = self.conn.lock_recover("todo.db");
        let now = now_ms() as i64;
        let (done, paused, unset_dispatch, completed, work) = match status {
            TodoStoredStatus::Done => (1, 0, false, Some(now), None),
            TodoStoredStatus::Suspended => (0, 1, true, None, None),
            TodoStoredStatus::Todo => (0, 0, true, None, None),
            TodoStoredStatus::InProgress => (0, 0, false, None, Some(TodoWorkState::InProgress)),
            TodoStoredStatus::Review => (0, 0, false, None, Some(TodoWorkState::Review)),
            TodoStoredStatus::Blocked => (0, 0, false, None, Some(TodoWorkState::Blocked)),
        };
        let keep_done = work.is_some() && actor != Some("user");
        let sql = format!(
            "UPDATE todos SET done = ?1, paused = ?2,
                dispatch_session_id = CASE WHEN ?3 THEN NULL ELSE dispatch_session_id END,
                dispatch_at_ms = CASE WHEN ?3 THEN NULL ELSE dispatch_at_ms END,
                completed_at_ms = ?4,
                updated_by = ?6,
                work_state = ?7,
                note = ?9
             WHERE id = ?5 AND (?8 = 0 OR (done = 0 AND paused = 0)) RETURNING {TODO_COLUMNS}"
        );
        let todo = conn
            .query_row(
                &sql,
                params![
                    done,
                    paused,
                    unset_dispatch,
                    completed,
                    id,
                    actor,
                    work.map(TodoWorkState::as_str),
                    keep_done,
                    note
                ],
                row_to_todo,
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows if keep_done => {
                    // 区分「建议」与其它情况,让 agent 知道该停下而不是换个办法重试。
                    let suggested = conn
                        .query_row(
                            "SELECT paused = 1 AND done = 0 FROM todos WHERE id = ?1",
                            [id],
                            |row| row.get::<_, bool>(0),
                        )
                        .unwrap_or(false);
                    if suggested {
                        anyhow::anyhow!("任务还是建议,需用户接受后才能开始做,请跳过: id={id}")
                    } else {
                        anyhow::anyhow!("任务不存在或已经完成,不能改状态: id={id}")
                    }
                }
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })?;
        // 离开"进行中"就结束时段;拒绝时上面已经返回。
        if status != TodoStoredStatus::InProgress {
            crate::work_intervals::close_open(&conn, id, now_ms());
        }
        Ok(todo)
    }

    /// 重新交给 agent 处理时清掉进行状态(否则界面还停在"待验收")、上一轮的
    /// 说明,并结束上一轮的工作时段。
    pub fn clear_work_state(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock_recover("todo.db");
        conn.execute(
            "UPDATE todos SET work_state = NULL, note = NULL WHERE id = ?1",
            [id],
        )?;
        crate::work_intervals::close_open(&conn, id, now_ms());
        Ok(())
    }

    pub fn edit_text(&self, id: i64, text: &str, actor: Option<&str>) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!(
            "UPDATE todos SET text = ?1, updated_by = ?3 WHERE id = ?2 RETURNING {TODO_COLUMNS}"
        );
        conn.query_row(&sql, params![text, id, actor], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 删除一条任务(只由用户在界面发起;`dozer-mcp` 不暴露删除工具)。
    /// 不可恢复;`id` 不存在 → `Err`;有排队中/执行中的无头执行 → `Err`
    /// (删掉后 agent 仍会改项目文件,且界面上再也看不到、停不掉)。
    pub fn delete(&self, id: i64, _actor: Option<&str>) -> Result<()> {
        let conn = self.conn.lock_recover("todo.db");
        // attempt 表与 todos 同库,由 `TaskExecutionStore` 建;单独开 todo 库时没有。
        let has_attempts: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'task_execution_attempts')",
            [],
            |row| row.get(0),
        )?;
        // 判断与删除在同一条语句里,中间插不进新的准入。
        let sql = if has_attempts {
            "DELETE FROM todos WHERE id = ?1 AND NOT EXISTS (
                SELECT 1 FROM task_execution_attempts
                WHERE todo_id = ?1 AND status IN ('queued', 'running'))"
        } else {
            "DELETE FROM todos WHERE id = ?1"
        };
        if conn.execute(sql, [id])? == 0 {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM todos WHERE id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            return Err(if exists {
                anyhow::anyhow!("任务正在执行中,无法删除")
            } else {
                id_not_found(id)
            });
        }
        crate::work_intervals::delete_for(&conn, id);
        crate::commit_reviews::delete_for(&conn, id);
        crate::requirement_reviews::delete_for(&conn, id);
        Ok(())
    }

    pub fn set_plan_date(&self, id: i64, plan_date: Option<&str>) -> Result<TodoInfo> {
        if let Some(plan_date) = plan_date
            && parse_plan_date(plan_date).is_none()
        {
            anyhow::bail!("计划日期格式应为 YYYY-MM-DD: {plan_date}");
        }
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!("UPDATE todos SET plan_date = ?1 WHERE id = ?2 RETURNING {TODO_COLUMNS}");
        conn.query_row(&sql, params![plan_date, id], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 指派随身 agent 去 headless 干这条任务(干完回填 `process_agent` / 两条
    /// `__chat` turn,派生回 `session_id`)。指派不申请也不会清掉已有
    /// `dispatch_at_ms` 存活派发。
    pub fn assign_agent(
        &self,
        id: i64,
        agent: dozer_core::protocol::AgentKind,
    ) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let label = agent.label().to_string();
        let sql =
            format!("UPDATE todos SET assigned_agent = ?1 WHERE id = ?2 RETURNING {TODO_COLUMNS}");
        conn.query_row(&sql, params![label, id], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 首次真正触发 headless 处理时,由 `task_processor` 铸造好
    /// `session_id` 后写回;之后每次处理复用同一个,不再变化。**不**碰
    /// `assigned_agent`——那是独立的"长期指派给谁"状态,`dispatch_session_id`
    /// 只是"当前处理会话"标识,两者互不清空(此前误加过
    /// `assigned_agent = NULL`,会导致任务处理一轮后从轮询扫描里永久消失、
    /// 也会让"处理"按钮后续调用因 `assigned_agent` 为空而直接报错,已修复)。
    pub fn set_dispatch_session(&self, id: i64, session_id: &str) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let now = now_ms() as i64;
        let sql = format!(
            "UPDATE todos SET dispatch_session_id = ?1, dispatch_at_ms = ?2, work_state = NULL, note = NULL
             WHERE id = ?3 RETURNING {TODO_COLUMNS}"
        );
        conn.query_row(&sql, params![session_id, now, id], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 某分类下已指派但未完成的任务(供 `task_poller` 扫描用)。
    pub fn list_assigned_incomplete_in_category(&self, category_id: i64) -> Result<Vec<TodoInfo>> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!(
            "SELECT {TODO_COLUMNS} FROM todos
             WHERE category_id = ?1 AND done = 0 AND assigned_agent IS NOT NULL
               AND work_state IS NULL
             ORDER BY rank ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([category_id], row_to_todo)?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &TodoInfo| {
                row.text.len()
                    + row.plan_date.as_ref().map_or(0, String::len)
                    + row.dispatch_session_id.as_ref().map_or(0, String::len)
            },
        )?)
    }

    /// 分页拉某项目"需要推进"的活动派发任务:进行中(`done=0,paused=0`)里
    /// 有存活派发(`dispatch_at_ms NOT NULL`)的那些,从小到大取 `limit` 条
    /// (给 dispatch_at 加索引以保证稳定升序)。
    pub fn dispatchable_pending(&self, project_id: i64, limit: i64) -> Result<Vec<TodoInfo>> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!(
            "SELECT {TODO_COLUMNS} FROM todos
             WHERE project_id = ?1 AND done = 0 AND paused = 0
               AND dispatch_at_ms IS NOT NULL
             ORDER BY dispatch_at_ms ASC
             LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![project_id, limit], row_to_todo)?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &TodoInfo| {
                row.text.len()
                    + row.plan_date.as_ref().map_or(0, String::len)
                    + row.dispatch_session_id.as_ref().map_or(0, String::len)
            },
        )?)
    }

    /// `[dispatch_session_id] = ?` 为空的都行的稳定备用 id 源不用加索引。
    /// 全表查归自己 project 下 `[dispatch_at_ms] IS NOT NULL`：选中的调度用
    /// 例行被 processnow 打断,完成后清空,避免再被秒级轮询拾起来反复开进程。
    /// 补充索引(见 `new()`)。返回带 `done`/`paused`(前端进度判定用)。
    pub fn occupying_sessions(&self, project_id: i64) -> Result<Vec<TodoInfo>> {
        let conn = self.conn.lock_recover("todo.db");
        let sql = format!(
            "SELECT {TODO_COLUMNS} FROM todos
             WHERE project_id = ?1 AND dispatch_at_ms IS NOT NULL
             ORDER BY rank ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([project_id], row_to_todo)?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |row: &TodoInfo| {
                row.text.len()
                    + row.plan_date.as_ref().map_or(0, String::len)
                    + row.dispatch_session_id.as_ref().map_or(0, String::len)
            },
        )?)
    }

    /// 挂/摘任务的分类。`category_id: None` 摘掉分类(变回未分类)。
    /// **不校验** `category_id` 指向的分类是否存在——那是跨 store 的
    /// 校验,`TodoStore` 不知道 `CategoryStore` 的存在,交给
    /// `server.rs` 的请求处理器在调用前做(见 Task 4)。`id` 不存在
    /// 返回 `Err`。
    pub fn set_category(&self, id: i64, category_id: Option<i64>) -> Result<TodoInfo> {
        let conn = self.conn.lock_recover("todo.db");
        let sql =
            format!("UPDATE todos SET category_id = ?1 WHERE id = ?2 RETURNING {TODO_COLUMNS}");
        conn.query_row(&sql, params![category_id, id], row_to_todo)
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })
    }

    /// 把 `id` 挪到 `after_id` 之后(`None` = 待办块最前);只在待办子集内
    /// 生效。做法:取该 project 全部待办 id(按当前 rank 升序),摘出 `id`
    /// 插到目标位置,对整个待办子集重新编号(0..N-1)——待办条数通常几十
    /// 条以内,全量重编号比"两个相邻 rank 间插值"更简单且不存在整数间隙
    /// 耗尽的问题,一次事务内完成,防止中途崩溃留下部分重排的脏状态。
    /// `after_id` 不在当前待办里(比如已经是已完成,或调用方传了脏 id)
    /// 时退化为"挪到待办块末尾",不报错。
    pub fn reorder(&self, id: i64, after_id: Option<i64>) -> Result<TodoInfo> {
        let mut conn = self.conn.lock_recover("todo.db");
        let project_id: i64 = conn
            .query_row(
                "SELECT project_id FROM todos WHERE id = ?1 AND done = 0",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => id_not_found(id),
                e => e.into(),
            })?;
        let mut pending_ids: Vec<i64> = {
            let mut stmt = conn.prepare(
                "SELECT id FROM todos WHERE project_id = ?1 AND done = 0 ORDER BY rank ASC",
            )?;
            stmt.query_map([project_id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(pos) = pending_ids.iter().position(|&x| x == id) else {
            return Err(id_not_found(id));
        };
        pending_ids.remove(pos);
        let insert_at = match after_id {
            None => 0,
            Some(aid) => pending_ids
                .iter()
                .position(|&x| x == aid)
                .map(|p| p + 1)
                .unwrap_or(pending_ids.len()),
        };
        pending_ids.insert(insert_at, id);
        let tx = conn.transaction()?;
        for (rank, task_id) in pending_ids.iter().enumerate() {
            tx.execute(
                "UPDATE todos SET rank = ?1 WHERE id = ?2",
                params![rank as i64, task_id],
            )?;
        }
        tx.commit()?;
        let sql = format!("SELECT {TODO_COLUMNS} FROM todos WHERE id = ?1");
        conn.query_row(&sql, [id], row_to_todo).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_refuses_a_task_with_an_active_execution() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("t.db");
        let todos = TodoStore::new(&db).unwrap();
        crate::task_execution::TaskExecutionStore::open(&db).unwrap();
        let id = todos.add(1, "跑着的任务", None).unwrap().id;
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO task_execution_attempts
             (attempt_id, todo_id, input_generation, input_fingerprint, status, created_ms)
             VALUES ('a', ?1, 1, 'f', 'running', 0)",
            [id],
        )
        .unwrap();

        assert!(
            todos
                .delete(id, None)
                .unwrap_err()
                .to_string()
                .contains("执行中")
        );
        conn.execute(
            "UPDATE task_execution_attempts SET status = 'succeeded'",
            [],
        )
        .unwrap();
        todos.delete(id, None).unwrap();
        assert!(todos.delete(id, None).is_err(), "已删除的 id 应报不存在");
    }

    fn store() -> (tempfile::TempDir, TodoStore) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("t.db");
        let store = TodoStore::new(&db).unwrap();
        (dir, store)
    }

    #[test]
    fn add_list_and_toggle() {
        let (_dir, store) = store();
        let t = store.add(1, "写 spec", None).unwrap();
        assert_eq!(t.text, "写 spec");
        assert!(!t.done);
        assert_eq!(t.completed_at_ms, None);

        let listed = store.list(1).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, t.id);

        let toggled = store.toggle(t.id, true, None).unwrap();
        assert!(toggled.done);
        assert!(toggled.completed_at_ms.is_some());

        let untoggled = store.toggle(t.id, false, None).unwrap();
        assert!(!untoggled.done);
        assert_eq!(untoggled.completed_at_ms, None);
    }

    #[test]
    fn add_with_writes_category_and_plan_date_together() {
        let (_dir, store) = store();
        let t = store
            .add_with(
                1,
                "带选项",
                NewTodoOptions {
                    category_id: Some(7),
                    plan_date: Some("2026-12-23"),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(t.category_id, Some(7));
        assert_eq!(t.plan_date.as_deref(), Some("2026-12-23"));
    }

    #[test]
    fn user_requested_tasks_skip_the_suggestion_box_and_notes_append() {
        let (_dir, store) = store();
        let asked = store
            .add_with(
                1,
                "用户让记的",
                NewTodoOptions {
                    actor: Some("claude"),
                    user_requested: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!asked.paused);
        assert_eq!(asked.created_by.as_deref(), Some("claude"));
        let found = store.add(1, "agent 自己发现的", Some("claude")).unwrap();
        assert!(found.paused);
        // 建议与待办按新增倒序混排,不再分组。
        let ids: Vec<i64> = store.list(1).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(ids, [found.id, asked.id]);
        let noted = store
            .set_status_with_note(
                asked.id,
                TodoStoredStatus::Review,
                Some("claude"),
                Some("结果"),
            )
            .unwrap();
        assert_eq!(noted.text, "用户让记的");
        assert_eq!(noted.note.as_deref(), Some("结果"));
    }

    #[test]
    fn a_blocked_task_keeps_that_state_and_its_reason() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        let t = store
            .set_status_with_note(
                t.id,
                TodoStoredStatus::Blocked,
                Some("claude"),
                Some("缺权限"),
            )
            .unwrap();
        assert_eq!(t.work_state, Some(TodoWorkState::Blocked));
        assert!(!t.done && !t.paused);
        assert_eq!(
            (t.text.as_str(), t.note.as_deref()),
            ("任务", Some("缺权限"))
        );
    }

    fn blocked(store: &TodoStore, id: i64) -> TodoInfo {
        store
            .set_status_with_note(
                id,
                TodoStoredStatus::Blocked,
                Some("claude"),
                Some("缺权限"),
            )
            .unwrap()
    }

    #[test]
    fn blocked_without_note_is_rejected_and_nothing_changes() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        for note in [None, Some("  \n")] {
            let err = store
                .set_status_with_note(t.id, TodoStoredStatus::Blocked, Some("claude"), note)
                .unwrap_err();
            assert!(err.to_string().contains("卡在哪里"), "{err}");
        }
        assert_eq!(store.list(1).unwrap()[0], t);
    }

    #[test]
    fn review_without_note_clears_the_blocked_reason() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        blocked(&store, t.id);
        let t = store
            .set_status(t.id, TodoStoredStatus::Review, Some("claude"))
            .unwrap();
        assert_eq!(t.note, None);
    }

    #[test]
    fn in_progress_user_status_toggle_and_dispatch_clear_the_note() {
        let (_dir, store) = store();
        let id = store.add(1, "任务", None).unwrap().id;
        blocked(&store, id);
        let t = store
            .set_status_with_note(id, TodoStoredStatus::InProgress, Some("claude"), Some("x"))
            .unwrap();
        assert_eq!(t.note, None);
        blocked(&store, id);
        let t = store
            .set_status(id, TodoStoredStatus::Review, Some("user"))
            .unwrap();
        assert_eq!(t.note, None);
        blocked(&store, id);
        assert_eq!(store.toggle(id, true, Some("user")).unwrap().note, None);
        let other = store.add(1, "另一条", None).unwrap().id;
        blocked(&store, other);
        assert_eq!(store.set_dispatch_session(other, "s").unwrap().note, None);
    }

    #[test]
    fn editing_other_fields_keeps_the_note() {
        let (_dir, store) = store();
        let id = store.add(1, "任务", None).unwrap().id;
        blocked(&store, id);
        let t = store.edit_text(id, "新正文", Some("user")).unwrap();
        assert_eq!(t.note.as_deref(), Some("缺权限"));
    }

    #[test]
    fn rejected_status_change_keeps_the_old_note() {
        let (_dir, store) = store();
        let id = store.add(1, "任务", None).unwrap().id;
        blocked(&store, id);
        let too_long = "字".repeat(MAX_NOTE_CHARS + 1);
        let err = store
            .set_status_with_note(
                id,
                TodoStoredStatus::Review,
                Some("claude"),
                Some(&too_long),
            )
            .unwrap_err();
        assert!(err.to_string().contains("10000"), "{err}");
        let kept = &store.list(1).unwrap()[0];
        assert_eq!(kept.note.as_deref(), Some("缺权限"));
        assert_eq!(kept.work_state, Some(TodoWorkState::Blocked));
    }

    #[test]
    fn old_database_gets_the_note_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("todos.db");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE todos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, project_id INTEGER NOT NULL,
                    text TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0,
                    paused INTEGER NOT NULL DEFAULT 0, rank INTEGER NOT NULL, created_ms INTEGER NOT NULL,
                    completed_at_ms INTEGER, plan_date TEXT, dispatch_session_id TEXT,
                    dispatch_at_ms INTEGER);
                 INSERT INTO todos (project_id, text, rank, created_ms) VALUES (1, '旧', 0, 0);",
            )
            .unwrap();
        let store = TodoStore::new(&path).unwrap();
        assert_eq!(store.list(1).unwrap()[0].note, None);
    }

    #[test]
    fn an_agent_cannot_start_a_suggested_task_but_the_user_can() {
        let (_dir, store) = store();
        let t = store.add(1, "agent 发现的", Some("claude")).unwrap();
        for status in [
            TodoStoredStatus::InProgress,
            TodoStoredStatus::Review,
            TodoStoredStatus::Blocked,
        ] {
            let err = store
                .set_status_with_note(t.id, status, Some("claude"), Some("备注"))
                .unwrap_err();
            assert!(err.to_string().contains("建议"), "{err}");
        }
        let kept = &store.list(1).unwrap()[0];
        assert!(kept.paused && kept.text == "agent 发现的");
        let started = store
            .set_status(t.id, TodoStoredStatus::InProgress, Some("user"))
            .unwrap();
        assert!(!started.paused);
    }

    #[test]
    fn toggle_unknown_id_errors() {
        let (_dir, store) = store();
        assert!(store.toggle(999, true, None).is_err());
    }

    #[test]
    fn add_prepends_new_task_before_existing_pending() {
        let (_dir, store) = store();
        let first = store.add(1, "第一条", None).unwrap();
        let second = store.add(1, "第二条", None).unwrap();
        let listed = store.list(1).unwrap();
        assert_eq!(listed[0].id, second.id, "后加的排最前");
        assert_eq!(listed[1].id, first.id);
    }

    #[test]
    fn done_tasks_sink_below_pending_regardless_of_rank() {
        let (_dir, store) = store();
        let a = store.add(1, "A", None).unwrap();
        let b = store.add(1, "B", None).unwrap();
        store.toggle(a.id, true, None).unwrap();
        let listed = store.list(1).unwrap();
        assert_eq!(listed[0].id, b.id, "待办在前");
        assert_eq!(listed[1].id, a.id, "已完成沉底");
    }

    #[test]
    fn edit_text_updates_and_unknown_id_errors() {
        let (_dir, store) = store();
        let t = store.add(1, "旧文字", None).unwrap();
        let edited = store.edit_text(t.id, "新文字", None).unwrap();
        assert_eq!(edited.text, "新文字");
        assert!(store.edit_text(999, "x", None).is_err());
    }

    #[test]
    fn set_plan_date_sets_and_clears() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        let with_date = store.set_plan_date(t.id, Some("2026-08-10")).unwrap();
        assert_eq!(with_date.plan_date, Some("2026-08-10".to_string()));
        assert!(store.set_plan_date(t.id, Some("08-10")).is_err());
        assert!(store.set_plan_date(t.id, Some("2026-02-30")).is_err());
        let cleared = store.set_plan_date(t.id, None).unwrap();
        assert_eq!(cleared.plan_date, None);
    }

    fn ms_at_noon(y: i64, m: u32, d: u32) -> u64 {
        let days = days_from_civil(y, m, d);
        (days * 86_400_000 + 12 * 3_600_000) as u64
    }

    #[test]
    fn legacy_month_day_plan_dates_migrate_once_with_cross_year_rules() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("migrate.db");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE todos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id INTEGER NOT NULL,
                    text TEXT NOT NULL,
                    done INTEGER NOT NULL DEFAULT 0,
                    paused INTEGER NOT NULL DEFAULT 0,
                    rank INTEGER NOT NULL,
                    created_ms INTEGER NOT NULL,
                    completed_at_ms INTEGER,
                    plan_date TEXT,
                    dispatch_session_id TEXT,
                    dispatch_at_ms INTEGER,
                    category_id INTEGER,
                    assigned_agent TEXT
                 );",
            )
            .unwrap();
            let rows = [
                (1, "01-05", ms_at_noon(2026, 12, 20)),
                (2, "07-05", ms_at_noon(2026, 12, 20)),
                (3, "12-23", ms_at_noon(2026, 6, 15)),
                (4, "10-09", ms_at_noon(2026, 6, 15)),
                (5, "01-15", ms_at_noon(2025, 12, 1)),
                // 恰好 6 个月之前不算「6 个月以上」,留在创建年。
                (6, "01-01", ms_at_noon(2026, 7, 1)),
            ];
            for (id, plan_date, created_ms) in rows {
                conn.execute(
                    "INSERT INTO todos (id, project_id, text, done, rank, created_ms, plan_date)
                     VALUES (?1, 1, '任务', 0, 0, ?2, ?3)",
                    params![id, created_ms as i64, plan_date],
                )
                .unwrap();
            }
        }
        let store = TodoStore::new(&db).unwrap();
        let dates: Vec<(i64, Option<String>)> = store
            .list(1)
            .unwrap()
            .into_iter()
            .map(|t| (t.id, t.plan_date))
            .collect();
        assert_eq!(
            dates,
            vec![
                (1, Some("2027-01-05".into())),
                (2, Some("2026-07-05".into())),
                (3, Some("2026-12-23".into())),
                (4, Some("2026-10-09".into())),
                (5, Some("2026-01-15".into())),
                (6, Some("2026-01-01".into())),
            ]
        );
        drop(store);
        // 迁移只跑一次:之后即使库里再出现 MM-DD 也不会再被改写。
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO todos (project_id, text, done, rank, created_ms, plan_date)
                 VALUES (1, '手动旧值', 0, 1, ?1, '03-04')",
                params![ms_at_noon(2026, 12, 20) as i64],
            )
            .unwrap();
        }
        let reopened = TodoStore::new(&db).unwrap();
        let old = reopened
            .list(1)
            .unwrap()
            .into_iter()
            .find(|t| t.text == "手动旧值")
            .unwrap();
        assert_eq!(old.plan_date.as_deref(), Some("03-04"));
    }

    #[test]
    fn record_dispatch_sets_session_and_timestamp() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        let dispatched = store.set_dispatch_session(t.id, "sess-1").unwrap();
        assert_eq!(dispatched.dispatch_session_id, Some("sess-1".to_string()));
        assert!(dispatched.dispatch_at_ms.is_some());
    }

    #[test]
    fn assign_agent_sets_label() {
        use dozer_core::protocol::AgentKind;
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        let a = store.assign_agent(t.id, AgentKind::Claude).unwrap();
        assert_eq!(a.assigned_agent, Some(AgentKind::Claude));
        assert!(store.assign_agent(999, AgentKind::Claude).is_err());
    }

    #[test]
    fn set_dispatch_session_preserves_assigned_agent() {
        use dozer_core::protocol::AgentKind;
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        store.assign_agent(t.id, AgentKind::Claude).unwrap();
        let dispatched = store.set_dispatch_session(t.id, "sess-1").unwrap();
        assert_eq!(
            dispatched.assigned_agent,
            Some(AgentKind::Claude),
            "铸造/复用处理会话不应清掉长期指派——否则轮询扫描和后续\"处理\"按钮都会失效"
        );
        assert_eq!(dispatched.dispatch_session_id, Some("sess-1".to_string()));
    }

    #[test]
    fn dispatchable_pending_and_occupying_sessions_filter() {
        let (_dir, store) = store();
        let a = store.add(1, "派发1", None).unwrap();
        let b = store.add(1, "派发2", None).unwrap();
        let c = store.add(1, "已完成派发", None).unwrap();
        store.set_dispatch_session(a.id, "s1").unwrap();
        store.set_dispatch_session(b.id, "s2").unwrap();
        store.set_dispatch_session(c.id, "s3").unwrap();
        store.toggle(c.id, true, None).unwrap();

        // c 已 done:dispatchable 只该有两张;dispatching 汇总也该含已 done 的 c。
        let dp = store.dispatchable_pending(1, 10).unwrap();
        assert_eq!(dp.len(), 2);
        let occ = store.occupying_sessions(1).unwrap();
        assert_eq!(occ.len(), 3);
    }

    #[test]
    fn list_assigned_incomplete_in_category_filters_correctly() {
        use dozer_core::protocol::AgentKind;
        let (_dir, store) = store();
        let t1 = store.add(1, "已指派未完成", None).unwrap();
        store.assign_agent(t1.id, AgentKind::Claude).unwrap();
        store.set_category(t1.id, Some(10)).unwrap();
        let t2 = store.add(1, "未指派", None).unwrap();
        store.set_category(t2.id, Some(10)).unwrap();
        let t3 = store.add(1, "已指派已完成", None).unwrap();
        store.assign_agent(t3.id, AgentKind::Claude).unwrap();
        store.set_category(t3.id, Some(10)).unwrap();
        store.toggle(t3.id, true, None).unwrap();

        let result = store.list_assigned_incomplete_in_category(10).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, t1.id);
    }

    #[test]
    fn reorder_moves_task_after_target() {
        let (_dir, store) = store();
        let a = store.add(1, "A", None).unwrap();
        let b = store.add(1, "B", None).unwrap();
        let c = store.add(1, "C", None).unwrap();
        // 当前顺序(新加置顶): C, B, A。把 A 挪到 C 之后 → C, A, B。
        let moved = store.reorder(a.id, Some(c.id)).unwrap();
        assert_eq!(moved.id, a.id);
        let listed = store.list(1).unwrap();
        assert_eq!(
            listed.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![c.id, a.id, b.id]
        );
    }

    #[test]
    fn reorder_to_front_with_none() {
        let (_dir, store) = store();
        let a = store.add(1, "A", None).unwrap();
        let b = store.add(1, "B", None).unwrap();
        let moved = store.reorder(a.id, None).unwrap();
        assert_eq!(moved.rank, 0);
        let listed = store.list(1).unwrap();
        assert_eq!(listed[0].id, a.id);
        assert_eq!(listed[1].id, b.id);
    }

    #[test]
    fn reorder_unknown_id_errors() {
        let (_dir, store) = store();
        assert!(store.reorder(999, None).is_err());
    }

    #[test]
    fn tasks_are_isolated_per_project() {
        let (_dir, store) = store();
        store.add(1, "项目1的任务", None).unwrap();
        store.add(2, "项目2的任务", None).unwrap();
        assert_eq!(store.list(1).unwrap().len(), 1);
        assert_eq!(store.list(2).unwrap().len(), 1);
    }

    #[test]
    fn get_returns_task_and_unknown_id_errors() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        let fetched = store.get(t.id).unwrap();
        assert_eq!(fetched.id, t.id);
        assert!(store.get(999).is_err());
    }

    #[test]
    fn set_category_assigns_and_clears() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        assert_eq!(t.category_id, None);

        let categorized = store.set_category(t.id, Some(42)).unwrap();
        assert_eq!(categorized.category_id, Some(42));

        let cleared = store.set_category(t.id, None).unwrap();
        assert_eq!(cleared.category_id, None);
    }

    #[test]
    fn set_category_unknown_id_errors() {
        let (_dir, store) = store();
        assert!(store.set_category(999, Some(1)).is_err());
    }

    #[test]
    fn added_tasks_default_not_paused_and_list_orders_paused_middle() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        assert!(!t.done);
        assert!(!t.paused);

        // 建三条,分别落成 待办 / 搁置 / 已完成,期望三段次序。
        let paused = store.add(1, "搁置任务", None).unwrap();
        let done = store.add(1, "完成后沉底", None).unwrap();
        store.toggle(done.id, true, None).unwrap();
        store
            .set_status(paused.id, TodoStoredStatus::Suspended, None)
            .unwrap();
        store.add(1, "进行中或待办", None).unwrap(); // 新加置顶属活动段

        let listed = store.list(1).unwrap();
        let texts: Vec<&str> = listed.iter().map(|i| i.text.as_str()).collect();
        let a = texts.iter().position(|&x| x == "进行中或待办").unwrap();
        let b = texts.iter().position(|&x| x == "搁置任务").unwrap();
        let c = texts.iter().position(|&x| x == "完成后沉底").unwrap();
        assert!(a < b, "活动待办在搁置前");
        assert!(b < c, "搁置在已完成前");
        assert!(listed.get(b).unwrap().paused);
    }

    #[test]
    fn set_status_maps_three_stored_states() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();

        // → 搁置:置 paused、清派发,未完成
        store.set_dispatch_session(t.id, "sess-1").unwrap();
        let s = store
            .set_status(t.id, TodoStoredStatus::Suspended, None)
            .unwrap();
        assert!(s.paused);
        assert!(!s.done);
        assert_eq!(s.dispatch_session_id, None);

        // → 已完成:完成 + 撤销搁置
        let done = store
            .set_status(t.id, TodoStoredStatus::Done, None)
            .unwrap();
        assert!(done.done);
        assert!(!done.paused);
        assert!(done.completed_at_ms.is_some());

        // → 待办:完成/搁置都撤销、摘派发
        store.set_dispatch_session(t.id, "sess-2").unwrap();
        let todo = store
            .set_status(t.id, TodoStoredStatus::Todo, None)
            .unwrap();
        assert!(!todo.done);
        assert!(!todo.paused);
        assert_eq!(todo.dispatch_session_id, None);
        assert_eq!(todo.completed_at_ms, None);
    }

    #[test]
    fn set_status_unknown_id_errors() {
        let (_dir, store) = store();
        assert!(store.set_status(999, TodoStoredStatus::Done, None).is_err());
    }

    #[test]
    fn toggle_done_clears_paused_and_back_keeps_it_as_last_set() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", None).unwrap();
        store
            .set_status(t.id, TodoStoredStatus::Suspended, None)
            .unwrap();
        let done = store.toggle(t.id, true, None).unwrap();
        assert!(done.done);
        assert!(!done.paused, "已完成时不应残留搁置");
        store.toggle(t.id, false, None).unwrap();
        let listed = store.list(1).unwrap();
        assert!(!listed[0].paused, "取消勾选回到待办(不残留搁置)");
    }

    #[test]
    fn add_records_the_writer_and_both_fields_start_equal() {
        let (_dir, store) = store();
        let todo = store.add(1, "a", Some("claude")).unwrap();
        assert_eq!(todo.created_by.as_deref(), Some("claude"));
        assert_eq!(todo.updated_by.as_deref(), Some("claude"));
    }

    #[test]
    fn agent_created_tasks_start_as_suggestions_but_the_users_do_not() {
        let (_dir, store) = store();
        assert!(store.add(1, "a", Some("claude")).unwrap().paused);
        assert!(store.add(1, "b", Some("external")).unwrap().paused);
        assert!(!store.add(1, "c", Some("user")).unwrap().paused);
        assert!(!store.add(1, "d", None).unwrap().paused);
    }

    #[test]
    fn text_and_state_changes_move_updated_by_only() {
        let (_dir, store) = store();
        let id = store.add(1, "a", Some("user")).unwrap().id;
        let t = store.edit_text(id, "b", Some("claude")).unwrap();
        assert_eq!(
            (t.created_by.as_deref(), t.updated_by.as_deref()),
            (Some("user"), Some("claude"))
        );
        let t = store.toggle(id, true, Some("codex")).unwrap();
        assert_eq!(t.updated_by.as_deref(), Some("codex"));
        let t = store.set_status(id, TodoStoredStatus::Todo, None).unwrap();
        assert_eq!(
            t.updated_by, None,
            "unknown writer must not keep the previous name"
        );
        assert_eq!(t.created_by.as_deref(), Some("user"));
    }

    #[test]
    fn organising_a_task_does_not_move_updated_by() {
        let (_dir, store) = store();
        let id = store.add(1, "a", Some("claude")).unwrap().id;
        store.set_plan_date(id, Some("2026-01-02")).unwrap();
        store
            .assign_agent(id, dozer_core::protocol::AgentKind::Claude)
            .unwrap();
        let t = store.set_category(id, None).unwrap();
        assert_eq!(t.updated_by.as_deref(), Some("claude"));
    }

    #[test]
    fn a_database_from_before_attribution_opens_and_reads_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("old.db");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE todos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id INTEGER NOT NULL,
                    text TEXT NOT NULL,
                    done INTEGER NOT NULL DEFAULT 0,
                    paused INTEGER NOT NULL DEFAULT 0,
                    rank INTEGER NOT NULL,
                    created_ms INTEGER NOT NULL,
                    completed_at_ms INTEGER,
                    plan_date TEXT,
                    dispatch_session_id TEXT,
                    dispatch_at_ms INTEGER,
                    category_id INTEGER,
                    assigned_agent TEXT
                 );
                 INSERT INTO todos (project_id, text, done, rank, created_ms)
                 VALUES (1, '旧任务', 0, 0, 1);",
            )
            .unwrap();
        }
        let store = TodoStore::new(&db).unwrap();
        let listed = store.list(1).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].text, "旧任务");
        assert_eq!(listed[0].created_by, None);
        assert_eq!(listed[0].updated_by, None);
    }

    #[test]
    fn work_state_survives_and_agents_cannot_reopen_done_tasks() {
        let (_dir, store) = store();
        let t = store.add(1, "任务", Some("claude")).unwrap();
        assert!(t.paused, "agent 记的是建议");
        store
            .set_status(t.id, TodoStoredStatus::Todo, Some("user"))
            .unwrap(); // 用户接受后 agent 才能开始做
        let t = store
            .set_status(t.id, TodoStoredStatus::InProgress, Some("claude"))
            .unwrap();
        assert_eq!(t.work_state, Some(TodoWorkState::InProgress));
        assert!(!t.paused && !t.done);
        let t = store
            .set_status(t.id, TodoStoredStatus::Review, Some("claude"))
            .unwrap();
        assert_eq!(t.work_state, Some(TodoWorkState::Review));
        // 重新派发 = 再做一轮。
        let t = store.set_dispatch_session(t.id, "s1").unwrap();
        assert_eq!(t.work_state, None);
        let t = store.toggle(t.id, true, Some("user")).unwrap();
        assert!(
            store
                .set_status(t.id, TodoStoredStatus::Review, Some("claude"))
                .is_err()
        );
        assert!(store.get(t.id).unwrap().done);
        let t = store
            .set_status(t.id, TodoStoredStatus::Review, Some("user"))
            .unwrap();
        assert!(!t.done);
        let t = store
            .set_status(t.id, TodoStoredStatus::Todo, Some("user"))
            .unwrap();
        assert_eq!(t.work_state, None);
    }
}
