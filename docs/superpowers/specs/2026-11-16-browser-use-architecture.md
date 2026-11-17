# Browser Use：浏览器面板的 agent 操作边界

> 状态：WebKit DOM 原型的历史实现记录。用户现已明确选择 Dozer 随包内嵌 CEF、Digger 保持 WebKit；后续迁移以 [CEF 设计规格](2026-11-16-dozer-cef-browser-use-design.md) 和[实施计划](../plans/2026-11-16-dozer-cef-browser-use.md) 为准。下文“选型校正”记录决定前的分析，不再代表 CEF 选型未定。

## 历史选型校正：当前代码是 WebKit 原型

本文件下面的链路描述对应本轮已写出的 WebKit DOM 操作原型，不代表已完成可靠 Browser Automation，也不表示已决定继续以 WebKit 作为自动化主后端。代码当前仍使用 wry/WKWebView；尚未实现 Chromium Provider 或 CEF 嵌入。

本轮原型实现前遗漏了既有 [Dozer v2 架构分析 §7.5.1、§18.7.2](../../dozer-v2/dozer-v2架构分析.md) 的 Provider 边界：交互浏览可复用系统 WebView；自动化能力规划为独立 Provider/sidecar，不应把交互 WebView 的轻量 DOM 操作等同于可靠自动化。既有文档还选择不随 Host 打包 Chromium。是否为了“面板内同一个页面由用户与 agent 共同操作”调整这一约束，需要明确选型，不能当成已经批准的内核替换。

后续设计需分别处理两种产品目标：

- **独立 Chromium 自动化会话**：由 sidecar 管理 Chromium/Chrome，用 Playwright 或其他受支持的自动化接口控制。这与既有 Provider 方向一致；页面、登录状态和生命周期属于该 Chromium 会话，与当前 WebKit 面板不是同一个会话，不能只同步 URL 就声称两者一致。
- **浏览器面板内的同一 Chromium 页面**：需要评估 CEF 等嵌入方案，以及原生子视图或离屏渲染、输入法/焦点、GPU/缩放、进程、profile、调试接口和 macOS 打包签名。wry 在 macOS 使用 WKWebView，不能靠改一个配置项切到 Chromium。CEF 是候选，尚未做可行性验收或选为正式依赖。

可以保留本轮的 MCP 会话解析、命令关联、稳定 tab 标识和错误语义。正式 Provider 接口还需要独立的 session/target 身份、能力声明和事件订阅；固定 DOM 脚本应归 WebKit 适配器，不能作为所有后端共用的执行契约。当前 GUI 聚焦项目轮询属于原型约束，不应成为独立 Chromium 自动化运行的前提。

选型依据：[Wry](https://docs.rs/wry/latest/wry/)、[CEF](https://github.com/chromiumembedded/cef)、[Playwright BrowserType](https://playwright.dev/docs/api/class-browsertype)、[Playwright 操作等待与检查](https://playwright.dev/docs/actionability)。Playwright 支持 WebKit 自动化，不等于可以接管任意现有的 WKWebView；通过 CDP 接入现有 Chromium 与 Playwright 自有协议连接也有能力差异。

## 原型目标与实现

先为 Dozer 的项目浏览器面板建立观察与操作闭环，沿用现有 WebPool 和用户的页面状态。桌面 Computer Use、外部浏览器连接属于后续独立能力。

```text
agent → dozer-mcp browser_use
             ↓ resolve session → project
        dozer-client / UDS
             ↓
        dozerd BrowserCommandBus
             ↓ GUI poll / result report
        GUI event loop → BrowserNative adapter
             ↓ WebPool.with_view
        wry / WKWebView → fixed DOM operation → callback
```

## 模块职责

- `dozer-browser-use`：动作、命令、结果、校验和固定 DOM 脚本。只依赖 serde/serde_json；MCP 消费方显式开启可选 `schema` feature。没有 GUI、daemon 或 MCP 运行时依赖。
- `dozer-core`：重新导出契约，在现有 Request/Reply 中增加 run/take/report 三种请求及两种应答。此次为增量协议，不改变既有工具结构。
- `dozer-client`：提供三种请求的类型化客户端。
- `dozerd::browser_commands`：内存队列、按项目隔离和串行化、请求关联、容量与期限。不持有页面或 GUI 状态。
- `dozer-panel-browser`：只增加按稳定 tab ID 查询/操作的状态接口，不引入协议、wry 或产品依赖。
- `dozer-app::browser_native::automation`：在 GUI 主线程处理标签页状态与原生句柄，回调解码后经事件循环回传结果。
- `dozer-mcp`：会话解析、参数 schema、feature gating、MCP 内容/错误映射。一个工具、类型化动作，避免把后端实现细节变成大量工具。

## 身份、生命周期与完成语义

MCP 调用者不能传 project_id；每次从自身会话重新解析。tab_id 属于项目内的稳定 ID，不采用可拖拽变化的 UI 下标。首页全局浏览器不归属于任何项目，因此不接受项目 agent 命令。

GUI 仅轮询当前聚焦项目。消费到命令后再次确认项目，项目已切换立即回 context_changed，避免误操作首页或另一项目中同 ID 的 tab。WebPool 现有 generation/epoch 守卫继续生效；脚本回调也检查原先的 generation。

观察结果使用 `performance.timeOrigin + location.href` 表示文档身份。click/fill/scroll 必须回传它，完整导航或 URL 变化后拒绝旧标识。这个标识用于防止常见导航竞态，不是 DOM revision：同一文档的动态列表变化仍可能使位置 selector 指向不同元素，agent 需要在操作前确认目标。第一版对 CSS selector 要求唯一匹配。

命令队列最多 32 个等待项，低于 daemon 普通连接容量，为 GUI 轮询/回报留出连接空间，同项目最多一个在途操作。daemon 设置 5 秒期限，超时移除等待者、待执行命令和在途标记；GUI 在执行前检查期限，DOM 脚本在真正执行时再次检查。等待 GUI 回报期间释放 daemon worker，避免完成请求被排队中的调用占满工作名额。结果必须匹配在途 request_id/project_id，迟到结果不再交付。

DOM 回调表示脚本执行完成；`dispatched` 表示动作已触发，不代表网络导航完成或业务成功。导航后再次 observe 检查 ready_state/URL/内容。超时可能发生在动作生效之后，协议不承诺撤销或 exactly-once，不自动重试。

## 页面边界

复用现有 `allows_browse_navigation` 策略；不新增页面 IPC、初始化桥或产品私有协议。只通过宿主单次脚本求值与返回值读取结果。agent 参数经 JSON 序列化进入固定操作函数，不接受任意 JavaScript。

观察最多返回 16,000 字符正文、100 个可交互元素，标记截断；DOM 回调结果上限 256 KiB。输入长度有界，不返回表单 value。fill 支持可写文本 input/textarea，通过原型 value setter 配合 input/change 兼容受控表单。click/fill 为合成 DOM 操作，不等价于真实用户输入。

第一版只处理顶层普通 DOM。iframe、Shadow DOM、截图、真实键鼠、选择框、文件上传、下载及导航完成订阅留作独立动作；需要时扩展共享动作契约与后端适配器，不把平台实现塞进 MCP server。

## 验证

- `cargo test -p dozer-browser-use -p dozer-mcp`：协议校验、结果解码、工具 schema、真实 UDS 的会话/项目路由及 GUI 回报、既有工具与安装回归。
- `cargo test -p dozerd --lib browser_commands`：项目隔离、串行化、重复请求、超时清理及迟到结果。
- `cargo test -p dozer-app --bin dozer browser_native::automation::tests`：稳定 tab ID、导航策略、标签页状态变更。
- `cargo check -p dozer-app -p dozer-panel-browser -p dozer-mcp -p dozerd`：完整接线编译。
- DOM fixture：`npm install --prefix /tmp/dozer-dom jsdom` 后运行 `NODE_PATH=/tmp/dozer-dom/node_modules node --test crates/dozer-browser-use/tests/dom-smoke.cjs`，验证 selector、输入事件、点击结果、截断及陈旧/过期拒绝；jsdom 不提供真实布局，不能代替 WebKit 验证。
- macOS 真实 WebKit 冒烟：从仓库根运行 `swift -module-cache-path /tmp/dozer-swift-cache crates/dozer-browser-use/tests/webkit-smoke.swift`，使用独立非持久 WKWebView，不打开窗口、不读写 Dozer 数据。受限执行沙箱无法启动 WebKit/LaunchServices 时此项不能完成，不能当作通过。

开发环境已有工作区外 target 目录，本次验证用 `CARGO_TARGET_DIR=/private/tmp/dozer-browser-use-target`，不修改构建配置。已有的本地依赖 patch 和 Cargo.lock 变动保留。
