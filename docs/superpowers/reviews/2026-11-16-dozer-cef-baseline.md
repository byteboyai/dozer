# T0 基线：Dozer 内嵌 CEF 迁移前的仓库、依赖、体积与原型盘点

日期：2026-11-16  
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md)  
对应计划：[Dozer 内嵌 CEF 与 Browser Use Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md) T0  
结论口径：**基线事实**。本文件不表示 CEF 已接入；T1 探针结果见
[feasibility 报告](2026-11-16-dozer-cef-feasibility.md)。

## 1. 采集环境

| 项 | 值 |
| --- | --- |
| 机器 | Apple Silicon（arm64），macOS 27.2.1 (26B131) |
| Rust 目标 | `aarch64-apple-darwin`（`~/.cargo/config.toml` 固定 `build.target`） |
| 共享 target 目录 | `/Users/chrischiang/Projects/CoralProjects/byteboy/target` |
| Cargo 源替换 | `rsproxy-sparse` 稀疏索引；`git-fetch-with-cli = true` |
| 构建包装 | `sccache-wrapper` |

## 2. 仓库与工作树快照（采集时）

| 仓库 | HEAD | 说明 |
| --- | --- | --- |
| dozer | `f2a31d3b6c705c982fbfeb7d521db606ca202bbf`（`main`，0.5.324） | 29 个已跟踪文件改动 + 未跟踪原型文件（见下） |
| bytehost | `386b65f4e8f2d976d7fa61e77c57f79aa07f4a7e`（`main`，tag `v0.4.23`） | 工作树干净 |
| digger | `fbfd07f2481aa4b1465137446a6628767bb0612c`（`main`） | 仅 `Cargo.lock` 改动 |
| byteui | `e33824578d0f6fa10f168657fe08d882ad6fadc4`（tag `v0.5.2`） | 1 个文件改动 |

Dozer 未提交内容分两类，**均不得被 T1 探针 reset/clean**：

- 已跟踪改动：`Cargo.lock`、`dozer-app/{app.rs,message.rs,update.rs,browser_native.rs,platform/window_events.rs,workspace/state.rs}`、
  `dozer-client/src/lib.rs`、`dozer-core/{Cargo.toml,src/lib.rs,src/protocol.rs}`、
  `dozer-mcp/{Cargo.toml,src/features.rs,src/server.rs,tests/*}`、`dozer-panel-browser/{state.rs,tabs.rs}`、
  `dozerd/{lib.rs,server.rs}`、`docs/user_guide/mcp.md`。
- 未跟踪原型：`crates/dozer-app/src/browser_native/`、`crates/dozer-browser-use/`、
  `crates/dozer-mcp/tests/browser_use.rs`、`crates/dozerd/src/browser_commands.rs`、
  本 spec/plan/architecture 文档。

本地 Cargo patch（`.cargo/config.toml`，不提交）：`byteui`、`bytegit`、以及 **bytehost 全部 crate** 指向
`../bytehost/crates/*`。因此本机 `Cargo.lock` 里的 bytehost 来源可能与发布 tag 不一致；**不得把本地 patch
产生的锁文件差异当发布内容**。Digger 的独立 checkout 不做同样的 patch 验收。

## 3. 共享库与依赖边界

- Digger 固定 `dozer-*` 库 tag `libs-2026-11-04a`、`bytehost-*` tag `v0.4.23`；`dozer-panel-browser` 在
  `crates/desktop` 的普通依赖里。
- Digger 浏览器路径：`crates/desktop/src/adapters/browser_native.rs` → `dozer-panel-browser` 状态 +
  `bytehost-desktop::web_child`（wry/WebKit）。**当前不含任何 CEF crate/feature**。
- `cargo tree -p dozer-panel-browser` 的闭包含 `iced_core/iced_widget/byteui/dozer-model`，**不含**
  `wry`、`winit`、`bytehost-desktop`、`dozer-core`、CEF。CEF 引入后必须保持这一结论（T2/T10 复测）。
- Dozer 安装包的 `dozer` 可执行文件当前链接 `WebKit.framework`（`otool -L`），属于预期：可信
  Preview/内容 WebView 继续使用 wry；不能用"仍有 WebKit 链接"判失败，也不能因此把 CEF 塞进面板库。

## 4. 安装包与体积基线

测量对象：`/Applications/Dozer AI Coder.app`（0.5.324，2026-11-14 构建，ad-hoc 签名，无 team id）。

| 项 | 实测 |
| --- | --- |
| bundle 总大小 | 91 MB |
| `Contents/MacOS` | 57 MB（dozer 44 MB、dozerd 9.4 MB、dozer-mcp 4.3 MB、dozer-hook 2.2 MB） |
| `Contents/Resources` | 34 MB（editor、plantuml-viewer、review-trace、todo-content 等 12 个目录 + 图标） |
| 文件数 | 377 |
| `Contents/Frameworks` | 不存在 |
| CEF Framework/helper | 不存在 |
| 签名 | `Signature=adhoc`，`TeamIdentifier=not set` |

注意：该包是**安装后的旧发布包**，不是本次工作树构建。T0 要求"不能调用自动 bump 的发布脚本仅为了测基线"，
本轮没有重新打 release 包；用同一台机器上的既有安装包作为体积对照起点。T1 探针自带最小 `.app` 的实测见
feasibility 报告。首启/暖启、1/5 tabs、空闲 CPU、稳定内存与崩溃恢复的对照表仍待 T1/T10 在同一构建口径下补齐
（见第 7 节"未验证"）。

## 5. 测试基线

在未改动的原型工作树上执行（2026-11-16）：

| 命令 | 结果 |
| --- | --- |
| `cargo test -p dozer-panel-browser` | 73 passed，0 failed |
| `cargo test -p dozer-mcp` | 70 passed，0 failed（含 `browser_use`、`default_product_golden`、`features_gating`、`quiet_mode`） |
| `cargo test -p dozer-app --bin dozer browser_native` | 12 passed，0 failed（1131 filtered out） |

既有编译警告（未作为失败处理）：`dozer-app` 31 warnings、`block v0.1.6` future-incompat。T10 的
fmt/clippy/i18n/边界脚本尚未在本轮运行，不能声称通过。

## 6. 现有 WebKit Browser Use 原型盘点（需要替换的部分）

证据文件：`crates/dozer-browser-use/src/{lib.rs,dom.js}`、`crates/dozer-app/src/browser_native/automation.rs`、
`crates/dozerd/src/browser_commands.rs`、`crates/dozer-core/src/protocol.rs`、`crates/dozer-mcp/src/server.rs`。

| 原语 | 现状 | CEF 迁移要求 |
| --- | --- | --- |
| `document_id` | 网页内 `performance.timeOrigin` 自报（`dom.js`） | 宿主维护的导航/loader/frame epoch，网页不能自报；完整导航/frame detach/renderer 重建即失效 |
| 输入 | 固定 `dom.js` 内 `HTMLElement.click()`、写 value 后 `dispatchEvent(input/change)` | 引擎坐标/输入（CEF/DevTools），处理滚动、遮挡、Retina、frame 与 IME |
| 超时 | 全局 `COMMAND_TIMEOUT_MS = 5_000`（daemon 统一预算） | 读/等待 10s、输入 10s、导航 30s、单次自动命令上限 60s；长任务用 operation 查询 |
| 结果大小 | `MAX_RESULT_BYTES = 256 KiB`，单帧 UDS 文本 | 观察 32 Ki 字符 / 200 元素分页；截图 8 MiB 走 image content 或 artifact 引用 |
| 请求语义 | `request_id` 重复即拒绝；超时无"结果未知"分类 | 有界幂等窗口、`unknown_after_dispatch`、先观察再重试 |
| 项目路由 | GUI 只轮询"聚焦项目"（`gui_command_project`），其他项目不消费 | 有界注册/租约，路由 GUI 当前持有的全部项目；关闭/重启/换代注销 |
| tab 身份 | `tab_id: usize` 为项目内 UI 计数器；关面板即销毁池 | 稳定 target ID + generation；隐藏/切 tab/切项目只 park，不销毁不重载 |
| 生命周期 | `Context` 变化即整池销毁重建；`sync` 对空 specs 直接销毁 | profile 与 target 解耦；关 tab 释放 target 保留 profile；项目切换保留后台 target |
| 跨源 frame | 不支持（只在 top-level 执行脚本） | 主 frame / 同源 / OOPIF；不可用时返回 frame 清单与原因 |
| Shadow DOM | 不支持 | open Shadow DOM 的定位与观察 |
| 截图/dialog/下载 | 不支持；下载一律拒绝 | B07–B09 按规格实现 |
| 事件 | `WebEvent` 桥线程 → 既有 `Message::Browser*` | 中立事件 + generation/序号过滤，drop 迟到事件 |
| 导航策略 | `bytehost_webview::browse` 白名单（保留） | CEF 导航/重定向/popup/frame 都走同一来源 |

## 7. 真实 CEF fixture 目录规划

不提交 SDK、不提交用户 profile、不调用真实账号。全部绑定回环地址并动态分配端口；测试结束清理进程、
socket 与临时目录。

```text
docs/superpowers/fixtures/            # 说明与用例（代码可放 crates/dozer-app/tests/fixtures）
  cef/
    main/                             # 主站：标题、可见正文、按钮、受控表单
    cross-origin/                      # 不同端口的 iframe（同源 / 跨源各一）
    shadow/                            # open Shadow DOM（含嵌套与 slot）
    spa/                               # history.pushState + 异步渲染元素
    login/                             # 持久 Cookie / session Cookie / LocalStorage / IndexedDB 保护页
    dialog/                            # alert/confirm/prompt/beforeunload、window.open popup
    files/                             # 上传选择、下载（含大文件/取消）
    slow/                              # 慢响应、导航超时、renderer crash（chrome://crash 替代页）
```

验收映射（B01–B12）与用例名在 T5/T6/T8 落地；本文件只冻结目录职责与隔离要求。

## 8. 未验证 / 需后续补齐

- 人工浏览基线（地址栏、前后退、刷新、书签、find、缩放、中文输入、复制粘贴、tab 拖拽、隐藏、滚动与
  表单保留）**尚未由本轮逐项录像/记录**；需要真实 GUI 人工执行。T1 探针只覆盖引擎侧（见 feasibility）。
- 首启/暖启、1/5 tabs、空闲 CPU、稳定内存、CEF 子进程数：待 T1 探针与 T9/T10 在同一构建口径采集。
  T1 已给出 `file:` 单页的空闲 CPU/内存与子进程数（见 feasibility 第 2 节），但**不是发布口径**。
- Release 压缩包大小：旧安装包 91 MB 只作对照；CEF 引入后的增量待 T9 实测。
- Digger 的独立 `cargo tree`/`otool`/bundle inventory：T2/T10 执行，本轮未跑 Digger 构建。

T1 探针结果：[feasibility 报告](2026-11-16-dozer-cef-feasibility.md)。Gate G1 未通过；
HTTP(S) renderer 与 sandbox 阻塞见该报告第 3 节。

## 9. 发布口径资源对照（2026-12-05，P5）

同 HEAD（0.5.382）、同机、同脚本口径的 CEF 与 WebKit 包对照已采集：安装体积 447.6 MB vs 98.8 MB，压缩 186.8 MB vs 38.3 MB，冷/暖启动约 1.9/0.87 s vs 2.0/1.0 s，1/5 tab RSS 合计 712/1210 MB vs 230/485 MB（RSS 相加重复计入共享页）。CEF 一侧空闲 CPU 1–3%、退出无残留。WebKit 侧的 CPU/进程归因不可靠，不作结论。CEF 一侧使用 mock password store。完整表、方法与限制见 [release-validation 报告](2026-11-16-dozer-cef-release-validation.md)。
