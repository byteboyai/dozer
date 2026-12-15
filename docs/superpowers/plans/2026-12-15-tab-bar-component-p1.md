# 页签栏组件 P1(组件 + 文件/项目预览迁移) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 byteui 做一个整条页签栏控件,让文件预览与项目预览页签改用它,页签不再有应用侧的悬停/拖拽/滚动状态。

**Architecture:** `byteui::interaction::tab_bar` 是一个自定义 iced `Widget`,按页签 ID 存状态,悬停每帧按鼠标位置重算;状态转移是不依赖控件的纯结构。`dozer-panel-preview` 直接用它,交互只回一条 `Message::TabBar(event)`。主循环补上对控件重绘请求的响应。

**Tech Stack:** Rust,iced 0.14(`iced_widget::core::Widget`),byteui,Dozer 自写 winit 主循环。

**Spec:** `docs/superpowers/specs/2026-12-15-tab-bar-component-design.md`

范围是规格"迁移顺序"的第 1、2 步。规格要求第 2 步真机验收通过后再继续,终端/SSH/数据库、浏览器、项目页签、旧实现删除另写计划。

与规格的一处偏差:规格把"点溢出按钮"列为组件输出。本计划里溢出按钮仍是页签栏左侧的独立图标按钮(它不是页签,菜单本身也在规格的非目标里),组件不管它。

## Global Constraints

- iced 版本与 byteui 一致,不升级。
- 悬停状态不进应用;组件状态按稳定 ID 存,不在本帧列表里的 ID 状态丢弃。
- 页签 ID 必须跨项目、跨面板唯一:预览用 `TabKey { project, panel, tab }`(`tab` 是每个 pane 自己的计数,单独用会撞)。
- 回调一律带 ID;宿主找不到对应页签就忽略。
- 拖拽确认阈值 4px(`tab_strip::TAB_DRAG_CONFIRM_THRESHOLD_PX`);页签间距 4px;提示延时用 `feedback::tooltip::TOOLTIP_DELAY`(2s)。
- 外观与现有 `panel_tabs::panel_tab` 一致(复用 `title_color`/`close_color`/`combined_hover`/`tab_container_style`/`PANEL_TAB_PAD_*`/`tab_button_size()`)。
- 旧的 `panel_tab` 保留(终端、浏览器、Digger 还在用)。
- byteui 不新增依赖。
- `byteui`/Dozer 主目录里有别的会话未提交的改动(豆包图标),**不要碰、不要带进提交**。全程在 worktree 做;`Cargo.lock` 与 `.cargo/config.toml` 在 Task 5 之前不提交。
- 打 tag、推送、改钉版本要先得到用户确认。

## Review Focus

- 两个项目的预览页签 `tab` 号相同,切项目后不能继承高亮/滚动 → Task 1 的换组测试 + Task 3 的 `TabKey` 测试。
- 事件到达时页签已被关掉或项目已切走 → 忽略,不误操作别的页签(Task 3)。
- 单个标题比整条栏还宽 → 仍显示前半段,不空白(Task 2)。
- 按在 × 上:只关闭,不选中、不进入拖拽(Task 2)。
- 在网页预览上松开鼠标 → 拖拽结束,之后移动鼠标不再换位(Task 2 的 epoch 测试,Task 4 接线)。

## File Structure

| 文件 | 职责 |
|---|---|
| `byteui/src/interaction/tab_bar/mod.rs` | 公开类型与构造器 |
| `byteui/src/interaction/tab_bar/state.rs` | 纯状态:淡入进度、拖拽、滚动起点 |
| `byteui/src/interaction/tab_bar/widget.rs` | `Widget` 实现:布局、事件、绘制 |
| `byteui/src/interaction/tab_bar/tests.rs` | 用 `()` 渲染器直接驱动控件 |
| `dozer-app/src/platform/redraw_schedule.rs` | 控件重绘请求 → 下次唤醒时间 |
| `dozer-panel-preview/src/{view,update,message,display,effects}.rs` | 改用 `TabBar` |
| `dozer-app/src/host_adapters/preview_panel.rs`、`app/{app,update}.rs` | 删预览页签的悬停/拖拽接线 |

---

### Task 0: 准备 worktree

- [ ] **Step 1: 提交主目录里已完成的两项**(只加这几个文件)

```bash
cd /Users/chrischiang/Projects/CoralProjects/byteboy/dozer
git add crates/dozer-app/src/platform/{cursor.rs,mod.rs,window_events.rs,search_overlay.rs,file_history_overlay.rs,edit_history_overlay.rs,project_create_overlay.rs}
git commit -m "fix(gui): clear the cursor when it leaves a window"
git add docs/superpowers/specs/2026-12-15-tab-bar-component-design.md docs/superpowers/plans/2026-12-15-tab-bar-component-p1.md
git commit -m "docs: tab bar component design and phase 1 plan"
```

- [ ] **Step 2: 建两个 worktree 并接本地 patch**

```bash
git -C ../byteui worktree add ../byteui-tabbar -b feat/tab-bar
git worktree add ../dozer-tabbar -b feat/tab-bar
mkdir -p ../dozer-tabbar/.cargo
printf '[patch."https://github.com/byteboyai/byteui"]\nbyteui = { path = "../byteui-tabbar" }\n' > ../dozer-tabbar/.cargo/config.toml
```

Run: `cd ../dozer-tabbar && cargo test -p dozer-panel-preview` — Expected: 全部通过(基线)。

---

### Task 1: 组件状态(byteui)

**Files:**
- Create: `src/interaction/tab_bar/mod.rs`, `src/interaction/tab_bar/state.rs`
- Modify: `src/interaction/mod.rs`(加 `pub mod tab_bar;`)

**Interfaces (Produces):**

```rust
pub enum TabBarEvent<Id> { Select(Id), Close(Id), Move { id: Id, to: usize }, DragStart, DragEnd, ContextMenu(Id) } // Debug, Clone, PartialEq

pub(crate) struct State<Id> { /* 淡入进度、drag、first、上一帧 ids 与 active */ }
impl<Id: Clone + Eq + Hash> State<Id> {
    pub(crate) fn retain(&mut self, ids: &[Id]);                       // 丢掉不在列表里的
    pub(crate) fn set_target(&mut self, id: &Id, title: bool, close: bool);
    pub(crate) fn progress(&self, id: &Id) -> (f32, f32);              // (标题, ×)
    pub(crate) fn advance(&mut self) -> bool;                          // true = 还没收敛
    pub(crate) fn press(&mut self, id: Id, at: Point, epoch: u64);
    pub(crate) fn drag_to(&mut self, at: Point, over: Option<(&Id, usize)>) -> Vec<TabBarEvent<Id>>;
    pub(crate) fn release(&mut self) -> Option<TabBarEvent<Id>>;       // 已确认的拖拽返回 DragEnd
    pub(crate) fn sync_epoch(&mut self, epoch: u64) -> Option<TabBarEvent<Id>>; // epoch 变了等同 release
}
```

淡入每拍走剩余距离的一半,差 < 0.01 直接到目标(与 Dozer `HoverAnim` 一致)。`drag_to` 首次越过阈值发 `DragStart`;`over` 是别的页签时发 `Move`。

- [ ] **Step 1: 写失败测试**(`state.rs` 内 `mod tests`)

```rust
#[test]
fn replacing_the_tab_list_drops_every_trace_of_the_old_ids() {
    let mut s = State::default();
    s.set_target(&1, true, false);
    s.advance();
    s.press(1, Point::new(0.0, 0.0), 0);
    s.retain(&[2, 3]);
    assert_eq!(s.progress(&1), (0.0, 0.0));
    assert_eq!(s.drag_to(Point::new(50.0, 0.0), Some((&2, 0))), vec![]);
}

#[test]
fn jitter_under_the_threshold_never_moves() {
    let mut s = State::default();
    s.press(1, Point::new(10.0, 10.0), 0);
    assert_eq!(s.drag_to(Point::new(13.0, 10.0), Some((&2, 1))), vec![]);
    assert_eq!(s.release(), None);
}

#[test]
fn a_real_drag_starts_moves_and_ends() {
    let mut s = State::default();
    s.press(1, Point::new(10.0, 10.0), 0);
    assert_eq!(
        s.drag_to(Point::new(40.0, 10.0), Some((&2, 1))),
        vec![TabBarEvent::DragStart, TabBarEvent::Move { id: 1, to: 1 }]
    );
    assert_eq!(s.release(), Some(TabBarEvent::DragEnd));
}

#[test]
fn hover_converges_and_stops_asking_for_frames() {
    let mut s = State::<u8>::default();
    s.set_target(&1, true, false);
    let mut frames = 0;
    while s.advance() { frames += 1; assert!(frames < 20); }
    assert_eq!(s.progress(&1), (1.0, 0.0));
}
```

- [ ] **Step 2:** Run `cargo test -p byteui tab_bar` — Expected: 编译失败(类型不存在)。
- [ ] **Step 3:** 实现上述签名。
- [ ] **Step 4:** Run `cargo test -p byteui tab_bar` — Expected: 4 通过。
- [ ] **Step 5:** `git commit -am "feat(tab_bar): id-keyed tab bar state"`(新文件先 `git add`)。

---

### Task 2: 控件(byteui)

**Files:**
- Create: `src/interaction/tab_bar/widget.rs`, `src/interaction/tab_bar/tests.rs`
- Modify: `src/interaction/tab_bar/mod.rs`, `CHANGELOG.md`

**Interfaces:**
- Consumes: Task 1 的 `State`/`TabBarEvent`;`tab_strip::{tab_window, tab_window_reveal}`;`panel_tabs` 的配色与内边距。
- Produces:

```rust
pub struct Tab<'a, Id, M, R = iced_renderer::Renderer> {
    pub id: Id,
    pub title: String,
    pub prefix: Option<Element<'a, M, iced_widget::Theme, R>>,
    pub suffix: Option<Element<'a, M, iced_widget::Theme, R>>,
    pub closable: bool,
}
pub struct TabBar<'a, Id, M, F: Fn(TabBarEvent<Id>) -> M, R = iced_renderer::Renderer>;
impl TabBar {
    pub fn new(tabs: Vec<Tab<'a, Id, M, R>>, active: Option<Id>, on_event: F) -> Self;
    pub fn drag_epoch(self, epoch: u64) -> Self;
}
// R: iced_widget::core::text::Renderer + 'a;TabBar 可 `.into()` 成 Element。宽 Fill,高随内容。
```

决定(实现者照做):
- 每个页签固定 4 个子控件槽:标题(外包 `controlled_tooltip`,`Position::Top`)、前缀、后缀、×;缺的放 `Space`。标题与 × 的 `text` **不设颜色**,绘制时经 `renderer::Style::text_color` 传入。
- `diff` 按 ID 重排子树(页签换位后提示、后缀的内部状态跟着走),再调 `State::retain`。
- `layout` 量真实宽度后用 `tab_window` 裁窗;选中项或 ID 列表变化时用 `tab_window_reveal`。窗口外页签给零尺寸节点。`draw` 裁剪在自身 bounds 内。
- `update` **每次调用**都按当前 cursor 重算所有页签的悬停目标;`Cursor::Unavailable` 时目标全假并 `release`。在 `RedrawRequested` 上 `advance`,未收敛则 `request_redraw_at(now + 16ms)`。
- 左键:× 上按下只记"待关闭",同一个 × 上松开发 `Close`;其余位置按下发 `Select` 并 `press`。子控件已 `capture_event` 的按下不处理。右键发 `ContextMenu`。
- 拖拽中 `mouse_interaction` 返回 `Grabbing`,悬停页签返回 `Pointer`。
- 实现 `overlay`/`operate`,转发给可见页签的子控件(否则提示弹不出)。

- [ ] **Step 1: 写失败测试**(`tests.rs`)

先写脚手架:`Harness` 持有页签 ID 列表、active、`Tree`、epoch;`send(event, cursor) -> Vec<TabBarEvent<u32>>` 每次重建 `TabBar::<_, _, _, ()>`、`tree.diff`、`layout`(宽度可设)、`update`(`clipboard::Null`、`Shell::new`);`center_of(index)`/`close_of(index)` 从 layout 节点取点。`on_event` 用恒等函数。

```rust
#[test]
fn pressing_close_emits_close_only() {
    let mut h = Harness::new(&[1, 2], Some(1), 600.0);
    let at = h.close_of(1);
    let mut got = h.send(left_press(), at);
    got.extend(h.send(left_release(), at));
    assert_eq!(got, vec![TabBarEvent::Close(2)]);
}

#[test]
fn pressing_a_tab_selects_and_dragging_moves_it() {
    let mut h = Harness::new(&[1, 2], Some(1), 600.0);
    let (a, b) = (h.center_of(0), h.center_of(1));
    assert_eq!(h.send(left_press(), a), vec![TabBarEvent::Select(1)]);
    assert_eq!(h.send(moved(b), b), vec![TabBarEvent::DragStart, TabBarEvent::Move { id: 1, to: 1 }]);
}

#[test]
fn a_bumped_epoch_ends_the_drag() {
    let mut h = Harness::new(&[1, 2], Some(1), 600.0);
    let (a, b) = (h.center_of(0), h.center_of(1));
    h.send(left_press(), a);
    h.send(moved(b), b);
    h.epoch += 1;
    assert_eq!(h.send(moved(a), a), vec![TabBarEvent::DragEnd]);
    assert_eq!(h.send(moved(b), b), vec![]);
}

#[test]
fn a_tab_wider_than_the_bar_is_still_laid_out() {
    let mut h = Harness::new(&[1], Some(1), 20.0);
    assert!(h.tab_bounds(0).width > 0.0);
}

#[test]
fn only_the_tab_under_the_cursor_is_hovered() {
    let mut h = Harness::new(&[1, 2, 3], Some(2), 600.0);
    let (a, c) = (h.center_of(0), h.center_of(2));
    h.settle(a);
    h.settle(c);
    assert_eq!(h.hover(), vec![0.0, 0.0, 1.0]);
    h.settle_unavailable();
    assert_eq!(h.hover(), vec![0.0, 0.0, 0.0]);
}

#[test]
fn an_off_window_active_tab_is_scrolled_into_view() {
    let mut h = Harness::new(&[1, 2, 3, 4, 5, 6], Some(1), 120.0);
    assert_eq!(h.tab_bounds(5).width, 0.0);
    h.active = Some(6);
    h.relayout();
    assert!(h.tab_bounds(5).width > 0.0);
}
```

(`settle` = 连续发 `RedrawRequested` 直到不再请求重绘;`hover` 读标题进度。)

- [ ] **Step 2:** Run `cargo test -p byteui tab_bar` — Expected: 编译失败。
- [ ] **Step 3:** 实现控件;`CHANGELOG.md`"未发布"加一条"新增 `interaction::tab_bar::TabBar`"。
- [ ] **Step 4:** Run `cargo test -p byteui && cargo clippy -p byteui --all-targets -- -D warnings` — Expected: 通过。
- [ ] **Step 5:** `git commit -m "feat(tab_bar): full-strip tab bar widget"`

---

### Task 3: 预览面板库改用 TabBar

**Files:**
- Modify: `crates/dozer-panel-preview/src/{view,update,message,display,effects,state}.rs` 与其测试(在 `dozer-tabbar` 里)

**Interfaces:**
- Consumes: Task 2 的 `Tab`/`TabBar`/`TabBarEvent`。
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct TabKey { pub project: i64, pub panel: ViewerPanel, pub tab: usize }`
  - `Message::TabBar(TabBarEvent<TabKey>)`
  - `Effect::TabDragging(bool)`、`Effect::TabContextMenu { path: PathBuf }`
  - `PanelDisplay::tab_drag_epoch(&self) -> u64`
  - `view::pane` 去掉 `tab_first` 参数。
- 删除:`TabArgs`、`PanelDisplay::{panel_tab, tab_gestures, tab_bar_avail_px, tab_display_width}`、`PreviewHover::{TabItem, TabClose}`、`Effect::{TabSelected, TabClosed}`、`tab_first` 与 `reveal_active`、`UpdateCtx::{tab_bar_avail_px, tab_display_width}`。

`Select`/`Close` 复用现有 `select_tab`/`close_tab`(先按 `key.tab` 找下标);`Blank` 且是唯一页签时 `Close` 走选中(`tab_close_selects_instead`)。`Move` 调 `PreviewPane::reorder` 并持久化页签顺序。溢出菜单仍发 `SelectTab(idx)`/`CloseTab(idx)`,不动。

- [ ] **Step 1: 写失败测试**(放在现有 update 测试模块,沿用它的 pane/ctx 构造辅助)

测试名与断言:
- `tab_bar_close_for_another_project_is_ignored`:ctx 项目 1,发 `Close(TabKey{project:2,..})` → 页签数不变,无 effect。
- `tab_bar_event_for_a_gone_tab_is_ignored`:`tab: 999` 的 `Select`/`Close`/`Move` → active 与页签顺序不变。
- `tab_bar_move_reorders_and_persists`:三个文件页签,`Move{ id: 第 3 个, to: 1 }` → 顺序变为 1,3,2 且有 `Effect::PersistTabs`。
- `tab_bar_context_menu_skips_the_blank_tab`:对 `Blank` 发 `ContextMenu` → 无 effect;对文件页签 → `TabContextMenu{path}`。
- `tab_bar_drag_events_become_effects`:`DragStart`/`DragEnd` → `TabDragging(true/false)`。

- [ ] **Step 2:** Run `cargo test -p dozer-panel-preview tab_bar` — Expected: 编译失败。
- [ ] **Step 3:** 实现。`view.rs` 里页签行换成 `TabBar::new(..).drag_epoch(host.tab_drag_epoch())`,标题用 `preview_tab_label`,`closable: true`,删去原来的 `clip` 容器与宽度估算。
- [ ] **Step 4:** Run `cargo test -p dozer-panel-preview && cargo clippy -p dozer-panel-preview --all-targets -- -D warnings` — Expected: 通过。
- [ ] **Step 5:** `git commit -m "refactor(panel-preview): render tabs with byteui TabBar"`(此时 `dozer-app` 编不过,下一任务修)。

---

### Task 4: Dozer 接线与重绘请求

**Files:**
- Create: `crates/dozer-app/src/platform/redraw_schedule.rs`
- Modify: `platform/{mod.rs,window_events.rs,window_events/redraw.rs}`、`host_adapters/preview_panel.rs`、`app/{app.rs,update.rs}`、`workspace/{preview_panel.rs,state.rs}`、`app/view.rs`

**Interfaces:**
- Consumes: Task 3 的 `Effect`、`tab_drag_epoch`。
- Produces:
  - `redraw_schedule::apply(pending: &mut Option<Instant>, request: window::RedrawRequest) -> bool`(true = 立即 `request_redraw`;`At(t)` 与已有取早者;`Wait` 不动)
  - `App::tab_drag_epoch: u64`、`App::preview_tab_dragging: bool`

- [ ] **Step 1: 写失败测试**(`redraw_schedule.rs`)

```rust
#[test]
fn requests_become_wakeups() {
    let now = Instant::now();
    let (soon, later) = (now + Duration::from_millis(16), now + Duration::from_secs(2));
    let mut pending = None;
    assert!(!apply(&mut pending, RedrawRequest::At(later)));
    assert!(!apply(&mut pending, RedrawRequest::At(soon)));
    assert_eq!(pending, Some(soon));
    assert!(!apply(&mut pending, RedrawRequest::Wait));
    assert_eq!(pending, Some(soon));
    assert!(apply(&mut pending, RedrawRequest::NextFrame));
}
```

- [ ] **Step 2:** Run `cargo test -p dozer-app --bin dozer requests_become_wakeups` — Expected: 编译失败。
- [ ] **Step 3:** 实现并接线:
  - 主窗口两处 `interface.update`(事件路径与 `redraw.rs`)把 `redraw_request` 交给 `apply`;`redraw.rs` 那次调用前先清空 `pending`(整帧重新评估)。
  - `about_to_wait` 的 `wakes` 加一项(数组长度 +1);`new_events` 到点时已会 `request_redraw`。
  - `handle_preview_app_effects`:`TabDragging(b)` 写 `preview_tab_dragging`;`TabContextMenu` 发现有的 `files::Message::TabContextMenuOpen`。
  - `browser_pages_hidden` 第二个参数改为 `self.tab_drag.is_some() || self.preview_tab_dragging`。
  - 左键松开与 `Message::WebViewMouseUp`:`tab_drag_epoch += 1`,`preview_tab_dragging = false`。
  - 删除 `TabGroup::{Preview, ProjectPreview}` 及其 `tab_drag_move` 分支、预览页签的 `dehover_after_tab_close`、`hover_id_of` 里的 `TabItem`/`TabClose`、`preview_tab_bar_avail_px`、`preview_tab_display_width`、各处 `preview*_tab_first`(按编译器提示清干净)。
- [ ] **Step 4:** 验证,两套配置都要跑:

```bash
cargo test -p dozer-app
cargo test -p dozer-app --features cef-browser
cargo clippy -p dozer-app --all-targets -- -D warnings
cargo clippy -p dozer-app --features cef-browser --all-targets -- -D warnings
bash scripts/check-log-scope.sh
```

Expected: 全部通过。

- [ ] **Step 5:** `git commit -m "refactor(gui): preview tabs use the shared tab bar"`
- [ ] **Step 6: 真机验收(由用户做)** `cargo run -p dozer-app --bin dozer --features cef-browser`,文件预览与项目预览各过一遍:
  - 只有鼠标所在页签高亮;移进网页预览、移出窗口后消失。
  - 关闭悬停中的页签、快捷键关闭、保存后关闭,不留高亮。
  - 切项目、切面板再切回,无残留。
  - 点击不换位;拖拽换位正常;在网页上或窗口外松手,拖拽结束。
  - 溢出时选中项自动滚入;提示 2 秒后弹出;右键菜单、`*` 未保存标记、预览图标按钮与原来一致。

---

### Task 5: 发版与合并(用户确认后才做)

用户验收通过并同意后:

- [ ] byteui:合并 `feat/tab-bar`,发版(版本号排在豆包图标那次发版之后),推送 tag。
- [ ] bytehost:改钉同一个 byteui tag,发版(同名类型,不能混版)。
- [ ] Dozer:改钉两个 tag,删 worktree 的本地 patch,更新 `Cargo.lock`,重跑 Task 4 Step 4,合并回 `main`;`CLAUDE.md`"新增/改造 icon 按钮、tab 类 UI"一条补上 `tab_bar::TabBar` 是页签栏的默认做法。
- [ ] Digger 不动:它仍钉旧的 `libs-*` tag;升级时要按 Task 3 的 trait 改动适配,在发 `libs-*` 的说明里写明。
