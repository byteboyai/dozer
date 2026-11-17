# T4 平台层交付：CEF runtime 与探针接入

日期：2026-11-17  
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md) §5  
对应计划：[Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md) T4  
前置：T1 §10、T2 契约、T3 profile

## 结论

CEF 平台机制已经从一次性探针**迁到 Bytehost 的独立可选 crate**，并继续通过真实引擎验收：

- `bytehost-browser-cef` 新增 `runtime`（feature `cef-runtime`）：CEF 初始化/退出、外部消息泵、
  按 scope 的 request context、原生 NSView child、target 生命周期、导航、DevTools 传输、事件映射；
- 探针 `spike/cef-browser-probe` 改为只做 winit 宿主 + JSONL 证据，不再自己实现 CEF 生命周期；
- 迁移后重新通过：sandbox 开启的 HTTP 主文档 + 跨源 iframe、DevTools 求值/frame 树/AX/截图、
  干净 shutdown；T3 profile fixture **10/10** 仍通过。

**Dozer GUI 还没有切到 CEF**：Dozer 仍不能合法消费这个 crate（Bytehost 尚无包含新 crate 的 tag，
且不允许提交本地 path patch）。本文件只记录平台层完成与剩余 GUI 工作，不把探针通过当成 T4 完成。

## 1. 新增 runtime API（`bytehost-browser-cef`）

```text
CefRuntime::initialize(CefRuntimeConfig) -> CefRuntime
CefRuntime::run_subprocess() -> Result<i32>        // helper 入口：sandbox → Framework → ExecuteProcess
CefRuntime::load_sandbox_library() -> bool         // 打包前 preflight，不启动 GUI/CEF
runtime.pump()                                     // 由宿主事件环调用，绝不从 CEF 线程泵
runtime.create_target(parent_nsview, scope, tab, url) -> TargetInfo
runtime.targets()
runtime.navigate / go_back / go_forward / reload / stop / resize / close_target
runtime.send_devtools(target, method, params_json) -> id
runtime.drain_events() / drain_devtools_results() / drain_devtools_events()
runtime.shutdown() -> ShutdownReport { remaining_targets, drain_ms, shutdown_ms }
```

实现要点：

- 整个 `CefRuntime` 基于 `Rc<RefCell<...>>`，**不是 Send/Sync**；CEF 回调只在 GUI 线程执行，
  从类型上阻止把句柄丢进 Tokio 工作线程。`PumpScheduler` 是唯一允许跨线程的回调，只负责唤醒。
- `CefRuntimeConfig.data_root` 派生 `browser/cef/profiles/...`，`root_cache_path` 设为
  `profiles/`（所有 scope 的公共祖先），每个 scope 一个 `CefRequestContext`（cache_path 为
  `profiles/{global,projects/<id>}`），`persist_session_cookies` 可控。
- 浏览器进程的默认 context 使用 `profiles/system`，避免与显式 Global scope 争同一目录。
- 事件翻译成 `bytehost-browser-core::EventEnvelope`（序号、时间、identity）：
  TargetCreated/Closed、NavigationStarted/Ready/Failed、Title/URL、ProviderUnavailable。
  `NavigationReady` 携带宿主维护的 `DocumentId`（`doc-<target>-<serial>`），不依赖网页自报。
- `send_devtools` 使用 `CefBrowserHost::SendDevToolsMessage`，结果/事件分别进入有界队列；
  不开放远程调试端口，也不把裸 CDP 暴露给产品 MCP。
- `shutdown` 先关闭 targets、泵到 `OnBeforeClose`（最多 5s），再清 observer/contexts 并
  `CefShutdown`，返回 drain/shutdown 两段耗时。

## 2. 迁移中确认的两个集成约束

1. **`CreateBrowser` 必须传非空 `BrowserSettings`**：传 `None` 时本机 CEF 156 返回 0，
   浏览器不创建；探针初版因此报 `CreateBrowser was rejected`。runtime 现在显式构造
   `BrowserSettings::default()`。
2. **`root_cache_path` 必须是所有 request-context cache 的公共祖先**：把 root 设成
   `profiles/system` 会让 `profiles/global` 被判为“不是 root 的后代”，CEF 回退到内存存储。
   现在 root = `profiles/`，default context cache = `profiles/system/cache`，scope context
   cache = `profiles/{global,projects/...}`。

这两条已写在 runtime 代码注释里；后续 tab/多 context 时不要改回。

## 3. 真实引擎证据（迁移后）

```bash
CEF_DIR=".cef-sdk/cef/156.0.30/cef_macos_aarch64" \
CEF_PATH=".cef-sdk/cef" \
spike/cef-browser-probe/scripts/build-app.sh
PROBE_EXIT_AFTER_MS=9000 \
bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain
```

2026-11-17 实测：

- `initialize {sandbox:true, provider:"cef-156.0.30", external_message_pump:1}`；
- `create_target {target:"target-1", generation:1}`；
- 主文档与跨源 iframe 均 `load_end`，`http_status=200`，document 为宿主生成 id；
- DevTools：`Page.enable`、`Network.enable`、`Runtime.evaluate`（页面 title/URL/正文）、
  `Page.getFrameTree`、`Target.getTargets`、`Accessibility.getFullAXTree`、`Page.captureScreenshot`
  均收到 `devtools_result`；截图写入 PNG；
- 退出 `shutdown_complete`，无 renderer watchdog。

T3 fixture 同命令重跑：`run-profile-fixture.sh --mock-keychain` 10/10 PASS（Cookie 含 session
Cookie、LocalStorage、IndexedDB 跨进程、新 profile 隔离）。

## 4. 仍未完成（T4 其余部分）

- **Dozer GUI 接入**：`browser_native` 仍用 WebKit/WebPool；需要 Bytehost 发布 tag 后，在
  `dozer-app` 增加显式 CEF feature/依赖，接浏览器面板的 tab/地址栏/几何/事件，替换手动浏览。
  不能在 Dozer 内复制一份 CEF 生命周期。
- **多 tab/target**：runtime 当前同一时刻只支持一个可见 target（事件按 “active target” 归属）。
  T4 需要按 `Browser::identifier()` 建 target 表、每 tab 一个 client/surface，并处理 reorder/close。
- **几何与输入**：地址栏/find/书签侧栏后的矩形、Retina/缩放、遮挡、焦点、tab drag、IME、
  系统 Edit 菜单与复制粘贴尚未接。
- **隐藏/切项目**：park/unpark 与后台 target 保活尚未在 GUI 层验证。
- **用户接管/来源区分**、popup/dialog、按 scope 清理、真实 Keychain、正式签名/公证仍在
  T6/T7/T9。
- 探针日志与截图在 `/tmp/dozer-cef-probe.*`，不是长期 CI 产物；T8/T10 需要固定 runner 归档。

## 5. 下一步

1. Bytehost 发布包含 `bytehost-browser-core`/`bytehost-browser-cef` 的快照 tag（`cef-runtime`
   仍为可选 feature），Dozer 按 tag 消费，删除 v2 镜像类型。
2. Dozer 增加 `cef-browser` feature（默认关），先接 Global 单 tab + 项目单 tab：
   创建 target、地址栏导航、标题/URL/loading、关闭/切换、几何同步；WebKit 浏览器保留为
   显式对照后端但不能冒充正式能力。
3. 多 target 化 runtime（按 browser id），再做隐藏/切项目 park/unpark、输入/IME 与用户接管。
