# 共享记忆提升为项目规则(二期)Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 人能把确认过的记忆提升为仓库里的项目规则,所有 agent 开工即读;文件被别处改动时看得见、由人决定。

**Architecture:** `docs/dozer-rules.md` 是规则的真相源,每条规则一段带 uuid 的标记小节,Dozer 只增删改自己那段。dozerd 负责全部文件读写(先写文件、再改库);记忆条目记住自己的 uuid 和上次写入的哈希,用来发现漂移。面板用内嵌表单确认,不开浮层。

**Tech Stack:** Rust workspace、rusqlite、sha2、uuid、iced 0.14。

**Spec:** `docs/superpowers/specs/2026-12-22-memory-capture-review-rules-design.md` 第 7 节(另:第 4、5.1、8 节中涉及"项目规则"的部分)。

## Global Constraints

- 规则文件固定为项目根下 `docs/dozer-rules.md`;项目根取 daemon 登记的项目目录。
- Dozer 从不整份重写规则文件或 `CLAUDE.md`/`AGENTS.md`,只动自己标记之间的内容;标记不成对或 uuid 重复时拒绝一切写入。
- 三个目标文件规范化后必须仍在项目根内,否则拒绝(仓库可能带着指向外部的符号链接)。原子写,跟随根内的符号链接,保留权限。
- 规则正文非空、≤ 8 KiB,标题单行 ≤ 256 字符,二者都不得含 `<!-- dozer:`;读取文件上限 256 KiB。
- 提升、降级、处理漂移只有 GUI 能做;MCP 不新增工具。不自动 `git commit`。
- 协议只追加;`PROTOCOL_VERSION` 保持 2;新回复字段 `#[serde(default)]`。
- 任何改动都要核对人看到的版本(`expected_ms`,文件侧 `seen_hash`),对不上就不改。
- 不记正文到日志;瞬时消息走 `outbox`;文案同时写 `en.json`、`zh-CN.json`。
- 在独立 worktree 分支开发;删掉 worktree 后清面板库的构建缓存。

## Review Focus

1. `docs/dozer-rules.md` 或 `CLAUDE.md` 是指向项目外的符号链接:拒绝,外部文件一字不动(Task 2)。
2. 同事经 git 带来、本机库里没有的规则:提升和降级别的规则后逐字保留,面板只读显示(Task 2、4)。
3. 切到旧分支、文件里没有某条规则:条目标"文件中缺失",不自动降级、不自动重写(Task 3)。
4. 人看着旧内容点确认,期间文件或条目变了:拒绝并提示重新加载(Task 3)。
5. 文件是 CRLF 或末尾没有换行:其他内容的字节不变(Task 2)。

---

### Task 1: 规则链接与类型

**Files:**
- Modify: `crates/dozer-model/src/project.rs`
- Modify: `crates/dozer-store-project/src/memory.rs`(含测试)

**Interfaces — Produces:**

```rust
// dozer-model
pub enum RuleDrift { None, Edited, Missing }           // snake_case
pub enum RuleResolution { UseFile, UseEntry, Demote }  // snake_case
pub struct ProjectRule { pub uuid: String, pub memory_id: Option<i64>, pub title: String,
    pub file_body: Option<String>, pub file_hash: Option<String>, pub drift: RuleDrift }
pub struct RuleFileChange { pub path: String, pub create: bool, pub text: String }
// dozer-store-project
pub struct RuleLink { pub uuid: String, pub hash: String }
impl MemoryStore {
    pub fn rule_link(&self, project_id: i64, id: i64) -> Result<Option<RuleLink>>;
    pub fn rule_links(&self, project_id: i64) -> Result<Vec<(i64, RuleLink)>>;
    /// 状态置 Rule,正文改为 title/body,记链接与历史。条目有待审修订或版本不符时拒绝。
    pub fn set_rule(&self, project_id: i64, id: i64, expected_ms: u64, title: &str, body: &str, link: &RuleLink) -> Result<MemoryDetail>;
    /// Rule -> Confirmed,清链接。
    pub fn clear_rule(&self, project_id: i64, id: i64, expected_ms: u64) -> Result<MemoryDetail>;
}
```

- 新列 `rule_uuid`、`rule_hash`,沿用现有的幂等加列迁移。
- `review` 把条目移出 `Rule`(驳回、过时)时清链接;`delete` 照旧。
- 标题撞到别的条目时 `set_rule` 报错,不覆盖。

- [ ] **Step 1: 写失败测试**

```rust
#[test] fn set_rule_from_confirmed_and_pending_links_and_marks_rule()
#[test] fn set_rule_refuses_stale_version_pending_revision_and_title_collision() // 三种情况库内逐字段不变
#[test] fn clear_rule_returns_to_confirmed_without_link()
#[test] fn reject_and_obsolete_drop_the_link()
#[test] fn adding_rule_columns_keeps_existing_rows()
```

- [ ] **Step 2:** `cargo test -p dozer-store-project` → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** `cargo test -p dozer-store-project -p dozer-model` → PASS。
- [ ] **Step 5:** 提交 `feat(memory): link memory entries to project rules`。

### Task 2: 规则文件读写

**Files:**
- Create: `crates/dozer-core/src/managed_block.rs`(从 `dozer-mcp/src/rules.rs` 搬出纯字符串函数,行为不变)
- Create: `crates/dozerd/src/project_rules.rs`
- Modify: `crates/dozer-mcp/src/rules.rs`、两处 `lib.rs`

**Interfaces — Produces:**

```rust
// dozer-core::managed_block
pub fn upsert(text: &str, begin: &str, end: &str, inner: &str) -> Result<String, String>;
pub fn remove(text: &str, begin: &str, end: &str) -> Result<String, String>;
// dozerd::project_rules
pub const RULES_PATH: &str = "docs/dozer-rules.md";
pub struct Section { pub uuid: String, pub title: String, pub body: String, pub hash: String }
pub fn parse(text: &str) -> Result<Vec<Section>, String>;      // 不成对、重复 uuid = Err
pub fn render_section(uuid: &str, title: &str, body: &str) -> String;
pub fn read_sections(root: &Path) -> Result<Vec<Section>, String>;   // 文件不存在 = 空
pub fn plan_upsert(root: &Path, uuid: &str, title: &str, body: &str) -> Result<Vec<RuleFileChange>, String>; // 只算不写
pub fn plan_remove(root: &Path, uuid: &str) -> Result<Vec<RuleFileChange>, String>;
pub fn commit(root: &Path, changes: &[RuleFileChange]) -> Result<(), String>;
```

小节格式(固定文案):

```
<!-- dozer:rule:{uuid}:begin -->
## {title}

{body}
<!-- dozer:rule:{uuid}:end -->
```

- 新建规则文件时首行 `# 项目规则`;新小节追加在末尾,与前文隔一个空行。`hash` = 标记之间内容的 sha256(换行归一化为 LF 后计算)。
- `plan_upsert` 同时给出引用改动(受管块标记 `<!-- dozer:rules:begin -->` / `:end`):
  - `CLAUDE.md`:`@docs/dozer-rules.md`
  - `AGENTS.md`(没有则创建):``开工前必须阅读 `docs/dozer-rules.md`(本项目的规则,由 Dozer 维护)。``
  - 两者指向同一文件时只写一个块,含两行。
  - 已经一致的文件不列入改动。
- `plan_remove` 只删小节;引用和空文件保留。
- `commit` 写前重读:任一文件已不是算计划时的内容就整体放弃;全部目标路径校验通过后才开始写。
- `dozer-mcp/src/rules.rs` 的现有测试原样通过,证明搬移没改行为。

- [ ] **Step 1: 写失败测试**

```rust
#[test] fn upsert_creates_file_and_both_references_and_is_idempotent()
#[test] fn other_sections_and_user_text_survive_byte_for_byte()   // 含一段外来 uuid、CRLF、无尾换行
#[test] fn unpaired_or_duplicate_markers_refuse_every_write()
#[test] fn symlink_leaving_the_project_is_refused_and_target_untouched()  // 三个文件各一次
#[test] fn claude_and_agents_as_one_file_get_one_block()
#[test] fn commit_aborts_when_a_file_changed_since_planning()
#[test] fn oversize_file_is_refused()
```

- [ ] **Step 2:** `cargo test -p dozerd project_rules` → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** `cargo test -p dozerd -p dozer-mcp -p dozer-core` → PASS。
- [ ] **Step 5:** 提交 `feat(dozerd): maintain the project rules file`。

### Task 3: daemon 编排、协议、服务与简报

**Files:**
- Modify: `crates/dozer-core/src/protocol.rs`、`crates/dozerd/src/{project_rules.rs,server_handlers.rs,briefing.rs}`
- Modify: `crates/dozer-client/src/{lib.rs,services.rs}`、`crates/dozer-services/src/lib.rs`

**Interfaces — Consumes:** Task 1、Task 2 的全部。
**Produces:**

```rust
Request::ListProjectRules { project_id }                                   // -> Reply::ProjectRules { rules: Vec<ProjectRule> }
Request::PreviewRulePromotion { project_id, id, title, body }              // -> Reply::RulePreview { changes: Vec<RuleFileChange> }
Request::PromoteMemory { project_id, id, expected_ms, title, body }        // -> Reply::MemoryDetail
Request::DemoteMemory { project_id, id, expected_ms, seen_hash: Option<String> } // -> Reply::MemoryDetail
Request::ResolveRuleDrift { project_id, id, expected_ms, seen_hash: Option<String>, choice: RuleResolution } // -> Reply::MemoryDetail
// MemoryService: supports_rules()(默认 false,Client true)及五个同名方法,默认返回 Rejected
```

行为:

- 所有规则操作经一把进程内锁串行;顺序:核对版本与哈希 → `commit` 文件 → 改库。库失败时文件已改,下次列表会显示漂移。
- `list`:文件里每个小节一条(本机无对应条目则 `memory_id = None`);有链接但文件里没有的条目给 `Missing`;哈希不符给 `Edited`。
- 降级:文件小节哈希必须等于 `seen_hash`,删小节后条目回 `Confirmed`。`Missing` 时 `seen_hash = None`,只改库。
- 漂移处理:`UseFile` 用文件的标题正文覆盖条目并更新哈希(缺失时不可用);`UseEntry` 用条目内容写回小节;`Demote` 同降级(`Edited` 时删掉的是人看过的那版)。
- 现有请求遇到 `Rule` 条目时必须同步文件:人的 `WriteMemory`、`AcceptRevision` 写回小节;`Reject`、`MarkObsolete`、`DeleteMemory` 删小节。小节已漂移时这些请求报错,要求先处理漂移。agent 与同步写入仍只产生修订,不碰文件。
- 简报索引排除 `Rule` 条目(规则文件已被引用读入)。

- [ ] **Step 1: 写失败测试**(临时项目目录 + 测试 daemon)

```rust
#[test] fn promote_writes_files_then_marks_rule()
#[test] fn promote_refuses_stale_version_without_touching_files()
#[test] fn hand_edit_shows_edited_and_blocks_edit_accept_reject_delete()
#[test] fn missing_section_is_reported_and_nothing_is_changed_automatically()
#[test] fn resolve_refuses_a_seen_hash_that_no_longer_matches()
#[test] fn foreign_rules_are_listed_without_memory_id()
#[test] fn accept_revision_and_delete_on_a_rule_update_the_file()
#[test] fn agent_write_on_a_rule_leaves_the_file_alone()
#[test] fn briefing_index_omits_rules()
```

- [ ] **Step 2:** `cargo test -p dozerd` → FAIL。
- [ ] **Step 3:** 实现;新请求加进 `server_handlers.rs` 的分发清单;经 `&dyn MemoryService` 测一次 `Client` 的覆盖实现。
- [ ] **Step 4:** `cargo test -p dozerd -p dozer-client -p dozer-services -p dozer-core` → PASS。
- [ ] **Step 5:** 提交 `feat(memory): promote, demote and reconcile project rules`。

### Task 4: 面板

**Files:**
- Modify: `crates/dozer-panel-project/src/{state.rs,update.rs,view.rs,fakes.rs,tests.rs}`、`locales/{en,zh-CN}.json`

**Interfaces — Consumes:** Task 3 的服务方法与 `ProjectRule`、`RuleFileChange`、`RuleDrift`。

- 页签加"规则",内容来自 `list_project_rules`;漂移条目带标记和计数;`memory_id = None` 的只读显示"来自仓库"。`supports_rules()` 为 false 时页签和按钮都不出现。
- "提升为规则"出现在 `Confirmed` 和无修订的 `Pending` 详情上。点击后详情内嵌表单(不开浮层):标题、正文可改;列出将改动的文件与写入内容;固定提示"此内容会进入 git,所有 agent 开工即读;不要写密码或密钥,只写从哪里取";确认 / 取消。预览随输入失效,确认前重新取一次。
- `Rule` 详情:降级按钮;漂移时上下并排"条目版本 / 文件版本",按钮"采用文件版本""用条目覆盖""降级"。
- `expected_ms`、`seen_hash` 一律取屏幕上显示的那份;失败时重新加载并经 `outbox` 提示,表单草稿保留。

- [ ] **Step 1: 写失败测试**(`FakeMemory` 记录调用)

```rust
#[test] fn promote_sends_the_shown_version_and_edited_text()
#[test] fn promote_is_not_offered_with_a_pending_revision_or_without_support()
#[test] fn failed_promotion_keeps_the_draft()
#[test] fn drift_choice_sends_the_shown_hash()
#[test] fn stale_rule_replies_after_project_switch_are_ignored()
```

- [ ] **Step 2:** `cargo test -p dozer-panel-project` → FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** `cargo test -p dozer-panel-project -p dozer-app` → PASS。
- [ ] **Step 5:** 提交 `feat(panel): promote memories to project rules`。

### Task 5: 验证与验收

- [ ] **Step 1:** `cargo test --workspace --no-fail-fast && cargo clippy --all-targets && cargo fmt --check && scripts/check-log-scope.sh`;`cargo test -p dozer-app --features cef-browser`。已知基线失败 `group_chat_serve_matches_the_golden` 单独记录。
- [ ] **Step 2:** 写 `docs/superpowers/specs/2026-12-22-memory-project-rules-acceptance.md`,真实环境项目标"待验收":提升两条、手改文件别处、降级一条后其余逐字不变;手改某小节后面板显示漂移且三个按钮正确;新开 Claude、CodeBuddy、Codex 会话能复述规则;`git diff` 只含预期改动。
- [ ] **Step 3:** 把本计划新增的行为决定写回设计文档第 7 节(待确认且无修订的条目可直接提升;降级最后一条后引用保留;规则条目不进记忆索引),提交。
