# 预览重读磁盘与防覆盖 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 文件被 agent 或外部改动后,代码预览显示新内容;并且任何情况下 ⌘S 都不会用旧内容盖掉磁盘上的新改动。

**Architecture:** 页面端补上 `reload_document`(现在解码时被丢弃),重读时保住视图位置、有未保存改动就拒绝。Rust 端记录"页面里这份正文对应的磁盘时间",用它统一决定要不要重读、导航要不要等、保存放不放行。

**Tech Stack:** TypeScript(CodeMirror 6,`node --test`,esbuild)、Rust(`dozer-panel-preview`)。

**Spec:** 无独立规格。行为依据:`CLAUDE.md`"T10 磁盘冲突"与 `crates/dozer-panel-preview/src/webview_protocol.rs` 里 `ReloadDocument` 的文档注释;缺陷记录见 `docs/superpowers/plans/2026-12-12-panel-capability-mcp-p3-capability-bus.md` 末尾。

**分支要求:** 分支 `fix/preview-reload-document`,开工前 `git rebase main`;完成后审阅再合并,不直接提交到 `main`。与 P6 改的文件不重叠,但两者共用一个工作区时不要同时开发。

## 现状(2026-12-13 核实)

- `web/editor/src/protocol.ts` 的 `decodeCommand` 没有 `reload_document` 分支,所以页面从不重读;`main.ts` 里处理它的代码是死代码。只影响 `uses_codemirror()` 的标签(Code 后端)。
- Rust 端在下发重读时已经清掉了该标签的选区与 revision,当作重读过了。
- `PreviewTab::save_gate` 只在用户点过"保留我的修改"后才比对磁盘时间。**所以今天:外部改了文件 → 预览仍是旧的 → 在旧内容上改一笔按 ⌘S → 外部改动被静默覆盖。**
- `web/editor/build.mjs` 的产物目录是 `crates/dozer-app/assets/editor`(资源搬进 `dozer-panel-preview` 前的旧路径,现已不存在)。照现状构建,应用仍用旧包。

## Global Constraints

- 编辑器协议只追加:新增事件 `reload_refused`,不改现有命令与事件的形状,不 bump `PROTOCOL_VERSION`。
- 页面有未保存改动时**绝不**用磁盘内容替换正文。
- 前端源码改动后必须 `npm run build`,产物(`crates/dozer-panel-preview/assets/editor/`)与源码同一个提交。
- 窗口化(大文件)与 diff 视图的现有重读方式不动。
- 页面文案走 `t()`;Rust 端面向用户的文案走 `dozer_preview_core::i18n`。
- `dozer-panel-preview` 不得依赖 `dozer-core`;不使用 `git stash`;提交前看 staged 全貌。
- 门禁:`scripts/check-i18n.sh`、`scripts/check-log-scope.sh`、`scripts/check-host-deps.sh`、`python3 scripts/audit/check_panel_boundary.py`。

## Review Focus

按"最可能咬到真实用户"排序:

1. **⌘S 之后不重读、撤销历史还在。** 保存会触发文件监听;重读补上后,每次保存都清掉撤销历史就是新回归(Task 2、4)。
2. **页面里有未保存改动时,外部改动不覆盖它**,进入冲突态让用户选(Task 2、4)。
3. **外部改动后、重读前按 ⌘S:进冲突态,不落盘**(Task 3)。
4. **重读时文件已删除或读不了:旧内容保留、有提示,之后的导航不被永久扣住**(Task 4)。
5. **重读后停在原来的位置**,不跳回第一行;新文件更短时不报错(Task 2)。

## File Structure

- 改 `crates/dozer-app/web/editor/{build.mjs,src/protocol.ts,src/protocol.test.ts,src/main.ts}`;新 `src/reload.ts`、`src/reload.test.ts`
- 改 `crates/dozer-panel-preview/src/{state.rs,pane.rs,host_update.rs,webview_protocol.rs,update_tests.rs}`
- 重建 `crates/dozer-panel-preview/assets/editor/*`

---

### Task 1: 让构建脚本指回现在的资源目录

**Files:** Modify `crates/dozer-app/web/editor/build.mjs`

- [ ] **Step 1:** `outdir` 改为 `crates/dozer-panel-preview/assets/editor`(相对脚本是 `../../../dozer-panel-preview/assets/editor`)。字体源仍在 `crates/dozer-app/assets/fonts`,不动。
- [ ] **Step 2: 用未改动的源码构建,核对产物:** `cd crates/dozer-app/web/editor && npm ci && npm run build && git status --short ../../../`。期望:只有 `build.mjs` 有改动。**如果提交在库里的包与源码构建结果不一致,停下来,把差异写进"执行结果"并问用户**——那说明库里的包另有来历。
- [ ] **Step 3: 确认没有生成旧目录:** `test ! -e crates/dozer-app/assets/editor`。
- [ ] **Step 4: 提交:** `build(editor): write the bundle where the preview library serves it from`

---

### Task 2: 页面端重读

**Files:** `src/reload.ts`、`src/reload.test.ts`(新),`src/protocol.ts`、`src/protocol.test.ts`、`src/main.ts`,重建产物

**Interfaces:**
- Produces:

```ts
// reload.ts
export function reloadDecision(s: { dirty: boolean; current: string; next: string }): 'refuse' | 'unchanged' | 'replace';
// protocol.ts 的 EditorEvent 追加
| { kind: 'reload_refused'; revision: number }
```

- `main.ts` 的 `reload_document` 行为:窗口化不处理(现状);`refuse` → `post reload_refused`,正文不动;`unchanged` → 不重建状态,直接回 `document_loaded`;`replace` → 记下视图状态(光标、选区、首行、折叠),替换正文,用既有的 `restoreViewState` 还原,回 `document_loaded`。`fetch` 是异步的,**拿到内容后要再判一次 `dirty`**。读取失败时正文不动,回带 `error` 的 `document_loaded`(现状)。

- [ ] **Step 1: 写失败的测试:**

```ts
test('reload_document decodes', () => {
  assert.deepEqual(decodeCommand({ kind: 'reload_document' }), { kind: 'reload_document' });
});
test('a dirty buffer refuses the reload even when the text differs', () => {
  assert.equal(reloadDecision({ dirty: true, current: 'a', next: 'b' }), 'refuse');
});
test('identical text keeps the editor state', () => {
  assert.equal(reloadDecision({ dirty: false, current: 'a', next: 'a' }), 'unchanged');
});
test('a clean buffer takes the new text', () => {
  assert.equal(reloadDecision({ dirty: false, current: 'a', next: 'b' }), 'replace');
});
```

- [ ] **Step 2: 运行确认失败:** `npm test`
- [ ] **Step 3: 实现。** 比较 `current` 时用与磁盘同样的换行(CodeMirror 把 `\r\n` 归一成 `\n`,对 `next` 做同样归一,否则 CRLF 文件每次都判 `replace`);为此补一个用例 `crlf_text_counts_as_unchanged`。
- [ ] **Step 4: 运行确认通过:** `npm test && npm run typecheck && npm run build`
- [ ] **Step 5: 提交(源码与产物一起):** `fix(editor): reload the document from disk, keeping the view and any unsaved edits`

---

### Task 3: 保存闸门比对"页面里这份正文"的磁盘时间

**Files:** `state.rs`、`pane.rs`、`host_update.rs`、`update_tests.rs`

**Interfaces:**
- Produces: `PreviewTab.doc_mtime: Option<SystemTime>` —— 页面当前正文对应的磁盘时间。
  - 页面发 `Ready` 时记下(编辑器 host、非窗口化;页面是先发 `Ready` 再取文件,所以之后的改动一定能看出来)。
  - 保存写盘成功(`save_finished`,**回执过期也要记**,磁盘上是我们自己写的)时更新。
  - 页面销毁(`forget_editor_hosts`、`suspend_tab`、nonce 重载、`discard_conflict_and_reload`)时清空。
- `save_gate`:`conflict_baseline` 为 `None` 且 `doc_mtime` 与当前磁盘时间不同 → 置 `conflict`,返回 `SaveGate::Conflict`。用户"保留我的修改"后仍以 `conflict_baseline` 为准(现状)。

- [ ] **Step 1: 写失败的测试:**
  - `saving_over_a_file_changed_since_it_was_loaded_is_a_conflict`:`Ready` → 改盘上文件(并用 `filetime` 或重写直到 mtime 变化)→ `SaveRequested` 不产出 `Effect::SaveFile`,标签进冲突态。
  - `our_own_save_does_not_count_as_an_external_change`:保存 → `SaveFinished` → 再保存仍产出 `SaveFile`。
  - `keeping_my_changes_still_allows_the_save`。
  - `a_destroyed_page_forgets_its_mtime`。
- [ ] **Step 2: 运行确认失败:** `cargo test -p dozer-panel-preview`
- [ ] **Step 3: 实现。**
- [ ] **Step 4: 运行确认通过:** `cargo test -p dozer-panel-preview`
- [ ] **Step 5: 提交:** `fix(preview): do not save over changes made since the page loaded the file`

---

### Task 4: 只在过期时重读,导航等重读完成

**Files:** `state.rs`、`pane.rs`、`host_update.rs`、`webview_protocol.rs`、`update_tests.rs`

**Interfaces:**
- Consumes: Task 3 的 `doc_mtime`;Task 2 的 `reload_refused`。
- Produces:
  - `PreviewTab.reload_pending: Option<SystemTime>`(已请求、未回应的重读所对应的磁盘时间)。
  - `PreviewPane::request_reload_if_stale(&mut self, tab_id: usize) -> bool`:标签用 CodeMirror 且干净,且当前磁盘时间 ≠ `reload_pending.or(doc_mtime)` 时,清选区与 revision(现 `reload_webviews_for` 干净分支的做法)、置 `reload_pending`、排一条 `ReloadDocument`。**重读的唯一入口。**
  - `reload_webviews_for` 的 CodeMirror 分支改走它;脏标签只在磁盘时间与 `doc_mtime` 不同时进冲突态(自己保存触发的监听不再误报)。
  - `take_host_scripts`:派发导航前对该标签调一次 `request_reload_if_stale`(编辑后的定位可能比文件监听先到);下发 `ReloadDocument` 时置 `editor_doc_ready = false`。
  - `EditorEvent::ReloadRefused { revision: u64 }`:标签置脏、清 `reload_pending`、`editor_doc_ready = true`、进冲突态并给与监听脏分支相同的提示。
  - `DocumentLoaded`:若 `reload_pending` 有值——成功则 `doc_mtime = reload_pending`;失败则 `doc_mtime` 不变、写 `web_error`;两种情况都 `editor_doc_ready = true` 并清 `reload_pending`。首次装入的现有逻辑不变。

- [ ] **Step 1: 写失败的测试**(沿用 `update_tests.rs` 的 `pooled_code_tab` / `dispatched`):
  - `an_unchanged_file_is_not_reloaded`:监听事件到达但磁盘时间没变 → 不排命令、选区保留。
  - `a_changed_file_is_reloaded_once`:两次监听事件只下发一条 `reload_document`。
  - `navigation_waits_for_the_reload`:替换现有的 `navigation_goes_after_other_commands_and_a_reload_does_not_hold_it`——重读下发后 `reveal_position` 扣住,`document_loaded` 后放出。
  - `navigation_to_a_stale_page_reloads_first`:改盘、不发监听事件,直接排 `RevealPosition` → 先出 `reload_document`。
  - `a_failed_reload_keeps_navigation_flowing_and_says_why`:删掉文件 → 回带 `error` 的 `document_loaded` → 导航放出、`web_error` 有值。
  - `a_refused_reload_becomes_a_conflict`。
  - `saving_does_not_raise_a_conflict_when_the_watcher_reports_it`。
- [ ] **Step 2: 运行确认失败:** `cargo test -p dozer-panel-preview`
- [ ] **Step 3: 实现。** 现有 `reload_webviews_for` 测试里 `doc_mtime` 为 `None`,视为过期,应照旧通过。
- [ ] **Step 4: 运行确认通过:** `cargo test -p dozer-panel-preview`、`cargo test -p dozer-app` 与 `--features cef-browser`、两个配置的 clippy、`cargo fmt --check`、全部门禁。
- [ ] **Step 5: 提交:** `fix(preview): reload only stale pages, and hold navigation until the reload is done`

---

### Task 5: 文档与真实验收

**Files:** `docs/releases/unreleased.md`、本计划末尾

- [ ] **Step 1: 发布说明。** 写明修了什么、含那条静默覆盖;给 Digger:重钉后编辑器包随库更新,`EditorEvent` 多一个变体。
- [ ] **Step 2: Digger 只读核对**(不改 `../digger`):对 `EditorEvent` 没有穷尽 `match`,结果记进"执行结果"。
- [ ] **Step 3: 真实验收**(`cargo run -p dozer-app --bin dozer`,手动):
  1. 打开一个代码文件滚到中段,在终端里改它 → 新内容出现,停在原处。
  2. 页面里改几个字不保存,外部再改 → 出现冲突条,改动还在。
  3. ⌘S 后等 3 秒按 ⌘Z → 能撤销。
  4. 让 agent `apply_precise_edit` → 新内容出现,并高亮选中改动处。
  5. 删掉正在看的文件 → 旧内容保留、有提示;再调 `preview_navigate` 仍有响应。
- [ ] **Step 4: 提交:** `docs: record the preview reload fix`

---

## 明确不在本计划里

窗口化大文件与 Markdown / JSON 原文模式的重读方式、JSON 树视图、重读时做内容合并、保留撤销历史跨过一次外部改动。

## 执行结果

(执行时填写)
