# 打开中的文件被改动后弹窗询问重新打开 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Files 面板里打开着的文件在磁盘上被改动后，该页签处于激活状态时弹窗询问是否重新打开最新版本，取代现在的静默重载。

**Architecture:** `dozer-panel-preview` 的文件监听入口对 Files 面板只给页签打“待更新”标记（不重载）；`dozer-app` 每帧从“可见的激活页签是否待更新”推导出确认框，复用现有的 `ConfirmOverlay` 独立原生窗口。确认后走与今天自动重载相同的重读路径。

**Tech Stack:** Rust，iced 0.14，`dozer-panel-preview`、`dozer-app`。

**Spec:** 无单独 spec；需求见 Todo #487，下面的 Global Constraints 即全部裁决。

## Global Constraints

- 只改 Files 面板（`ViewerPanel::Files`）。Project 面板预览保持现在的自动重载。
- 任何来源的磁盘改动都触发（agent、外部编辑器、git 切分支），不区分是谁改的：监听事件里没有这个信息。
- 有未保存修改的页签不弹这个框，沿用现有冲突条（保留我的修改 / 重载磁盘）。
- 文件改动时页签正在眼前：立即弹窗。
- 点“暂不”（或 Esc）：页签保持旧内容；只要一直停在这个页签上就不再弹（包括 agent 又改了几次），离开再激活时再问。
- 以下情况保持现在的自动行为，不弹窗：打开时为空的文件被写入内容（`reroute_filled_files`）、窗口化大文件（旧索引必须立刻失效，内容从磁盘分段读，留不住旧版）、agent 定位/跳转到行之前的重读（`navigation_needs_reload`，不重读行号会错位）。
- 文件被删除：沿用现有 `preview.file_removed_notice`，不弹窗。
- 弹窗用独立原生窗口（`platform/confirm_overlay.rs`），不加 iced 内浮层；不抢占任何已打开的浮层。
- 文案走 i18n（`crates/dozer-app/locales/host/{en,zh-CN}.json`），过 `scripts/check-i18n.sh`。

## Review Focus

- agent 连续多次写同一文件：同一时刻只有一个框，“暂不”后停在原页签不再反复弹（Task 3 测试）。
- 弹窗开着时用户开始改动不了正文，但页面里在途的 `DocumentChanged` 把页签变脏：标记必须清掉，转冲突条，不能被“重新打开”丢掉修改（Task 2 测试）。
- 用户自己 ⌘S 保存后监听回报：不得弹窗，JSON Tree 页签也一样（Task 1 测试）。
- 搜索框、任务详情等浮层开着时 agent 改了文件：不能把用户的浮层关掉（Task 3 测试）。
- 弹窗之前 webview 因资源淘汰已重建、读到了新内容：标记应清掉，不再询问（Task 1 测试）。

## 现状（执行者先读）

- `PreviewPane::reload_webviews_for`（`crates/dozer-panel-preview/src/pane.rs`）是监听入口：渲染类页签 `bump_reload`，干净的 CodeMirror 页签 `request_reload_if_stale`，脏的 CodeMirror 页签 `mark_disk_conflict`，窗口化与 PlantUML 各有分支。
- JSON Tree / JSON Text / 表格 Grid 页签不在任何分支里（`hosts_webview()` 对它们为 false），今天外部改动后不刷新；脏的 JSON 页签也不进冲突态。本计划一并覆盖。
- 调用点：`crates/dozer-app/src/app/update.rs` 里两处 `ws.preview.reload_webviews_for(&paths, &locale)`。

---

### Task 1: 页签的“待更新”标记

**Files:**
- Modify: `crates/dozer-panel-preview/src/state.rs`（`PreviewTab` 加字段与方法）
- Modify: `crates/dozer-panel-preview/src/pane.rs`（建页签、`bump_reload`、`reload_webviews_for`）
- Modify: `crates/dozer-panel-preview/src/host_update.rs`（保存成功、`Ready` / `DocumentLoaded`）
- Test: `crates/dozer-panel-preview/src/pane.rs` 的测试模块

**Interfaces:**
- Produces:
  - `PreviewTab.seen_mtime: Option<SystemTime>`（页面内容对应的磁盘时间，任何后端都有）
  - `PreviewTab.pending_update: Option<SystemTime>`（磁盘上的新版本）
  - `PreviewTab::content_mtime(&self) -> Option<SystemTime>`：`doc_mtime.or(seen_mtime)`
  - `pub enum ExternalChange { Reload, Prompt }`
  - `PreviewPane::apply_external_changes(&mut self, changed: &[PathBuf], mode: ExternalChange, locale: &str)`；`reload_webviews_for(changed, locale)` 保留为 `apply_external_changes(changed, ExternalChange::Reload, locale)`

- [ ] **Step 1: 写失败测试**

每个测试用临时文件，改写后用 `File::set_modified` 把 mtime 设到一个确定不同的值，避免秒级精度导致的假通过。

```rust
// prompt_mode_marks_clean_tabs_without_reloading
// .rs / .png / .json 各开一个页签,改写后 apply_external_changes(.., Prompt, "en")
assert!(tab.pending_update.is_some());          // 三个页签都是
assert_eq!(tab.reload_nonce, 0);
assert!(pane.take_pending_editor_commands().is_empty());

// prompt_mode_ignores_events_matching_content_mtime
// 文件没再变(自己保存后的回报:seen_mtime == 磁盘时间)
assert_eq!(tab.pending_update, None);

// prompt_mode_routes_dirty_tabs_to_conflict   (.rs 与 .json 各一)
assert!(tab.conflict.is_some());
assert_eq!(tab.pending_update, None);

// bump_reload_clears_pending_update_and_rebases
assert_eq!(tab.pending_update, None);
assert_eq!(tab.seen_mtime, disk_mtime(&path));
```

- [ ] **Step 2: 确认失败**

Run: `cargo test -p dozer-panel-preview prompt_mode`
Expected: 编译失败（`apply_external_changes` 未定义）

- [ ] **Step 3: 实现**

- `seen_mtime`：开文件页签、壳页签物化、`bump_reload`、保存成功时取 `disk_mtime`。
- `bump_reload`、页面重新装入（`Ready` / `DocumentLoaded` 无错误）时清 `pending_update` 并刷新 `seen_mtime`。
- `Prompt` 模式：命中且干净、非窗口化、非空文件改道的页签，`content_mtime() != disk_mtime` 时只设 `pending_update`；PlantUML 的根文件或 include 命中也只设标记。
- 脏页签（任何后端）走现有的冲突分支；窗口化页签两种模式行为相同。

- [ ] **Step 4: 确认通过**

Run: `cargo test -p dozer-panel-preview`
Expected: 全部 PASS（含现有 `external_change_reloads_clean_and_flags_dirty_codemirror_tab`）

- [ ] **Step 5: 提交** `feat(preview): mark open tabs as updated on disk (todo #487)`

---

### Task 2: 接受与“暂不”

**Files:**
- Modify: `crates/dozer-panel-preview/src/pane.rs`
- Modify: `crates/dozer-panel-preview/src/update.rs`（新消息）
- Modify: `crates/dozer-panel-preview/src/message.rs`（`Message` 枚举）
- Test: `crates/dozer-panel-preview/src/update_tests.rs`

**Interfaces:**
- Consumes: Task 1 的字段
- Produces:
  - `Message::ReloadUpdated(usize /* tab_id */)`
  - `PreviewPane::active_pending_update(&self) -> Option<(usize, String /* 文件名 */)>`：激活页签有 `pending_update` 且不脏时返回

“暂不”不进面板状态（什么时候再问取决于页签是否可见，归 app 管，见 Task 3）。

- [ ] **Step 1: 写失败测试**

```rust
// reload_updated_reloads_each_backend
// CodeMirror: 命令队列出现 (id, EditorCommand::ReloadDocument),reload_nonce 不变
// .png / .json: reload_nonce 加 1
// .csv(Grid): 另外产生重新加载数据的 Effect(同 load_preview_tab)
// 三者之后 pending_update == None

// reload_updated_is_ignored_for_dirty_tab
// 先置 pending_update 再置 dirty
assert_eq!(st.pane.active_pending_update(), None);
// 发 ReloadUpdated(id) 后 reload_nonce 不变、dirty 仍为 true、conflict.is_some()
```

- [ ] **Step 2: 确认失败** — Run: `cargo test -p dozer-panel-preview reload_updated`，Expected: 编译失败

- [ ] **Step 3: 实现**

`ReloadUpdated`：脏则 `mark_disk_conflict`；CodeMirror 走 `request_reload_if_stale`（就地替换，不闪白）；其余走 `bump_reload`，表格另经 `load_preview_tab` 重读数据；PlantUML 复用现有待重载队列。

- [ ] **Step 4: 确认通过** — Run: `cargo test -p dozer-panel-preview`，Expected: PASS

- [ ] **Step 5: 提交** `feat(preview): reload a tab that changed on disk on request (todo #487)`

---

### Task 3: 弹窗

**Files:**
- Create: `crates/dozer-app/src/app/update/file_updated.rs`（推导与“暂不”状态）
- Modify: `crates/dozer-app/src/app/update.rs`（两处监听调用、`mod` 声明）
- Modify: `crates/dozer-app/src/app/message.rs`、`app/app.rs`（消息与 `App` 字段）
- Modify: `crates/dozer-app/src/platform/confirm_overlay.rs`（`ConfirmTrigger::FileUpdated`）
- Modify: `crates/dozer-app/src/platform/window_events.rs`（`sync_confirm_overlay`）
- Modify: `crates/dozer-app/locales/host/en.json`、`zh-CN.json`
- Test: `file_updated.rs` 内的测试模块

**Interfaces:**
- Consumes: `active_pending_update`、`Message::ReloadUpdated`、`ExternalChange::Prompt`
- Produces:
  - `pub(crate) struct UpdatedTab { project: i64, tab: usize }`（`Copy + Eq`）
  - `fn prompt_for(visible: Option<UpdatedTab>, dismissed: &mut Option<UpdatedTab>) -> Option<UpdatedTab>`：`visible` 与 `dismissed` 相同返回 `None`；不同则清掉 `dismissed` 并返回 `visible`
  - `fn may_open(other_overlay_open: bool, already_open: bool) -> bool`
  - `Message::DismissFileUpdated(UpdatedTab)`
  - `App::file_updated_confirm(&mut self) -> Option<(ConfirmTrigger, ConfirmDialog<Message>)>`

`visible` 的口径：当前页不是首页，Files 面板按 `panel_visible_on_sides` 可见，且其激活页签 `active_pending_update()` 有值。页签本身（不是“是否待更新”）决定 `dismissed` 是否过期：停在同一页签上，标记时间变了也不重弹。因此清 `dismissed` 的比较对象是“可见的激活页签”，实现时先取页签身份，再判断是否待更新。

- [ ] **Step 1: 写失败测试**

```rust
// prompt_shows_once_until_tab_is_left
let mut dismissed = Some(a);
assert_eq!(prompt_for(Some(a), &mut dismissed), None);
assert_eq!(prompt_for(Some(b), &mut dismissed), Some(b));
assert_eq!(prompt_for(Some(a), &mut dismissed), Some(a));   // 离开过,再问

// leaving_the_panel_forgets_dismissal
let mut dismissed = Some(a);
assert_eq!(prompt_for(None, &mut dismissed), None);
assert_eq!(dismissed, None);

// never_takes_over_another_overlay
assert!(!may_open(true, false));
assert!(may_open(false, false));
assert!(may_open(true, true));     // 自己已开着,保持
```

- [ ] **Step 2: 确认失败** — Run: `cargo test -p dozer-app file_updated`，Expected: 编译失败

- [ ] **Step 3: 实现**

- 两处 `ws.preview.reload_webviews_for` 改为 `ws.preview.apply_external_changes(&paths, ExternalChange::Prompt, &locale)`；`project_preview` 不动。
- `sync_confirm_overlay`：未保存确认框与 `desired_confirm` 都为 `None` 时才考虑本框；用 `may_open` 判断，不满足时不打开（也不调 `close_other_overlays`），下一帧再试。`other_overlay_open` 包含 `confirm_overlay` 自身，判断时用 `already_open` 区分；审批框开着也算其它浮层。
- `confirm_msg` = `ReloadUpdated`，`cancel_msg` = `DismissFileUpdated`，`close_msg: None`，`confirm_color: colors.gold`。
- 文案键：

| 键 | en | zh-CN |
|---|---|---|
| `file_updated.title` | File changed on disk | 文件已更新 |
| `file_updated.detail` | "{file}" was modified. Reopen the latest version? | 「{file}」已被修改，要重新打开最新版本吗？ |
| `file_updated.reload` | Reopen | 重新打开 |
| `file_updated.later` | Not now | 暂不 |

- [ ] **Step 4: 确认通过**

Run: `cargo test -p dozer-app file_updated && cargo test -p dozer-app --features cef-browser && cargo clippy --all-targets && cargo fmt --check && scripts/check-i18n.sh && scripts/check-log-scope.sh`
Expected: 全部通过

- [ ] **Step 5: 提交** `feat(app): ask before reopening a file that changed on disk (todo #487)`

---

## 人工验收

Run: `cargo run -p dozer-app --bin dozer --features cef-browser`

1. Files 里开一个 `.rs`，让 agent 改它：立即弹框；“重新打开”后内容更新、不闪白。
2. 停在另一个页签时改文件，再切回来：弹框。
3. 点“暂不”，agent 再改一次：不弹；切走再切回：弹。
4. `.md` 渲染视图、图片、`.json` 树、`.csv` 表格各做一次第 1 步。
5. 页签有未保存修改时改文件：只出现冲突条，无弹框。
6. 自己 ⌘S 保存：无弹框。
7. 搜索框开着时改文件：搜索框不被关掉，关掉后才弹框。
8. 终端里打字时弹框出现：确认回车不会触发“重新打开”，关框后焦点回到终端。
