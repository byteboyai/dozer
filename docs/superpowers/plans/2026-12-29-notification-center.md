# 底栏通知列表 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 底栏版本号后加消息图标,点开查看本次运行期间发过的全部 Toast 通知。

**Architecture:** 纯逻辑的 `History` 放 `extensions/notifications.rs`,挂 `App.notifications`,由唯一入口 `App::emit_toast` 记录。列表是独立原生子窗口(`platform/notification_overlay.rs`,实现 `OverlayHost`),透明外层点击即关闭。

**Tech Stack:** Rust、iced 0.14、byteui v0.5.9(不改 byteui)。

**Spec:** `docs/superpowers/specs/2026-12-29-notification-center-design.md`

## Global Constraints

- 在独立 worktree、分支 `notification-center` 上做,审阅后再合并;`git add` 只加本任务的文件(工作区有无关的未跟踪文档)。
- 记录只在内存,退出即清;上限 200 条;全局一份,不分项目。
- 不收录 `dozerd` 警示条、审批确认框、面板常驻错误状态、不经 Toast 的事件;Toast 行为不变。
- 界面字体 `Font::default()`,文本 `Shaping::Advanced`;时间用 `dozer_panel_host::local_time::to_local_secs` 换算。
- 每个任务结束跑 `cargo test -p dozer-app`、`cargo clippy -p dozer-app --all-targets`、`cargo fmt`;最后一个任务再带 `--features cef-browser` 跑一遍 test 和 clippy。

## Review Focus

1. 应用开了几天:非当天的消息只显示 `HH:MM` 会误读 → 非当天显示 `MM-DD HH:MM`(Task 2 测试)。
2. 几 KB、不含空格的错误文本 → 在卡片内换行,不撑宽卡片(Task 2 指定换行方式,Task 3 人工验证)。
3. 两个错误交替重复刷屏 → 相邻合并不生效,但总数仍封顶 200(Task 1 测试)。
4. 列表开着时合并到已读的最后一条 → 保持已读,角标不冒出来(Task 1 测试)。
5. 清空后同一条消息再来 → 重新出现且算未读(Task 1 测试)。

---

### Task 1: 记录逻辑与接入

**Files:**
- Create: `crates/dozer-app/src/extensions/notifications.rs`(模块声明放在 `toast` 的声明旁)
- Modify: `crates/dozer-app/src/extensions/toast.rs`(`stable_value` 改 `pub(crate)`;删除只剩本处用的 `toast::update`)
- Modify: `crates/dozer-app/src/app/app.rs`(字段 `pub notifications: notifications::History`,`emit_toast` 记录)
- Modify: `crates/dozer-app/src/app/update.rs`(`Message::Toast` 分支改为调 `emit_toast`,不再自己写日志和入队)

**Interfaces — Produces:**

```rust
pub const MAX_ENTRIES: usize = 200;

pub struct Entry {
    pub id: u64,
    pub at_unix_secs: i64,
    pub level: toast::Level,
    pub source: dozer_core::log::Scope,
    pub text: LocalizedText,   // 原文,不折叠空白
    pub key: Option<String>,
    pub unread: bool,
}

#[derive(Default)]
pub struct History { /* 条目(旧→新)、open、本次打开时原为未读的 id 集合 */ }

impl History {
    pub fn record(&mut self, source: Scope, level: Level, text: &LocalizedText,
                  key: Option<&str>, at_unix_secs: i64);
    pub fn newest_first(&self) -> impl Iterator<Item = &Entry>;
    pub fn unread_count(&self) -> usize;
    pub fn is_open(&self) -> bool;
    pub fn open(&mut self);
    pub fn close(&mut self);
    pub fn clear(&mut self);              // 不改 open
    pub fn shows_dot(&self, id: u64) -> bool;
}
```

合并规则:只与**最近一条**比。有 key 时 key 相同;双方都无 key 时 `source`、`level`、`normalize(stable_value(text))` 相同。合并时更新 `at_unix_secs`、`level`、`text`、`source`,`unread = !open`。空文本判定与 `ToastCenter::push` 一致。

- [ ] **Step 1: 写失败测试**(文件内 `#[cfg(test)]`;`t(s)` = `toast::literal(s)`,`A`/`B` 为两个 `scope!` 声明的面板来源)

| 测试名 | 操作 → 断言 |
|---|---|
| `blank_text_is_not_recorded` | record `"  \n "` → `newest_first().count() == 0` |
| `newest_comes_first_and_counts_unread` | record a、b → 首条文本 b;`unread_count() == 2` |
| `adjacent_repeat_merges_and_updates_time` | A/Error/"x" 于 10、20 → 1 条,时间 20 |
| `same_text_from_another_source_does_not_merge` | A "x"、B "x" → 2 条 |
| `same_key_merges_with_new_text` | key "k":"a" 再 "b" → 1 条,文本 b |
| `non_adjacent_repeat_is_kept` | x、y、x → 3 条 |
| `history_is_capped_and_drops_oldest` | 交替 x、y 共 201 次 → 200 条,最旧一条是第 2 次的 |
| `opening_reads_all_but_keeps_dots` | record 后 `open()` → `unread_count()==0` 且 `shows_dot(id)`;`close()` 后 `shows_dot` 为 false |
| `arrivals_while_open_are_read` | `open()` 后 record → `unread_count()==0`,`shows_dot` 为 false |
| `merge_while_open_stays_read` | record x、`open()`、record x → `unread_count()==0` |
| `cleared_message_comes_back_unread` | record x、`clear()`、record x → 1 条,`unread_count()==1` |

另加接入门禁(源码扫描,同仓库既有做法):

```rust
#[test]
fn every_toast_path_goes_through_emit_toast() {
    let update = include_str!("../app/update.rs");
    assert!(!update.contains("toast::update("));
    assert!(!update.contains("toast::log_toast("));
    let app = include_str!("../app/app.rs");
    assert_eq!(app.matches("self.notifications.record(").count(), 1);
}
```

- [ ] **Step 2: 跑测试确认失败** — `cargo test -p dozer-app notifications`,预期编译失败。
- [ ] **Step 3: 实现** `History` 与三处接入。`emit_toast` 里时间取 `SystemTime::now()` 的 unix 秒。extension outbox 已经过 `flush_outbox → emit_toast`,不用另接。
- [ ] **Step 4: 跑测试确认通过**,并跑 clippy/fmt。
- [ ] **Step 5: 提交** `feat(notifications): keep a session history of toast messages`

---

### Task 2: 底栏图标、消息与列表卡片

**Files:**
- Modify: `crates/dozer-app/src/extensions/notifications.rs`(`Message`、`update`、`popover_card`、时间格式化)
- Modify: `crates/dozer-app/src/extensions/footbar.rs`
- Modify: `crates/dozer-app/src/app/message.rs`、`app/update.rs`、`app/view.rs:116`、`chrome/homespace.rs:113`
- Modify: `crates/dozer-app/locales/host/en.json`、`zh-CN.json`

**Interfaces:**
- Consumes: Task 1 的 `History`。
- Produces:
  - `notifications::Message { Toggle, Close, Clear }`;`notifications::update(&mut History, Message)`;顶层 `crate::app::Message::Notifications(..)`
  - `notifications::popover_card<'a>(history: &'a History, locale: &str, now_unix_secs: i64) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>`
  - `footbar::view(state: &AppState, unread: usize)`;新变体 `footbar::Message::ToggleNotifications`,`App::update` 在 `Message::Footbar` 分支里转成 `Notifications(Toggle)`(`footbar::update` 对它无操作)

文案(key:en / zh-CN):`notifications.title` Notifications / 通知;`notifications.clear` Clear / 清空;`notifications.empty` No notifications / 暂无通知;`notifications.tooltip` Notifications / 通知;`notifications.system` System / 系统。

- [ ] **Step 1: 写失败测试**

```rust
assert_eq!(badge_text(0), None);
assert_eq!(badge_text(7).as_deref(), Some("7"));
assert_eq!(badge_text(100).as_deref(), Some("99+"));
// 参数是已换算成本地时间的秒
assert_eq!(format_stamp(86_400 + 3_660, 86_400 + 7_200), "01:01");
assert_eq!(format_stamp(3_660, 86_400 + 7_200), "01-01 01:01");
// 来源名:面板走 panel.<name>,其它归"系统"
assert_eq!(source_label(FILES_PANEL, "zh-CN"), "文件");   // 以 panel.files 实际译文为准
assert_eq!(source_label(SHELL_MODULE, "zh-CN"), "系统");
```

加一条 `update` 测试:`Toggle` 两次 → `is_open()` 先 true 后 false;`Clear` 后条目为空且仍打开。

- [ ] **Step 2: 跑测试确认失败** — `cargo test -p dozer-app notifications`。
- [ ] **Step 3: 实现逻辑与卡片**。签名:`badge_text(usize) -> Option<String>`、`format_stamp(local_secs: i64, local_now: i64) -> String`、`source_label(Scope, locale) -> String`。
  - 卡片:根高度 `Shrink`;标题行(标题 + 右侧"清空");列表用 `scrollable`。每条:级别色点(颜色取法同 `toast_overlay.rs`:cyan/green/gold/red)、时间、来源、`shows_dot` 时的未读圆点;下一行是 `i18n::host_render(&e.text, locale)`,`Wrapping::WordOrGlyph`、宽度 `Fill`。
- [ ] **Step 4: 底栏入口**。`app_version` 之后加按钮:`IconKind::MessageSquare`(颜色同应用名),有未读时右侧红底小数字。用透明底的 iced `button`,不用 `icon_button_entry`:它的 dim→金配色在奶油色底栏上看不清。高度不得超过 `footbar_height()`。两个 `footbar::view` 调用点传 `app.notifications.unread_count()`。
- [ ] **Step 5: 跑测试、clippy、fmt,确认通过**。
- [ ] **Step 6: 提交** `feat(notifications): footbar message icon and list card`

---

### Task 3: 独立弹窗宿主与事件循环接线

**Files:**
- Create: `crates/dozer-app/src/platform/notification_overlay.rs`(声明进 `platform/mod.rs`;结构照 `files_move_overlay.rs`)
- Modify: `crates/dozer-app/src/platform/window_events.rs`、`window_events/overlay_windows.rs`

**Interfaces:**
- Consumes: `notifications::popover_card`、`History::is_open`、`Message::Notifications(Close)`。
- Produces: `NotificationOverlay`(`OverlayHost`,`open` / `redraw` / `handle_input` / `cancel_message`,签名同 `FilesMoveOverlay`);`OverlayKind::Notifications`。

- [ ] **Step 1: 写失败测试**(源码扫描:每个弹窗清单都要带上它)

```rust
#[test]
fn notification_overlay_is_wired_like_every_other_popup() {
    let src = include_str!("window_events.rs");
    for needle in [
        "OverlayKind::Notifications",
        "fn sync_notification_overlay",
        "|| notification_overlay.is_some()",
        "*notification_overlay = None",
    ] {
        assert!(src.contains(needle), "{needle}");
    }
    assert_eq!(src.matches("self.sync_notification_overlay(event_loop);").count(), 2);
}
```

- [ ] **Step 2: 跑测试确认失败**。
- [ ] **Step 3: 实现宿主**。宽度 `popup_width(window, PopupWidth::Small)`。**不用** `backdrop_card_shrink`(它的遮罩点了没反应),自己拼外层:`mouse_area`(铺满、无底色)`.on_press(Close)`,里面把卡片用 `opaque` 包住、靠右下对齐;右边距 = `icon_rail_width() + 8`,下边距 = `footbar_height() + 4`,最大高度 = 窗口高的 75%。Esc 经 `overlay_input` 发 `Close`。
- [ ] **Step 4: 接线**。`grep -n files_move src/platform/window_events.rs src/platform/window_events/overlay_windows.rs` 的每一类出现处都为 `notification_overlay` 加一份(字段、初始化、`close_other_overlays`(摘窗时发 `Close`)、`other_overlay_open`(注释里的槽位数一并改)、sync 函数及两处调用、`try_` 函数及调用、`Resized` 重定位、`CloseRequested` 清理、主窗口按键放行条件里加 `app.notifications.is_open()`)。
- [ ] **Step 5: 跑 `cargo test -p dozer-app`、clippy、fmt;再带 `--features cef-browser` 跑 test 与 clippy**,全部通过。
- [ ] **Step 6: 人工验证**(`cargo run -p dozer-app --bin dozer --features cef-browser`),结果写进交付说明,没做的如实标明:
  - 首页与工作区都有图标;触发一条失败通知后角标出现,打开后清零。
  - 列表盖在文件预览和浏览器页面之上。
  - 点外面、Esc、再点图标位置都能关;切到别的程序再回来列表仍在。
  - 长错误文本换行不撑宽;切换语言后文字跟随。
  - 打开设置等弹窗时列表关闭;弹出 Toast 时两者并存。
- [ ] **Step 7: 提交** `feat(notifications): show the message list in its own popup window`
