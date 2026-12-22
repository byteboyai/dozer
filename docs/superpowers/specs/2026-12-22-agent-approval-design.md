# Agent 审批基础设施设计

**状态:待审阅(brainstorming 会话,2026-12-22)**

本文是「让 agent 操作远程主机」两份设计中的第一份(基础设施);第二份是
`2026-12-22-ssh-agent-tools-design.md`(SSH 工具,建在本文之上)。两份文档按此顺序实施。

## 1. 背景与意图

面板能力声明(`dozer-capability`)里早就有 `CapabilityPolicy::NeedsApproval`,
2026-09-18 与 2026-12-11 两份设计都定了语义——"需审批的能力在 GUI 弹原生确认框,
批准才执行,拒绝回明确的『被拒绝』结果,不静默失败"——但两次都标成"二期"。
**今天代码里只有这个枚举值**:没有确认框、没有挂起等待、没有任何能力在用它,
`dozer-mcp` 的 47 个工具全是只读/写、不弹框。

让 agent 能在远程主机上执行命令之前,必须先有这套机制:在服务器上跑错一条命令的
代价远大于本地。SSH 是第一个必须有审批的消费者,以后的数据库写操作(`db_execute`)
等也会用同一套。

**意图**:Dozer 是站在用户(甲方)一侧的治理层。agent 要动有外部副作用的东西时,
默认由用户拍板;用户可以按对象(如某台测试机)把"每次都问"改成"自动放行"。
这是治理能力,不是便利功能。

## 2. 目标 / 非目标 / 反目标

**目标**

1. GUI 内的审批流程:能力执行前由面板给出「放行 / 询问」的判断;询问则弹原生确认框,
   用户批准、拒绝或超时三种结果都回给 agent 一个**明确的、可区分的**结果。
2. 确认框是独立的原生子窗口(同 `search_modal` / `confirm_overlay` 的机制),天然叠在
   webview 之上,不需要任何"显式隐藏 webview"的逻辑。
3. **基础设施只管机制,不管策略。** 哪个能力要不要审批、默认怎样、某个对象有没有
   "自动放行"开关,全由面板自己决定、自己存。
4. 确认框可由面板附带一个"批准并不再询问"选项,点了之后基础设施把消息交还面板,
   由面板改自己的设置。
5. 多个审批同时到达时排队,一次只显示一个,并显示"还有 N 个待处理"。

**非目标**

- 不做全局"agent 权限"设置页(用户定案:各面板独立设置)。
- 不给现有工具(browser、todo、files、preview、git_log…)加确认框;它们维持现有行为。
- 不做审批历史的持久化和审计界面(只写日志,见 §6)。
- 不做 dozerd 侧挂起(见 §4 方案 B 为何不选)。
- 不做多用户/远程审批。

**反目标(即使技术上成立也算失败)**

- 默认自动放行。没有用户明确动作时,需审批的操作不得执行。
- 静默失败:拒绝、超时、取消、GUI 不在,agent 都必须收到可区分的明确错误。
- agent 能批准自己的请求(审批结果只能来自确认框的用户点击)。
- 确认框内容被 agent 提供的文本欺骗(见 §5.5 的展示规则)。

## 3. 约束

- **线上形状只追加。** `CapabilityErrorClass` 要追加变体(§5.3);Digger 若对该枚举写了
  穷尽 `match`,重钉新 libs tag 时要补分支,**打 tag 前核对并写进发布说明**
  (同 2026-12-11 设计里对 `Request`/`Reply` 的提醒)。
- **byteui 是独立仓库。** 不得为这个需求直接改 byteui;确认框先在 `dozer-app` 内用
  byteui 现有 token 与组件搭建。
- **字体规则**:只有 code editor 与 pty 终端用 JetBrains Mono,其余(含确认框里展示命令)
  用系统默认字体。
- **日志**统一走 `dozer_core::log`,来源 `module "approval"`;**不写命令全文**(命令可能
  含口令),只写能力名、面板、结果、耗时。
- **Toast 窗口不可交互**;确认框需要点击,因此是另一种窗口(参照 `confirm_overlay`),
  不得复用 Toast。
- GUI 不在运行时,GUI 执行类能力本来就返回 `provider_unavailable`;审批流程不改变这一点。

## 4. 方案

**A. GUI 侧、执行前审批(选定)。** 能力仍走现有 `CapabilityBus` 转给 GUI;GUI 的处理器在
真正执行前向"审批队列"提交请求,等用户结果。

**B. dozerd 侧挂起(2026-09-18 原设想)。** dozerd 在派发前先挂起,另走一条"审批请求"
线上协议让 GUI 弹框,批准后再派发。

**C. 依赖 agent 自带的权限询问(如 MCP elicitation)。** 由各 agent 客户端自己弹确认。

| | A | B | C |
|---|---|---|---|
| 新增线上类型 | 无(只追加错误类别) | 新增请求/应答 | 无 |
| 策略所在 | GUI,与面板数据同处(如主机配置) | dozerd 要能读到面板数据 | agent 客户端 |
| 适用能力 | 必须在 GUI 执行的能力(含 SSH) | 也适用 Daemon 能力 | 取决于客户端是否支持 |
| agent 中立 | 是 | 是 | 否(各家支持不一,用户无法在 Dozer 里统一管) |

**选 A**(**这是我的决定**,不是你在对话里选的):SSH 主机配置和凭证本来就在 GUI 侧,
策略和数据同处最简单;现有总线对"已下发而 GUI 失联"已有 `unknown_after_dispatch`
语义,正好覆盖审批期间 GUI 退出的情况。B 要新增线上协议,且 dozerd 要读到 GUI 侧的
主机配置才能判断,代价大;C 违背"用户在 Dozer 里统一治理"的定位。
A 的局限:将来若有**需要审批的 Daemon 执行能力**,要么让它改走 GUI,要么再引入 B。
这是已知的、被接受的局限。

## 5. 设计

### 5.1 数据

```text
ApprovalRequest {
    id,                     // 唯一,GUI 内生成
    panel,                  // "ssh" 等,用于日志与标题
    capability,             // 能力名,如 "ssh_exec"
    project_id,
    agent: Option<String>,  // 发起方(agent 标签或 "external"),取总线请求里的归属
    summary: ApprovalSummary,
    remember: Option<RememberOffer>,
}
ApprovalSummary {
    title,                  // 一句话,如「在 cndb 上执行命令」
    fields: Vec<(label, value)>,   // 如 主机 / 用户@地址
    detail: Option<String>, // 需要逐字审阅的内容,如完整命令;可长
}
RememberOffer { label, on_remember: Message }   // 面板提供;点选后基础设施发出该消息
ApprovalOutcome { Approved { remember: bool }, Denied, TimedOut, Cancelled }
```

`ApprovalSummary` 的所有文本都是**数据**,由面板在 GUI 侧生成;基础设施不解析、不执行。

### 5.2 流程

```
agent ─MCP─▶ dozer-mcp ─▶ dozerd(总线) ─▶ GUI 处理器
                                              │ 面板的 decide(args, 项目状态)
                                              ├─ Auto  ──────────────▶ 直接执行
                                              └─ Ask(ApprovalRequest)
                                                    │ 入队 → 确认框
                                                    ├─ Approved ──▶ 执行 ─▶ 结果
                                                    ├─ Denied ────▶ failed(denied)
                                                    ├─ TimedOut ──▶ failed(approval_timeout)
                                                    └─ Cancelled ─▶ failed(cancelled)
```

- `decide` 是面板提供的纯函数式判断(便于单测),基础设施不关心它依据什么。
- **默认就是 Ask**:面板没有显式返回 `Auto` 就弹框。
- 批准后若点了"不再询问",基础设施先发 `on_remember` 消息(面板改设置),再放行本次请求。

### 5.3 对 agent 的结果

在 `CapabilityErrorClass` 追加两个变体(见 §3 的 Digger 提醒):

- `denied`:用户拒绝了这次操作(消息固定为"用户拒绝了这次操作",不带原因猜测)。
- `approval_timeout`:超过审批等待时间无人处理(默认 5 分钟,常量,不可由 agent 调整)。

取消(总线超时或 agent 取消)沿用已有的 `cancelled` / `timeout`。

### 5.4 队列与取消

- 请求按到达顺序排队,确认框一次只显示一个;标题行显示"还有 N 个待处理"。
- **请求在等待审批期间失效**(总线超时、agent 取消、客户端断开)时,对应的确认框必须
  自动关闭,队列里的也要摘掉,否则用户会批准一个已无人等待的操作。
  GUI 如何得知请求已作废(轮询时对账在途列表,还是总线推送取消)由实现者定,
  **但这条行为必须有测试**。
- 能力声明的总线超时(`GuiExec.timeout_ms`)必须大于"审批等待 + 执行上限",
  否则会在审批期间被总线判超时。

### 5.5 确认框

- 独立原生窗口,机制参照 `platform/confirm_overlay.rs`(同样的"内容是数据、宿主只存数据"
  做法);三个按钮:**批准一次 / 拒绝 / (可选)面板提供的"批准并不再询问"**,
  现有 `dialog::ConfirmDialog` 只有取消/确认两个按钮,不够用,
  所以先在 `dozer-app` 内自建 `approval_overlay`;若以后多处需要三按钮,再评估上提到 byteui。
- `detail` 区域:系统默认字体,可滚动,不截断;**展示前把控制字符(含 ESC 序列)替换成
  可见占位**(如 `\x1b`),防止命令文本里的终端转义序列伪造界面。
- 弹出时会拿走窗口焦点(需要点击,这点与 Toast 不同);关闭后焦点还给弹出前的 pane。
  实现者要核对 `confirm_overlay` 现有的焦点恢复做法并沿用。
- 键盘:Esc = 拒绝;**没有任何默认聚焦"批准"的按钮**,回车不触发批准。

### 5.6 门禁

- 与 `capability_gui.rs` 的 `HANDLED` 一致性测试同类:**每个声明为 `NeedsApproval` 的 GUI 能力
  必须在审批注册表里登记 `decide`**,否则测试失败——防止新能力声明了需审批却因为
  漏接而静默放行。
- 反向:没有声明 `NeedsApproval` 的能力不得调用审批队列(避免策略散落)。

## 6. 测试与日志

- 纯逻辑单测:`decide` 的 Auto/Ask 分支(默认 Ask)、队列顺序与计数、四种 `ApprovalOutcome`
  到 `CapabilityResult` 的映射、超时、请求作废时确认框关闭、"不再询问"先改设置再放行。
- 展示规则测试:控制字符替换。
- 门禁测试(§5.6)。
- 日志:`approval` 来源,记 capability/panel/outcome/耗时,不记 `detail`。
- 人工验收清单(GUI):弹框叠在 webview 之上;多请求排队;批准/拒绝/超时/GUI 退出各一遍;
  弹框期间终端输入焦点关闭后恢复。

## 7. 交给实现者决定

- 审批注册表的具体形态(trait 对象、函数表、还是每面板一个枚举分支),以及它放在哪个 crate。
  约束:不得让 `dozer-capability` 依赖 GUI。
- §5.4 里"GUI 如何得知请求已作废"的机制。
- `approval_overlay` 与 `confirm_overlay` 的代码复用程度。
- 确认框的具体视觉(沿用 ByteBoy2077 主题,金色只用于用户的动作按钮)。

## 8. 未决 / 风险

- **客户端的工具调用超时。** 审批最长要等 5 分钟,而有的 agent 客户端对 MCP 工具调用有
  自己的超时(例如 Codex 的 `tool_timeout_sec` 默认较短)。若客户端先超时,agent 会看到
  失败而确认框还开着——§5.4 的"作废即关闭"能收尾,但体验不好。**尚未逐家核实各客户端的
  默认值**,实现前要先查清楚并决定是否缩短等待时间或在文档里提示用户调大。
- Digger 对 `CapabilityErrorClass` 的穷尽匹配(§3)。
