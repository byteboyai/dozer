# Panel Alert Bar Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 审批与"agent 正在操作"统一显示为红色横条;agent 操作浏览器/SSH 时挡住用户输入;有事卡着等用户时页签标红闪烁。

**Architecture:** `panel_alert` 模块定义警示数据与红条视图;警示每帧从原状态(审批队列、浏览器接管状态、SSH 在途命令)现算,不另存。终端面板把红条浮在终端顶部,网页面板用固定高度下推 webview。审批独立窗口删除。

**Tech Stack:** Rust、iced 0.14、byteui、winit/wry。

**Spec:** `docs/superpowers/specs/2026-12-30-panel-alert-bar-design.md`

## Global Constraints

- 用户没看到完整内容不能批准;键盘不能批准;横条不抢终端焦点。
- 横条首次在屏幕上显示后 500ms(`APPROVAL_ARM_DELAY`)内批准无效;换条目或重新可见时重新计时;拒绝不受限。
- 终端面板的横条**不得改变终端行列**(`layout::terminal_pane_pixel_size` 不引用警示)。
- webview 面板的红条是固定单行高度,几何与视图用同一个常量。
- 锁定只挡对应的浏览器页面或 SSH 主机终端;agent 终端、Dozer 自己的控件、应用级快捷键不挡。
- 浏览器锁定兜底空闲时长 30s;闪烁周期 500ms。
- 审批超时 300s、每项目最多 8 条、记住规则、内容清洗(`sanitize_line`/`sanitize_detail`)不变。
- 协议只追加:`CapabilityRequest.session_id` 带 `#[serde(default, skip_serializing_if = "Option::is_none")]`,不参与放行判断。
- 文案走 i18n(`locales/{en,zh-CN}.json`);时间、字体、日志按 `CLAUDE.md`。
- 在 worktree 分支上做;改到 `window_events.rs` 后要再跑 `--features cef-browser` 的 test 与 clippy。
- **推送 byteui / bytehost 的提交和 tag 之前先问用户。**

## Review Focus

- 审批在横条可见前超时或被 daemon 撤销:横条消失,迟到的点击不得批准(Task 2)。
- 两个项目同时有审批:每个项目只看到自己的,按钮的 id 不串(Task 1)。
- 超长单行命令(600+ 字符、含换行与 RTL 覆盖符):换行显示、按钮仍可见(Task 2,`DOZER_APPROVAL_DEMO` 人工看)。
- 弹窗开着时来审批:横条照常登记;弹窗盖住期间不开始 500ms 计时(Task 2)。
- 会话号缺失或指向已关页签:只标项目页签,不 panic、不标错页签(Task 4)。
- agent 进程死掉或会话关闭、没有"本轮结束":浏览器 30s 后解锁,SSH 页签关闭即解锁,绝不永久锁死(Task 5、6)。
- 锁定中经输入法、编辑菜单粘贴、拖放文件进页面:同样挡住或明确放行,不得半途插入(Task 5 人工)。
- 调用已返回但命令仍在跑的 SSH 命令:结束后要能解锁,不依赖 agent 再调 `ssh_terminal_wait`(Task 6)。

---

### Task 1: 警示数据与红条视图

**Files:** Create `crates/dozer-app/src/panel_alert.rs`(+ `lib`/`main` 里声明);Modify `locales/host/{en,zh-CN}.json`;Test 同文件。

**Interfaces — Produces:**
```rust
pub(crate) enum AlertPanel { Agent, Ssh, Browser }
pub(crate) enum AlertKey { Approval(ApprovalId), SshRun(String /*host_id*/), BrowserControl(usize /*tab*/) }
pub(crate) struct AlertButton { pub label: String, pub emphasis: bool, pub needs_arming: bool, pub on_press: Message }
pub(crate) struct PanelAlert {
    pub key: AlertKey, pub panel: AlertPanel, pub project_id: Option<i64>,
    pub title: String, pub source: Option<String>, pub fields: Vec<(String,String)>,
    pub detail: Option<String>, pub waiting: usize, pub buttons: Vec<AlertButton>,
}
pub(crate) fn approval_alert(q: &ApprovalQueue, project_id: i64, locale: &str) -> Option<PanelAlert>;
/// 多行版:内容可滚动(高 ≤ max_height),按钮行在滚动区外。终端面板用。
pub(crate) fn bar<'a>(alert: &PanelAlert, max_height: f32) -> El<'a>;
/// 单行版,固定高 `LINE_BAR_HEIGHT`。webview 面板用。
pub(crate) fn line_bar<'a>(alert: &PanelAlert) -> El<'a>;
pub(crate) const LINE_BAR_HEIGHT: f32 = 28.0;
```
`approval_alert` 取该项目最早一条;`waiting` = 该项目其余条数;字段清洗复用 `approval_overlay::view_spec` 的逻辑(搬到本模块)。红色与圆角同 `chrome/global_alert.rs::view`。

- [ ] 写失败测试:
```rust
// 队列放 (项目1,A)(项目2,B)(项目1,C)
let a = approval_alert(&q, 1, "en").unwrap();
assert_eq!(a.key, AlertKey::Approval(id_a)); assert_eq!(a.waiting, 1);
assert_eq!(approval_alert(&q, 2, "en").unwrap().waiting, 0);
assert!(approval_alert(&q, 3, "en").is_none());
// 按钮:Deny needs_arming=false;Approve / remember needs_arming=true
// actor 与字段里的 ESC、换行、RTL 覆盖符已转义(沿用 approval_overlay 现有断言)
```
- [ ] `cargo test -p dozer-app panel_alert` → FAIL;实现;再跑 → PASS。
- [ ] Commit `feat(alert): panel alert model and red bar (todo #509)`。

### Task 2: 审批内联到 agent 面板,删除审批窗口

**Files:** Modify `crates/dozer-panel-agent/src/{display.rs,view/terminal.rs}`、`crates/dozer-app/src/term/terminal.rs`、`app/{app,update}.rs`、`approval.rs`、`platform/window_events.rs`、`platform/mod.rs`;Delete `platform/approval_overlay.rs`。

**Interfaces — Consumes:** Task 1。**Produces:**
```rust
// dozer-panel-agent: TerminalSlots 增加 `pub alert: Option<Element<..>>`,stack 在终端顶部(与 floating 底部对称),不占布局高度
// approval.rs(从 approval_overlay 搬入):pub(crate) struct Shown;filter/armed 语义不变
// app.rs:
pub(crate) fn visible_approval(&self) -> Option<PanelAlert>; // 仅当:工作区页 && terminal_visible() && 当前项目有待审批
pub(crate) fn sync_alert_arming(&mut self, now: Instant, covered: bool); // covered=有其它弹窗窗口 → 清计时
```
`Message::ApprovalDecide` 保持不变;批准类消息在 `App::update` 里经 `Shown::armed` 过滤(原先在弹窗里做)。`max_height` = 终端面板高度的一半。

- [ ] 写失败测试:未武装的 `Approve` 不消费队列条目、`Deny` 消费;`Shown` 换 id 重新计时;`covered=true` 后再显示重新计时;过期条目的点击结果是 `TimedOut` 而非 `Approved`(现有 `resolve` 测试保留);`terminal_pane_pixel_size` 在有审批时返回值不变。
- [ ] 跑测试 → FAIL;实现;删窗口及 `OverlayKind` 之外的 `approval_overlay` 槽位、`approval_open`、`sync_approval_overlay`(`other_overlay_open` 仅供 `covered`);`enqueue_demo_approvals` 保留。
- [ ] `cargo test -p dozer-app && cargo test -p dozer-app --features cef-browser && cargo clippy --workspace --all-targets` → PASS。
- [ ] 人工:`DOZER_APPROVAL_DEMO=1 cargo run -p dozer-app --bin dozer --features cef-browser`,看两条演示请求(长命令、恶意字符)。
- [ ] Commit `feat(approval)!: decide agent requests in an inline bar (todo #509)`。

### Task 3: 请求带会话号

**Files:** Modify `crates/dozer-model/src/capability.rs`;`crates/dozer-mcp/src/{ssh_tools,server,git_log_tools}.rs`;其余约 36 处结构体字面量补 `session_id: None`。

**Produces:** `CapabilityRequest.session_id: Option<String>`(MCP 发起点填 `DozerMcpServer` 的会话号,拿不到为 `None`)。

- [ ] 写失败测试:旧 JSON(无该字段)解析成功且 `None`;`None` 序列化不含 `session_id`;`ssh_*` 发出的请求带当前会话号。
- [ ] FAIL → 实现 → `cargo test --workspace` PASS。
- [ ] Commit `feat(protocol): carry the asking session on capability requests (todo #509)`。

### Task 4: 页签提醒

**Files:** byteui 仓库 `src/interaction/tab_bar/widget.rs`(及 README/版本);bytehost 重钉;dozer 根 `Cargo.toml`;`dozer-panel-agent/src/{display.rs,view/terminal.rs}`;`dozer-app/src/{chrome/topbar.rs,app/view.rs,app/app.rs,platform/window_events.rs}`。

**Produces:**
```rust
// byteui(追加,不破坏现有调用):
impl TabBar { pub fn title_tints(self, tints: Vec<(Id, Color)>) -> Self } // 覆盖 title_color
// dozer-panel-agent PanelDisplay(带默认实现,Digger 不受影响):
fn awaiting_approval(&self, tab_id: usize) -> bool { false }
// dozer-app/app/view.rs:
/// 有事卡着等用户:任一 `AwaitingInput`,或 `blocked`(审批 / SSH 等输入 / 网页等登录)。
pub(crate) fn needs_user(states: &[AgentState], blocked: bool) -> bool;
pub(crate) fn blink_alpha(since_start_ms: u128) -> f32; // 每 500ms 在 1.0 / 0.25 间切换
```
规则:`needs_user` 为真 → 标题红、红点按 `blink_alpha` 闪烁;否则沿用现有颜色。`Stub` 项目页签看会话状态与审批队列。会话号匹配不到页签时只标项目页签。仅当有页签需要闪烁时按 500ms 安排唤醒重绘。本任务接审批与 `AwaitingInput` 两个来源;浏览器与 SSH 的来源在 Task 5、6 接入,SSH 主机页签与浏览器页签的上色也在那两个任务里做。

- [ ] byteui:加 `title_tints` 与测试(有 tint 的页签绘制用该色),发 v0.5.10;bytehost 升 byteui 并发版;dozer 重钉两者(本地联调先用不提交的 `[patch]`)。**推送前问用户。**
- [ ] 写失败测试:`!needs_user(&[Running, TurnEnded], false)`、`needs_user(&[AwaitingInput], false)`、`needs_user(&[Idle], true)`;`blink_alpha(0)==1.0`、`(500)==0.25`、`(1000)==1.0`;队列里会话号不存在时无 agent 页签被标、项目页签需要闪烁。改掉断言"各状态不闪烁"的旧注释。
- [ ] FAIL → 实现 → `scripts/check-shared-deps.sh` 与 `cargo test --workspace` PASS。
- [ ] Commit `feat(tabs): flag projects and agent tabs that wait on the user (todo #509)`。

### Task 5: 浏览器:agent 操作时横条加锁

**Files:** Create `crates/dozer-app/src/browser_native/control_lock.rs`(纯逻辑,不带 feature 门控);Modify `browser_native/{cef.rs,browser_native.rs}`、`capability_gui.rs`、`app/{app.rs,update/browser_events.rs}`、`platform/window_events.rs`、`crates/dozer-panel-browser/src/{view.rs,scope.rs}` 及浏览器面板宿主调用点。

**Interfaces — Consumes:** Task 1 `line_bar`、Task 3 `CapabilityRequest.session_id`、Task 4 `needs_user`。**Produces:**
```rust
pub(crate) const LOCK_IDLE: Duration = Duration::from_secs(30);
pub(crate) struct ControlLock { /* session_id: Option<String>, last_write: Instant */ }
impl ControlLock {
    pub fn on_agent_write(&mut self, session: Option<&str>, now: Instant);
    pub fn on_turn_ended(&mut self, session: &str);   // TurnEnded / AwaitingInput / 会话退出
    pub fn take_over(&mut self);
    pub fn locked(&self, now: Instant) -> bool;
}
/// 浏览器 `view` 新参数:`host_alert: Option<El>`(放在原状态条位置)、`tab_tints`。
// 宿主:browser_alert(state, locked, locale) -> Option<PanelAlert>
// 按钮:Message::BrowserTakeControl(tab) / Message::Browser(ResumeAgent)
```
事件监视器:目标视图 `locked` 时对按下、滚轮、按键返回 null(丢弃),不计作用户接管;带 ⌘ 的退出/关窗/隐藏放行。`agent_status_strip` 从共享库移除(宿主画),`agent_status_extra_px` 改由宿主按 `LINE_BAR_HEIGHT` 计算。

- [ ] 写失败测试:写后 `locked`;同会话 `on_turn_ended` 后解锁、别的会话不解锁;无会话号时 29s 仍锁、30s 解锁;有会话号但 30s 无新写且会话状态不是运行中也解锁;`take_over` 立即解锁;监视器判定函数 `swallow(locked, kind, command_key) -> bool` 覆盖按键/鼠标/⌘Q;`AwaitingUser`、`UserTakingOver` 不锁;`find_extra_px` 在有红条时多出红条高度。
- [ ] FAIL → 实现 → 默认与 `--features cef-browser` 两套 test、clippy PASS。
- [ ] 人工(CEF):agent 操作网页时点击、打字、滚动、中文输入法、编辑菜单粘贴、拖文件均不进页面;点"我来操作"后可用;交还后 agent 重新观察可继续;首页浏览器同样。
- [ ] Commit `feat(browser): lock the page while an agent drives it (todo #509)`。

### Task 6: SSH:命令在跑时横条加锁

**Files:** Modify `crates/dozer-app/src/workspace/state.rs`、`extensions/ssh/agent/{typing.rs,terminal_run.rs}`、`app/{view.rs,update.rs}`、`platform/window_events.rs`(键入/粘贴/IME 入口)。

**Produces:**
```rust
// Workspace
pub(crate) enum SshControl { Free, Locked, WaitingUser }
pub(crate) fn ssh_control(&self, host_id: &str) -> SshControl;
// 在途且未被接管且 !is_waiting_for_input(光标行) → Locked;在途且在要输入 → WaitingUser
pub(crate) fn ssh_take_control(&mut self, host_id: &str); // 走现有 UserInput 事件:agent 停止收集
// Message::SshTakeControl(i64, String)
```
`ssh_send_input` 在 `Locked` 时丢弃字节(不置 dirty、不发 `UserInput`);agent 自己敲命令的路径不受影响。`Locked` → 红条带"我来操作";`WaitingUser` → 红条"命令在等你输入"、无按钮、SSH 主机页签与项目页签闪烁。

- [ ] 写失败测试:三种状态的判定;`Locked` 时用户字节不下发、不置 dirty;接管后下发且该命令不再锁;`[y/n]` 与 `password:` 行为 `WaitingUser`,答完回车后回到 `Locked`;命令结束、页签关闭后 `Free`;调用已返回而命令结束时也回到 `Free`。
- [ ] FAIL → 实现 → `cargo test -p dozer-app ssh` PASS。
- [ ] Commit `feat(ssh): lock the terminal while an agent command runs (todo #509)`。

### Task 7: 规范与文档

**Files:** Modify `CLAUDE.md`("GUI 能力的审批机制"条目改写;新增:面板级、需用户处理的事一律用 `panel_alert`,不自画横条、不另开确认窗口)、`docs/superpowers/specs/2026-12-22-agent-approval-design.md`(顶部注明确认窗口已被本设计替换)。

- [ ] 改文档;跑 `scripts/check-*.sh` 全部通过;`grep -rn approval_overlay crates CLAUDE.md` 无结果。
- [ ] Commit `docs: panel alerts are the one way to ask the user (todo #509)`。
