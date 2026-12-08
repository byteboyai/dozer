# Dozer 内嵌 CEF 与 Browser Use Implementation Plan

> **归档说明（2026-12-05）：** 这是总览计划在拆分前的完整原文（逐字拷贝），含 2026-11-19 至 2026-12-05 的全部状态叙述、T0–T10 任务正文与交接记录。**不再更新。** 现行总览见 [2026-11-16-dozer-cef-browser-use.md](2026-11-16-dozer-cef-browser-use.md)。尚未写成子计划的 P3/P4/P6，其任务正文以本文件的 T6/T7/T8/T10 小节为准。


日期：2026-11-16；状态复核：2026-12-04

状态（全文 100 个 checkbox 只勾了 8 个，且全部集中在 T1 的解阻塞复核小节；G1/G2/G3/G4 均未通过）：
T0 部分完成；T1 开发路径通过、**G1 未通过**；T2 契约已落地，v2 执行链路已由 T5/T7 接通；
T3 部分完成（**2026-12-04 bisection 已撤回 B12「11/11」里的两项 Cookie 结论**：0.5.374 与
0.5.382 在 no-mock 下跨 GUI 重启均为 `cookie:none`，退出方式、Cookie 来源（HTTP vs JS）、
版本与 bundle 路径均已排除；mock 下 tab park/unpark 与项目 A/B 隔离 23/23；真实 Keychain 的
Cookie 跨重启仍需真实 `HOME` 或可访问 Keychain 的环境复测，详见下方 2026-12-04 节）；
T4 CEF 面板与多 target 可用、**G2 未通过**；T5 部分完成（observe/refs/locator 与
引擎输入已通；同源/跨源(同进程)/嵌套 frame 由 `FrameList` 真机 24/24 覆盖，depth-1 跨 frame
click/fill 已通；2026-12-05 补齐 hover/type/press_key/check/select/scroll 与 click 的
click_count/button，真机 48/48；**OOPIF 被 CEF 平台阻塞**，drag、条件等待、depth>1 输入与
frame 内 ref 未做）；
T6 的 B07 截图已过真机像素
验收（viewport/full-page/JPEG/预算/隐藏 target，31/31），element / 同进程 iframe 内元素 /
导航中截图也已过（18/18），OOPIF 内元素未接；B08
对话框/popup 已过真机验收（25/25，依赖 bytehost v0.4.29），B10 诊断已过真机验收
（17/17，依赖 bytehost v0.4.30），B09 上传下载已过真机验收（17/17，依赖
bytehost v0.4.31），进行中下载取消追加真机 15/15（2026-11-30）；T7 大部分落地
（后台路由、operation 查询/取消/幂等、接管与等待用户），MCP click/fill 已暴露
ref/role/name/label/text（2026-11-30），2026-12-05 补齐 hover/type/press_key/check/
select/scroll 与 click_count/button（真机 48/48），drag 与条件等待仍未做；
T8 分层矩阵已建、**G3 未通过**；T9 只有 SDK manifest 与开发包基础，Developer ID/公证按 A18
裁决**永久阻塞**（见该切片注记）；T10 未做。

唯一对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md)

## 2026-11-19 阻塞解除候选（2026-11-20 平台验收与发布通过，待 App 验收）

本轮已实现多 retained target、创建失败后继续隐藏/几何同步、错误去重与重试退避；
observe 增加 loading 检查、2 秒宿主读取期限、迟到结果清理，daemon/client 采用分类预算并
区分 dispatched 写操作的结果未知。v2 operation 查询/取消、后台路由与用户接管首片已成
（接管见 [§11](../reviews/2026-11-20-browser-v2-observe-bridge.md)）；等待用户触发、接管 UI
与硬件输入仍属 T7。

Bytehost **v0.4.28 已经用户确认后发布**，指向 `8294f4463a75f2d00c1f023479f024c7dc8896db`。
Dozer 与探针清单/锁文件均钉该版本；在无 path patch 的 checkout、清空 Bytehost 对象的新
Cargo 缓存中，已从 GitHub 重新获取并通过带 cef-browser 的 --locked 解析，两个浏览器 crate
均来自远端 v0.4.28。工作区本地配置中的两个旧浏览器 path 覆盖已移除，其他联调配置保留。
当前安装 App 未替换，原运行版本的阻塞不会因源码变更自动消失。

17 项宿主浏览器测试、18 项 Bytehost core/cef 测试、2 项 broker 生命周期测试通过，
客户端/契约与 i18n/面板边界检查通过；候选 App/探针开发 bundle 已构建验签。
四 target/三 scope/单页关闭的真实引擎 fixture 及 mock/system Keychain 区分已加入，
2026-11-20 用户完成两轮桌面复跑：首轮暴露截图与 6 秒固定退出的探针时序问题，修正后
第二轮 **multi-mock / multi-system / login-mock / login-system 严格 4/4 通过**，包括 PNG
截图、四 target/三 scope/单页关闭、真实 Keychain 登录跨重启与新 profile 隔离，均零残留退出。
[归档摘要](../reviews/2026-11-20-cef-blocker-acceptance.json)记录候选提交与证据边界。
**平台多 target 和探针真实 Keychain 阻塞已验证解除，v0.4.28 已发布并验证远端消费。2026-11-20
已在从 v0.4.28 构建的 0.5.337 上完成 App‑MCP 回归：多 tab 创建/后台读取/关闭、慢导航
`page_not_ready`（0.35s，替代 5s timeout）、导航中关闭、真实 Keychain 登录 + Cmd+Q flush +
重启保持均通过（见 [阻塞修复记录](../reviews/2026-11-19-dozer-cef-blocker-fixes.md) 末节）。
完整 G1/G2 人工矩阵（IME/wry 同窗/切项目/表单保活）仍未通过，不能把平台探针或 App‑MCP
通过扩大为产品整体完成。**

- **T7 首片（2026-11-20）**：MCP 新增 `browser_use {"action":{"kind":"observe_v2"}}`，宿主用
  NavigationReady 维护 document id、生成 snapshot id，执行 v2 观察脚本 + `decode_observation`，
  再拉 CDP AX 树挂 `accessibility`；refs/frame/viewport 随结果返回（refs 尚不能直接 click/fill）。
  17 项 browser_native 与 17+10 browser-use 测试通过，0.5.340 已安装。2026-11-21 用新增的
  `DOZER_STATE_DIR` 在隔离 daemon + GUI + MCP 中实测通过：返回 target/document/snapshot、
  frames（含同源 iframe）、7 个带 refs 的 elements、AX 节点与 viewport；未触碰用户会话。
  日常实例仍连 11-17 启动的旧 dozerd，需正常重启后加载新动作。2026-11-21 追加 refs 驱动的
  `click_ref`/`fill_ref`：宿主校验 target/generation/document/最后一次 snapshot，页面 locator
  校验连通/可见/可写，文本仍走 CDP `Input.insertText`；`browser_native::` 18/18。隔离第二实例
  的 HTTP 导航在当前环境不启动（about:blank 正常、主实例正常），ref 动作 e2e 未验。v2 原生 wire、
  operation/取消、后台路由已成；2026-11-22 原生 v2 click/fill（CSS locator）在隔离实例
  `file://` fixture 上 16/16 通过（计数、fill+submit、禁用态分类），并修复了 `browser_v2_*`
  工具漏登记 `McpFeatures` 导致的 `-32602 tool not found`；2026-11-30 MCP click/fill 已接受
  `element`（observe 原样返回的 ref）、`role`+`name`、`label`、`locator_text`；真实引擎
  23/23，并修复了原生 v2 observe 未登记 snapshot、导致所有 ref 立即 stale 的缺陷；其余输入
  动作仍未暴露。
  2026-11-22 用户接管首片：`takeover` 状态机 + AppKit 真实输入监视 + 写命令门控/取消，隔离实例
  21/21（合成 AppKit 事件；无硬件输入/Accessibility 权限）。随后补 `AwaitingUser`：密码/CAPTCHA
  只读探测、登录页 observe 不解锁、离页自动清除，以及面板状态 chip + “交还 Agent”按钮；隔离
  26/26。面板 chip/按钮无视觉/点击 e2e（环境无 Screen Recording/Accessibility），在飞写入取消
  的竞态 e2e 仍未做。2026-11-22 追加真实 UDS 压力：24 并发（修复 400ms 轮询饥饿，忙时
  25ms）、重复 request_id 只执行一次、取消/查询、未知项目即时 `project_unavailable`，隔离
  34/34；随后加 GUI 消失/项目不再轮询的即时失败（500ms 清理、stale 2s，约 2.5s 返回
  `project_unavailable`），35/35；再给 target_id 加进程实例前缀，GUI 重启后旧 ref 必然
  `target_unavailable`，40/40；reap 再区分 GUI 离线（`provider_unavailable`）与项目关闭
  （`project_unavailable`），41/41。仍未验：已派发请求的回收、GUI 实例 lease/operation 层
  校验、首次轮询窗口与系统 UI。见
  [T7 首片记录](../reviews/2026-11-20-browser-v2-observe-bridge.md) §10–§16。

- **T5 两片已落地（2026-11-20）**：`dozer-browser-use` 新增固定 v2 observe 脚本（可见正文、
  交互元素/role/name、open Shadow DOM、frame 清单、viewport、限制/截断）与宿主身份盖章解码，
  真实 CEF fixture 13/13；legacy selector 的 click/fill/scroll 已改为 CDP `Input.*` 真实引擎输入
  （fill 用 `Input.insertText`），App‑MCP 实测计数、提交、禁用/歧义/过期文档与滚动均符合预期；
  snapshot refs 与 v2 locator（role/name、label、text、CSS）已在真实引擎 fixture 8/8 通过，
  `validate_ref` 在副作用前校验 target/generation/frame/document/snapshot。观察已加入同源
  iframe 元素（frame token 参与 document id）与 CEF AX 树（role/name/state，真实报告解码通过），
  locator 可遍历 iframe 并给出主视口坐标。refs 的 T7 产品请求路径已有首版：原生 v2 wire
  （UDS `RunBrowserV2`、daemon `BrowserV2Bus`、GUI Observe/TabList、MCP
  `browser_v2_targets`/`browser_v2_observe`）在隔离实例 about:blank 8/8；随后补了 operation
  查询/取消与幂等（有界完成缓存、Running/Cancelled、未知 id 分类，MCP
  `browser_v2_operation`/`browser_v2_cancel`，隔离实例 11/11）。v2 后台项目路由已接：轮询所有
  打开项目、`run_v2` 按 scope 查找 retained target；无挂起项目仍报 target_unavailable。仍缺
  长 operation/进度，后台成功路径缺 e2e（无法自动切项目）；用户接管首片
  （状态机/门控/取消/AppKit 输入）与等待用户/面板入口已有隔离 26/26，但硬件输入、
  面板按钮点击与 CAPTCHA 启发式未验，
  refs 动作的产品入口已从仅 CSS 扩到 element/role/name/label/text（2026-11-30，MCP
  `browser_v2_click`/`browser_v2_fill`，真实引擎 23/23；见
  [v2 observe 桥 §17](../reviews/2026-11-20-browser-v2-observe-bridge.md)），2026-12-05 又补齐
  hover/type/press_key/check/select/scroll 与 click 的 click_count/button，但 drag、iframe 内
  ref 与条件等待仍未做。仍缺嵌套 iframe/每 frame AX/OOPIF 与条件等待，T5 未完成。见
  [T5 记录](../reviews/2026-11-20-browser-observe-v2-t5-slice.md)。

- **2026-11-29 两处产品修复（均属 G2/T4 缺陷修复，不改变任何 gate 结论）**：
  1. 焦点路由（`a57762b3`，0.5.380）：左键焦点路由把整个 Web 面板列当成 webview 内容，
     点 tab 条或地址栏会把键盘焦点交给 webview，地址栏因此收不到输入与 Cmd+V。新增
     `webview_geometry::point_in_browser_content`，按真实内容矩形（其起点本就在 chrome
     之下）做纵向命中判定，矩形外的按压路由回窗口（iced）。证据层级 **unit**
     （`crates/dozer-app/src/webview_geometry.rs` 的 `point_in_browser_content_excludes_the_iced_chrome`）；
     **无人工 GUI 验收**，G2 的 IME/Edit/复制粘贴/wry 同窗矩阵仍未通过。
  2. `target=_blank` 与 popup（`a7ad93be`，0.5.381，依赖 bytehost v0.4.33）：CEF 面板原先
     没有从页面 new-tab/new-window 请求到面板 tab 的路径——`on_open_urlfrom_tab` 返回 0
     使 CEF 打开不受追踪的原生 tab，`window.open` 被拦截并记录却从不浮出，点新闻标题
     因此毫无反应。现由 v0.4.33 的 `BrowserEvent::NewTabRequested` 统一上报，`cef.rs`
     转发到 `Message::BrowserNewWindow`，复用 WebKit 后端既有的 OpenUrl 路径。证据层级
     **仅实现**（6 行 + 依赖 bump，无 fixture/测试）；对应 T4「popup 等真实事件」与
     T6/B08「popup/new-window/opener 映射」，两项仍保持未完成/「部分」。

  这两条提交在本文件 2026-11-27 那次状态复核之后产生，2026-11-30 回填；未据此勾选任何
  checkbox，也未改动 B01–B12 矩阵。

- **2026-11-30 MCP v2 输入定位扩展（T5/T7 切片，不改变 gate 结论）**：
  `browser_v2_click`/`browser_v2_fill` 从仅 CSS 扩为 `css`/`element`/`role`+`name`/
  `label`/`locator_text` 五选一；`element` 直接接受 `browser_v2_observe` 的
  `elements[].element`，并自带 target/generation，传了不匹配的 target pair 会在 MCP 层拒绝。
  真实引擎测试同时暴露并修复了一个更基础的缺陷：原生 v2 observe（`finish_native_ax`）没有把
  snapshot 写入 `last_snapshot`（legacy `observe_v2` 桥才写），导致 `browser_v2_observe`
  返回的 ref 立即 `stale_document`。2026-11-30 修复轮把两处完成分支收敛到
  `complete_native_observation()`，函数内唯一写 `last_snapshot`，并加单测覆盖记录路径；
  `browser_native` = **25/25**。证据层级：MCP 定位映射与空白/半 target 拒绝为
  **集成测试 5 项**（`crates/dozer-mcp/tests/browser_v2_input.rs`）；`last_snapshot` 为
  **单测 1 项 + 真实引擎 23/23**（干净提交 `558eadc9`，脚本已入仓
  `scripts/cef/run-v2-locators-acceptance.py`，证据
  `/private/tmp/dozer-v2-locators-state-evidence/results.json`）。`target_id`/`generation`
  成对守卫位于共用的 `resolve_v2_target()`，因此同样约束 observe/screenshot/diagnostics/
  frames/upload，不只 click/fill；此前半对 target 会静默落到 active tab。2026-12-05 补齐
  hover/type/press_key/check/select/scroll 与 click 的 `click_count`/`button`（真机 48/48），
  drag、ref 仍限主 frame，故 T5/T7 仍未完成。复核与闭合记录见
  [2026-11-30 复核](../reviews/2026-11-30-browser-v2-mcp-locators.md) 与
  [修复工单](../reviews/2026-11-30-browser-v2-mcp-locators-fixes.md)。

- **2026-11-30 B09 进行中下载取消（T6/T8 切片，不改变 gate 结论）**：
  新增并提交 `scripts/cef/run-b09-download-cancel-acceptance.py`。隔离实例在干净提交
  `22135743` 上 **15/15**：16 MiB 慢速附件进入 `in_progress` 且已有字节，MCP cancel 后
  异步变为 `canceled`、部分字节保留且不留下完整文件；页面仍可 observe，后续小下载仍完成，
  未知 id 与已完成 cancel 均干净失败。证据
  `/private/tmp/dozer-b09-cancel-state-evidence/results.json`
  （`started_at=2026-11-30T08:48:31Z`，`git_dirty=false`）。面板按钮/系统下载 UI 的人工
  取消、原生选择器、真实站点仍未验，B09 仍为「部分」。

- **2026-11-30 B12 tab park/unpark 与项目 A/B 隔离（T3/T8 切片，不改变 gate 结论）**：
  新增并提交 `scripts/cef/run-b12-park-scope-acceptance.py`。干净提交 `71ab4d96` 上
  **23/23**（默认 `--use-mock-keychain`）：填表+滚动后开第二 tab、切走/切回两轮，未提交
  值、scroll、target/document 不变，关第二 tab 不影响 tab 0；项目 1 的 A 与项目 2 的 B
  在 localStorage/IndexedDB/Cookie 上跨重启互不可见，profile 目录分离。
  **不加 mock 时** Cookie 跨 GUI 重启为 `cookie:none`、`profiles/project-pN/Cookies` 无行，
  `dozer-cef.log` 报 `Encryption is not available`（OSCrypt/Keychain）；用 AppKit graceful
  quit 与 `/Applications` signed 0.5.381 bundle 复跑结果相同，说明是 ad-hoc/隔离环境的
  Keychain 限制，不是 profile/scope 失败。**（2026-12-03 复核：这句「不是 profile/scope
  失败」所依据的 signed-bundle 复跑实为 20/21，失败项恰是 `project 2 starts with a fresh
  profile`，且 `git_dirty=true`、二进制旧于源码，结论不成立，见下方第 2 条。）**真实 Keychain
  的 Cookie 跨重启仍需在可访问 Keychain 的环境复测，B12 保持「部分」。
  证据 `/private/tmp/dozer-b12-park-scope-state-evidence/results.json`
  （`started_at=2026-12-01T02:04:59Z`，`git_dirty=false`）。GUI 内切项目/隐藏面板 park、
  Global scope、关闭/重开 tab（新导航）、降级/回滚与 scope 清理 UI 仍未验。

- **2026-12-01 0.5.382 ad-hoc 构建并安装**：`DOZER_CEF=1 scripts/build-macos-app.sh
  release` 自动 bump 到 `0.5.382`（CFBundleVersion `412`），通过 i18n/资源检查，release
  配置含 CEF Framework 与五类 helper，ad-hoc 签名；已替换
  `/Applications/Dozer AI Coder.app` 并启动，日志确认 `version="0.5.382"`。未公证、未打
  tag、未推送；G4 的正式签名状态不变，T9/T10 仍未完成。

- **2026-12-03 状态复核（只读审计；未改生产代码、未勾选任何 checkbox、未改 B01–B12 矩阵）**：
  审计范围 `a07f0a57..HEAD`——**零生产 Rust 改动**，只有 B09/B12 两个验收脚本、台账与版本号；
  `b617dc47`→`21893ac8`（MCP v2 locators）已由两份复核覆盖，不重复审。四条待处理项：

  1. **B12 Cookie 根因并未闭合**。台账同一行并存「持久化真机 11/11（0.5.374）：持久 Cookie
     跨 GUI 重启保留」与「不加 mock 时 Cookie 跨重启为 `cookie:none`」；两次同为 ad-hoc +
     隔离 `HOME`/`STATE`、同为 CEF 156.0.30，故「ad-hoc/隔离环境的 Keychain 限制」不足以解释
     差异——若纯属环境限制，0.5.374 那次也应失败。
     **已排除**：bytehost `v0.4.32`→`v0.4.33`（`a7ad93be`，进 0.5.381）——本地 cargo 缓存中两个
     tag 的 checkout 都在，直接 diff 仅 `bytehost-browser-cef/src/runtime.rs` 与
     `bytehost-browser-core/src/event.rs` 两个源文件变化，内容全为
     `target=_blank`/popup → `BrowserEvent::NewTabRequested`，对
     `cookie|oscrypt|password|cache_path|persist` 的匹配为 **0 处**；CEF 版本全程 156.0.30
     未变；dozer 与 bytehost 生产代码中 mock-keychain / password-store / OSCrypt 设置为
     **0 处**（`--use-mock-keychain` 只在验收脚本与 `spike/cef-browser-probe`，经 cef-rs
     `args::Args::new()` 捕获 argv 生效，故该开关确实有效）。
     **未排除且最可能是真因的是退出方式**：产出 11/11 的
     `/private/tmp/dozer_b12_persistence_acceptance.py` 用裸 `gui.terminate()`（SIGTERM）重启，
     而 `scripts/cef/run-b12-park-scope-acceptance.py` 的 `stop_gui()` 注释明确「SIGTERM 绕过
     winit 的 `exiting`，CEF 不会 flush cookie store」，故改用 AppKit graceful quit + 5 秒
     flush。**方法更差的一次通过、方法更严谨的一次失败**，说明两次至少有一次测的不是它声称的
     东西（例如 HTTP `Set-Cookie: Max-Age=86400` 与页面 JS 写 cookie 在 OSCrypt 是否介入上不同）。
     **双向 bisection（新脚本 × 0.5.374 包、旧脚本 × 0.5.381）从未做过**；且旧脚本从未入仓，
     11/11 现已不可复现。反向旁证：
     [T3 profile 复核](../reviews/2026-11-17-browser-profile-t3.md) 早在 11-17 就记录 Cookie
     持久化是在 **mock Keychain** 下验证的，即 mock 依赖比 11/11 早两周，**11/11 的 no-mock
     结果才是离群值**。
     **动作**：补做 bisection 之前，B12 矩阵不得同时保留上述两句——要么撤回/限定 11/11 的
     Cookie 部分，要么按真实回归立项。`5893756e` 的「close the B12 cookie root cause」超出
     证据：已闭合的是「加 mock password store 测试能过」，不是「为什么不加 mock 会失败」。
     **2026-12-04 已执行**：bisection 完成，11/11 的两项 Cookie 结论撤回；见下方
     2026-12-04 节第 3 条。

  2. **被引用的 signed-bundle 诊断本身不合格**。
     `/private/tmp/dozer-b12-signed-evidence/results.json` 被用来论证「不是 profile/scope
     失败」，但其实际为 `passed 20 / total 21`，**失败项恰是
     `project 2 starts with a fresh profile`**（detail 为空 = `await_text` 15 秒超时，页面根本
     未渲染），且 `git_dirty=true`、
     `binaries_newer_than_sources={dozer:false, dozer_mcp:false}`（二进制旧于被认证的源码），
     三点均未在台账披露。项目 2 隔离检查失败的运行无法支撑关于 scope 的结论。
     对照同周期的 B09 证据 `/private/tmp/dozer-b09-cancel-state-evidence/results.json`
     （15/15、`git_dirty=false`、`newer=true/true`、commit 正是新增该脚本的 `22135743`）——
     纪律标准是存在且被遵守的，仅此份未达。
     **动作**：干净树 + 最新二进制重跑，披露通过数，再重新推导或撤掉该结论。
     **2026-12-04 已重跑**：`/Applications` 0.5.382 + 新脚本 = **23/23**（干净树，披露
     `binaries_newer_than_sources.doze=false` 为注释级源码差异、`ALLOW_STALE_BINARY=1`）；
     原 20/21 的 scope 推论可重新成立，见下方 2026-12-04 节第 3 条。

  3. **归因混淆了两个独立变量**。「ad-hoc/隔离环境的 Keychain/OSCrypt 限制」把 (a) ad-hoc
     签名身份与 (b) 临时 `HOME`（无 login keychain）当成同一件事；signed-bundle 那次只换了包、
     `HOME` 仍是隔离的，无法区分二者。仓库中唯一的干净数据点——
     [scope/observe 修复记录](../reviews/2026-11-17-browser-scope-and-observe-fixes.md)
     2026-11-19 节：正式安装 App + 真实 Keychain，0.5.336 登录保持**通过**——指向 (b)。
     这会改变待办性质：复测所需的可能不是签名环境，而是一个真实 `HOME`。台账诚实拒绝把真实
     Keychain 路径标为通过，这点保留。**2026-12-04**：仍是剩余项——本轮 6 次运行全部使用隔离
     `HOME`，没有分离 ad-hoc 身份与 Keychain 可用性。

  4. **发版时门禁仍是红的**（0.5.382 已装入 `/Applications`）：`cargo fmt --check` 失败于
     `crates/dozer-app/src/webview_geometry.rs:1150`；`scripts/check-log-scope.sh` 报 3 处裸
     `eprintln!`（`crates/dozer-app/src/bin/cef_helper.rs:9`、
     `crates/dozer-app/src/browser_native/cef.rs:944`、`:960`）；`scripts/check-host-deps.sh`
     ok（9 个业务 crate）。前两者在
     [v2 locators 复核](../reviews/2026-11-30-browser-v2-mcp-locators.md) §7 已作为既存问题
     披露并明确延后（分别归因 `a57762b3` / `6eb49ffc`），对那个切片是正确判断；但此后
     0.5.379→0.5.382 四个版本无人接手，而 fmt 那条是两行的机械修复。`fmt --check` 长期为红的
     仓库无法再拿 fmt 当新代码的门禁。
     **2026-12-04 已修复**（`f479d6b1`）：三处门禁全绿，并顺带修掉
     `check_panel_boundary.py` 里 `a57762b3` 引入的 R-FOCUS 基线 +1；见下方 2026-12-04 节
     第 1 条。

  本轮值得保留的做法：B09 与 park-scope 两份证据的纪律（dirty 标记 +
  `binaries_newer_than_sources` + commit 对应）是范式；`stop_gui()` 里 SIGTERM 与 AppKit 的
  注释属于该写进代码的硬知识；台账行内直接标注「mock password store」、脚本留
  `DOZER_B12_APP_ARGS` 逃生口、拒绝把真实 Keychain 标为通过，都是诚实的；被冻结的
  `stale_snapshot`/`stale_document` 反置也未被顺手「修好」。

- **2026-12-04 门禁修复与 B12 Cookie bisection（不改任何 gate 结论）**：

  1. **发版门禁修绿**（`f479d6b1`）：`cargo fmt --check` 现在干净（`webview_geometry.rs`
     测试调用的机械换行）；`scripts/check-log-scope.sh` 的 3 处裸 `eprintln!` 改为
     `// cli-output`（CEF helper 子进程入口、CEF shutdown 失败退出路径；后者把日志与 stderr
     收敛到同一个 `message` binding）；运行 `check_panel_boundary.py` 时发现 `a57762b3` 把
     R-FOCUS-PRODUCT-KEYS 从 25 推到 26，改为「点浏览器 chrome 与点空白列」共用一个
     `iced_focus` 闭包后回到基线 25。`check-i18n`、`check-host-deps`、`check-shared-deps`
     同时为绿；`cargo test -p dozer-app --features cef-browser` = **1157 passed / 2 ignored**，
     `browser_native` = **25/25**。
  2. **可复现的 no-bump 构建**：`scripts/build-macos-app.sh` 新增 `DOZER_SKIP_BUMP=1`
     （release 验证构建不再自动 patch+1）。本轮 HEAD 0.5.382 dev bundle 用它重建并验签；
     `/Applications` 未替换。
  3. **B12 Cookie bisection 完成**（脚本 `e99e1208` 新增 `DOZER_B12_EXIT=sigterm|graceful`
     与 HTTP/JS 双 Cookie 断言；干净树 `77cc4021`，6 次运行（C 为诊断轮，`git_dirty=true`），
     矩阵见 [T8 验收 2026-12-04 节](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)）：
     - 0.5.382 + mock = **23/23**；0.5.382 no-mock graceful = 21/23；0.5.382 no-mock
       SIGTERM = 21/23；**0.5.374（`1e016580` 独立重建）= 21/23**。三次失败都只是
       `cookie:none`/`jsck:none`，localStorage/IndexedDB 均保留。
     - `/Applications` 0.5.382 用新脚本 + mock 重跑 = **23/23**，no-mock = 21/23（同样只有
       Cookie 两项）；`project 2 starts with a fresh profile` 通过，原 20/21 的 scope 推论在
       披露 `binaries_newer_than_sources.doze=false`（仅注释级源码差异、
       `ALLOW_STALE_BINARY=1`）后可重新成立。最新二进制另由干净 HEAD 构建的 dev bundle
       23/23 覆盖。
     - 因此**版本、退出方式、Cookie 来源、bundle 路径都不是差异来源**；11/11 的两项 Cookie
       结论**撤回**（旧脚本未入仓、不可复现）。剩余变量是 Keychain 可用性（真实 `HOME` vs
       隔离 `HOME`、ad-hoc 身份），仍未验。
     - **硬教训（务必保留）**：首次重建 0.5.374 时把两个 checkout 指向同一个
       `CARGO_TARGET_DIR`，cargo 把新 checkout 的 `dozer-app`/`dozer-browser-use` 判成
       Fresh，产出了 `Info.plist=0.5.374` 但含 0.5.378 B07 字符串的**混合包**（靠
       `strings` 校验才发现）。旧包必须在独立 target 目录构建并做产物特征校验；该次运行
       （`/private/tmp/b12-374-nomock-evidence`，`git_dirty=true`）已作废，正式证据是
       `/private/tmp/b12-374-nomock3-evidence/results.json`。
  4. 本轮**未勾选任何 checkbox、未改 B01–B12 的通过状态、未 bump 产品版本、未发布 tag、
     未替换 `/Applications`**；G1/G2/G3/G4 结论不变。

- **2026-12-05 v2 输入动作（T5/T7 切片，不改变 gate 结论）**：`c22e7234` + `6e8a78d1`。

  - **已接**：宿主 `NativeInputAction` 新增 Hover、Type（追加 + 可选 submit）、PressKey
    （单键/组合键、可先聚焦元素）、Check（已是目标态不点击；radio 不能取消）、SelectOption
    （按 `<select>` 自身的 selected/input/change 语义，单选多值/未知值失败）、Scroll（页面或
    元素容器）；Click 接受 `click_count` 1..=3 与 left/right/middle。MCP 新增
    `browser_v2_hover`/`type`/`press_key`/`check`/`select`/`scroll`，`browser_v2_click` 增加
    `click_count`/`button`；无定位的 press_key/scroll 走页面级路径，仍然过 target/document
    校验与接管门控。locator 回复新增 checked/options/values/multiple/selector，宿主现在把页面
    的具体 locator 错误文本返回给调用方，不再只给「The page rejected the target」。
  - **证据层级**：MCP/参数映射与半 target/形状拒绝为 `browser_v2_input.rs` **10 项集成测试**；
    键位解析（Meta/Shift 组合、Enter/Tab/Arrow/字母/数字、未知键拒绝）与
    checked/options/selector 解码、select 脚本为 **host/unit**；真实引擎
    `scripts/cef/run-v2-locators-acceptance.py` 在干净提交 `466a330b` 上 **48/48**
    （0.5.382，`git_dirty=false`，`binaries_newer_than_sources` 两项 true；证据
    `/private/tmp/v2-input-final-evidence/results.json`）。真机覆盖：双击计数、右键
    contextmenu、hover mouseenter、type 两次追加不覆盖、字符/Enter keydown、页面级 Escape、
    check 设/取消/重复不翻转/非 checkbox 拒绝、select 改值/单选多值/未知值、页面滚动与容器
    滚动。
  - **仍未做**：drag、显式条件等待（B06）、iframe 内 ref、OOPIF、多选 `<select>` 的真机项、
    click 的 modifier 组合与 hover 保持期。T5/T7 仍未完成。
  - **验收脚本硬化**：v2 locators 脚本在首次 navigate 前等 legacy tab 队列就绪并对导航重试
    （B12 同款探针）；把隔离布局的 `left_collapsed`/`right_collapsed` 强制为 false——用户真实
    布局若收起了左栏，CEF surface 会一直是 0×0，`browser_v2_observe` 的 viewport 缺省、所有
    输入都 `not_interactable`；缺 ref 时记录失败而不是抛 `TypeError`。

普通桌面终端可运行已准备的隔离验收包：

```bash
python3 scripts/cef/run-blocker-acceptance.py --probe-dir /tmp/dozer-cef-blockers-probe
```

详情与后续动作见 [阻塞修复候选记录](../reviews/2026-11-19-dozer-cef-blocker-fixes.md)。
下面的历史执行记录保留其当时版本的结论；2026-11-20 的当前状态以上方验收与发布记录为准。

## 目标、范围与执行约束

把 Dozer 首页/项目浏览器迁移为随包内嵌 CEF，完成规格 B01–B12；用户在该页登录后，MCP agent 使用同一个 target，并持久保存站点状态。Digger 继续原 WebPool/WebKit；Dozer 的可信预览与内容 WebView 继续 wry。

本计划跨 Dozer、Bytehost，以及必要时的 Digger 兼容验证。CEF 平台机制在 Bytehost 新的独立 crate，Dozer 只接产品策略/宿主适配，不能为方便开发在两个仓库各写一套 CEF 生命周期。

## 历史执行状态（截至 2026-11-19，当前状态见上）

- **T0 部分执行**：仓库/依赖/安装包/测试/原型盘点见 [baseline](../reviews/2026-11-16-dozer-cef-baseline.md)。完整人工浏览基线，以及同口径启动、1/5 tabs、空闲 CPU/内存与包体对照仍待补齐。
- **T1 开发路径通过，G1 未通过**：sandbox helper、HTTP/HTTPS、跨源 iframe 加载、进程内 DevTools 求值/AX/截图已有开发证据。2026-11-18 新增“受保护页面 + 进程重启”登录 fixture：mock Keychain 下 6/6 通过；**探针的真实 Keychain 轮次仍失败**（主文档不加载，CEF teardown watchdog 终止）。2026-11-19 在**已安装 App（真实 Keychain）**用同一 fixture 完成登录 → Cmd+Q/AppleScript 退出 flush → 重启仍登录，并修复了退出路径（`ApplicationHandler::exiting` + 每次 teardown 的 autorelease pool）；这不代表探针限制已解决，也不代表加密 Cookie 的正式发布验证完成。wry + CEF 同窗、IME/焦点/Edit 和完整 frame 路由仍待验证。见 [feasibility](../reviews/2026-11-16-dozer-cef-feasibility.md)、[T4/G2 报告](../reviews/2026-11-17-dozer-cef-t4-g2.md) 与 [scope/observe 修复记录](../reviews/2026-11-17-browser-scope-and-observe-fixes.md) §7。
- **T2 契约已落地，执行链路未接 v2**：Bytehost 中立 core/CEF seam、Dozer `dozer-browser-use::v2`、legacy 隔离与 fixture 已存在；当前 workspace 已将 `bytehost-browser-core`/`bytehost-browser-cef` 升级到 **v0.4.27**（Bytehost `aa001a5`）；该 tag 已经用户确认后发布，并在不含本地 patch 的 checkout 和清空 Bytehost Git 对象的新缓存中完成远端获取及锁定解析验证，发布依赖审核项已关闭。本地 `.cargo/config.toml` 仍有 path patch，不能用本地构建代替干净 tag 验证。MCP/core/daemon 当前仍使用 legacy wire，中立 `BrowserHost` 的 execute/observe/capture/wait/operation 等 CEF provider 方法仍返回 unavailable；T5/T7 负责接通。见 [T2 报告](../reviews/2026-11-17-browser-contracts-t2.md)。
- **T3 部分完成**：稳定 scope/profile 路径与真实引擎存储持久化/隔离 fixture 已落地，mock Keychain 下 10/10 断言通过。2026-11-17 复核发现项目 profile 嵌套两层（`profiles/projects/<id>`）被 CEF 拒绝并静默退回 off-the-record（日志 `Cannot create profile at path ...`），已改为一级 `project-<key>` 并加“scope 根必须是 `profiles/` 直接子目录”断言；项目 scope fixture 复跑 10/10、日志无该错误；新增登录 fixture 在 mock Keychain 下 6/6 通过（新 profile 登出 → 登录 → 重启仍登录 → 新 profile 再次登出），真实 Keychain 仍失败；真实 GUI 登录跨重启复测仍待 T4/G2。真实 Keychain 保护页登录、logout/expiry、升级后保持、按 scope 清理、迁移提示、scope UI 和备份/回退策略未完成。见 [T3 报告](../reviews/2026-11-17-browser-profile-t3.md) §5 与 [scope/observe 修复记录](../reviews/2026-11-17-browser-scope-and-observe-fixes.md)。
- **T4 CEF 平台与 Dozer 面板接入已落地，G2 未通过**：已有 Framework + 五类 helper、真实站点/本地 fixture、focus/find/zoom 接线和 legacy observe 桥接。关闭 child、完整 tab 存活清单、焦点、后台事件身份、退出结果和 URL 比较的六项修复见 [G2 修复记录](../reviews/2026-11-17-dozer-cef-t4-g2-fixes.md)。原生页面坐标已按父 NSView 的 `isFlipped` 修正（提交 `d63d3caf`，随 `0.5.330` 构建）；不能据此宣告全部几何场景通过。2026-11-19 补上 Cmd+Q/AppleScript 退出的 CEF shutdown 与 flush（`exiting` + 每次 teardown 的 autorelease pool），App 内真实登录重启保持通过；但 `bytehost-browser-cef` 仍是**单 live target**，第二个面板 tab 直接 `unsupported_capability`（并每帧写 ERROR），多 tab 关闭/切换无法验收。仍缺多 tab、表单/滚动保留、切项目/隐藏、IME、Edit、wry 同窗、完整退出矩阵与初始化失败重试 UI。
- **本会话基础 MCP 导航实测（2026-11-17）**：通过本机 `dozer-mcp serve` 调用 `browser_use`，`list_tabs` 取得项目 tab 0，`navigate` 返回 dispatched；随后 `list_tabs` 返回 `https://www.baidu.com/`、标题“百度一下，你就知道”、active=true。该结果只证明基础导航和 URL/title 回传；紧接导航的 `observe` 返回 `invalid_result: CEF returned no evaluate value`。2026-11-17 已定位为**解码层错误**而非导航时序：`dom.js` 返回对象，CDP `returnByValue` 因此把 JSON 对象放进 `result.result.value`，而桥接只接受字符串；现已兼容对象/字符串，并把 CDP error、页面异常与无结果分别分类为 `page_not_ready`/`page_error`/`invalid_result`。仍需新构建实机复测稳定页面与导航中 observe 后再勾选 T5 子项。2026-11-19 已在 0.5.336 实机复测：稳定页 observe 正常返回 `document_id`/`ready_state`/`viewport`；导航中的 observe 仍返回 legacy `timeout`（5 秒统一预算，归 T7）；同进程登录与重启保持均通过（见 §7）。
- **T5 核心自动化未完成**：当前 CEF click/fill/scroll 明确返回 `unsupported_capability`。快照/refs、AX/locator、frame/OOPIF/Shadow DOM、引擎输入、条件等待、取消与竞态保护仍待实现。
- **T6/T7 未完成**：探针/开发代码的 CDP 截图不能代替标准 MCP 图片、dialog/popup、上传下载和诊断能力。现有 broker 仍使用 5 秒统一预算、按项目串行，GUI 命令执行要求请求项目当前激活；后台路由、operation 查询/取消、幂等/结果未知与用户接管未接。
- **T8–T10 未完成**：缺完整真实引擎端到端闭环、正式签名/公证与独立离线安装验证、升级回滚、Digger CEF-free 产物证据、资源对照和文档收口。T9 已有 SDK manifest/下载脚本与开发 bundle 装配基础；CEF 仍需显式 feature/`DOZER_CEF=1`，不代表正式发布路径已完成。

下面的 checkbox 表示整条任务连同所要求的验证已完成；部分代码或探针落地不勾选整条。T1 已列出的解除阻塞子项保留原有完成记录。G1/G2/G3/G4 未通过项继续保持未通过，不把本次导航成功扩大为完整浏览、登录或自动化验收。

### 下一轮开发交接（2026-11-20）

**可以继续开发。当前优先里程碑是候选 Dozer App/MCP 的阻塞修复回归与 G1/G2 收口，随后推进
T5/T7；不是重复发布 Bytehost，也不是先扩展 T6。**

接手前提：

- 先读本文件顶部当前状态、[阻塞修复记录](../reviews/2026-11-19-dozer-cef-blocker-fixes.md) 和
  [严格验收摘要](../reviews/2026-11-20-cef-blocker-acceptance.json)，再看历史审核；不要沿用
  0.5.336 / Bytehost v0.4.27 的单 target 和固定 5 秒限制作为当前源码结论。
- **2026-11-21 更新：工作树已干净，全部 CEF/Browser Use 改动均已提交并推送至
  `origin/main`（截至 `808d38d3`）**；不再有上一轮记录的“未提交依赖/源码/fixture/报告/新文件”。
  唯一未提交项是本地 `.cargo/config.toml` path patch 产生的 `Cargo.lock` churn（会删掉
  bytehost v0.4.23/v0.4.28 的 git tag 钉定），属本地开发噪声，**不要提交或推送**；提交的锁文件
  仍正确钉远端 tag。期间一次 rebase 已把本地重复的 settings/Git 账户重构（旧 `0a945402`）
  统一到更完整的远端版本（`84c0521f`，含 DialogController/retry/escape/测试），该重构与 CEF
  无关、不影响本计划任何 task 结论。仍禁止 reset/clean、覆盖锁文件或重复实现已有修复。
- 构建/测试环境：`cef-browser` feature 依赖 **cmake + CEF SDK**（缺 cmake 时
  `cargo check -p dozer-app --features cef-browser` 会在 C++ bridge 构建脚本失败）；默认 features
  的 `dozer-app`/`dozer-core` 可在无 SDK 下编译。T5/T7 的真实引擎 fixture 同样需要 SDK。
- Bytehost **v0.4.28 已发布**，提交 `8294f4463a75f2d00c1f023479f024c7dc8896db`，远端
  无 patch 消费已验证。不要重复发布该 tag；相邻 Bytehost 工作树可能仍在旧提交，不能把
  其源码或本地 patch 当成 v0.4.28。**2026-11-26 追加 v0.4.29**（提交 `bc2162d4`，CEF
  对话框/popup 记录），**2026-11-27 追加 v0.4.30**（提交 `6a48b7f7`，DevToolsEvent 带
  target）与 **v0.4.31**（提交 `8604a19`，下载 handler）、**v0.4.32**（提交 `ee950e9`，
  flat DevTools session 透传）、**2026-11-29 追加 v0.4.33**（提交 `1be48835`，
  `BrowserEvent::NewTabRequested`：`target=_blank` 与被拦截的 `window.open` 都上报给宿主）；
  本仓清单与锁文件已钉 v0.4.33，同样不要重复发布。
  浏览器两个旧 path 覆盖已移除，其他库仍有本地联调配置，
  发布依赖验证继续使用干净 checkout。
- 已有四阶段真实 CEF 平台 fixture 严格通过。实现未变时无需为了推进任务反复重跑同一平台
  suite；平台/profile/退出逻辑变更后再按影响复跑。探针通过不替代 App/MCP 或人工输入验收。
- 候选 App 开发包已构建于
  `/tmp/dozer-cef-unblock-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app`，
  临时路径消失或源码继续变化时重新构建 debug 包。该包沿用 0.5.336 元数据，不能仅凭版本号
  判断用户运行的是新实现；应记录实际 executable 路径、构建输入和启动日志。当前安装未替换。

按以下顺序执行并归档结果：

1. **App → daemon → MCP 慢导航回归**：优先使用 Dozer 的 `browser_use` MCP（本机
   `dozer-mcp serve` 可用于未直接暴露连接器的会话），确认会话项目与当前浏览器归属。
   用隔离 fixture 检查稳定页面 observe，以及 navigate `/slow?s=10` 后立即 observe。
   导航中应在宿主读取期限内返回可恢复的 `page_not_ready`，不再卡到旧统一 5 秒 timeout；
   页面稳定后 observe 返回 `SLOW PAGE READY`。记录实际耗时，覆盖重复观察、关闭 tab、
   导航改变和迟到回复；确认待处理读取被清理、后续命令不被旧结果完成，已派发写操作超时
   使用 `unknown_after_dispatch`。不要以加大全局超时或盲目重放动作代替验收。
2. **App 多 tab / scope / 失败收敛回归**：同项目两页、另一项目和首页分别检查 target 身份、
   URL/title、关闭一个页面后的进程存活，以及隐藏/返回、切项目后表单与滚动保留。通过测试
   注入或可控故障验证创建失败仍隐藏旧 surface、同错误不逐帧刷日志、Reload/URL 改变可重试；
   不为测试增加用户可见的引擎调试入口。平台多 target 成功不等于此产品接线已验收。
3. **收口 G1/G2 人工矩阵**：候选 App 的中文 IME/组合输入、地址栏/find/Edit/复制粘贴、
   焦点不被网页抢回、wry 可信预览同窗；resize/Retina/UI scale/find/书签侧栏/分栏矩形。
   复核主窗口关闭和 Cmd+Q 的正常 shutdown、真实登录重启保持，使用实际 profile 路径和保护页
   结果，不把某个固定 `Default/Cookies` 文件布局当成成功条件。无法操作桌面时标未测，提供
   具体可运行步骤；不得用 CDP 改表单冒充真实键盘/IME。未通过 G2 的产品缺陷先修复。
4. **完成 T5/T7 核心链路**：接通 v2 观察/身份/refs、AX/locator、frame/OOPIF/Shadow DOM，
   再实现真实引擎输入、等待、per-target 串行与 operation 查询/取消、幂等、后台项目路由及
   用户接管。分类预算、读取期限和结果未知已有部分实现，先审查复用；不要宣称完整 T7 已完成。
   真实引擎 fixture 的反复提交/竞态/取消测试必须断言最终副作用次数。
5. **后续 T6/T8 与 T9/T10**：核心链路稳定后补标准 MCP 图片、dialog/popup、上传下载和
   诊断，再跑登录后同页任务的完整端到端闭环；最后做正式签名/公证、独立离线安装、升级回滚、
   Digger CEF-free 与性能/包体对照、指南收口。独立的基线数据可提前采集，仍遵守原任务依赖。

本轮交付要求：为每项标明“实现 / unit / 真实引擎 / App-MCP / 人工 GUI”的证据层级，
将新发现、修复、运行命令与剩余项写入 reviews 并回填当前状态。单项仅在完整满足其验证要求
后勾选，不因已有代码或平台 suite 通过批量勾选 T3/T4/G1/G2。不自动 bump 产品版本、发布
新 tag 或替换运行中的安装，继续遵守本计划已有发布约束。

- 本计划最初在 spec/plan 轮次编写；2026-11-16 起按用户选择执行 T0/T1 真机探针（见上）。后续 checkbox 仍按依赖推进。
- 开工先记录工作树现状。初始盘点时存在未提交原型、用户 Cargo.lock/本地 patch；后续以各轮实际 `git status` 为准。不能通过 reset/clean 覆盖已有改动，也不能把 local patch 产生的锁文件差异直接当发布内容。
- 实现只修改当前任务所需文件；共享库 API 增量优先，不借机迁移 Digger 原生层或改造可信预览。
- 先验证最危险的 CEF/winit/macOS 集成，再做业务功能。每个技术 gate 产出可运行证据和结论；失败可继续做独立的接口/fixture 工作，但不把未通过的路径包装成完成。
- 不要求安装不存在的 workflow skill，不预设多 agent 执行。任务依赖与验收独立于执行工具。
- 不把编译、mock 或 jsdom 通过当作真实 CEF 通过；不把 ad-hoc 签名通过当作正式公证通过。

## 任务依赖与交付切片

| 任务 | 前置 | 可审查产物 |
| --- | --- | --- |
| T0 基线与兼容盘点 | 无 | 双产品/依赖/体积基线、原型差异、fixture 清单 |
| T1 CEF 技术探针与版本冻结 | T0 | 同窗真实引擎探针、SDK manifest、集成路线决议、最小 `.app` |
| T2 中立契约与依赖边界 | T1 的接口/能力结论 | BrowserHost、产品 wire/schema、能力与身份测试 |
| T3 Profile 与登录生命周期 | T1、T2 | 持久 profile、scope、重启与升级 fixture |
| T4 手动浏览器切换 CEF | T2、T3 | 首页/项目 CEF 页面、几何/输入/事件回归 |
| T5 核心自动化与等待 | T2、T4 | 观察/refs/locator/frame/input/wait/取消 |
| T6 截图与辅助交互 | T5 | 截图、dialog/popup、文件、console/network |
| T7 MCP/broker 与用户接管 | T2、T4、T5 | 同页 agent、后台路由、operation 状态与接管 |
| T8 完整真实引擎闭环 | T3–T7 | B01–B12 fixtures、登录后任务与竞态回归 |
| T9 Release 随包装配 | T1 最小包；完成依赖 T4、T7 | 可重定位、可签名、离线安装包与版本维护流程 |
| T10 双产品发布验收与文档收口 | T8、T9 | A01–A10 矩阵、体积/资源报告、Digger CEF-free 证据 |

交付顺序：

1. **技术可行性切片**：T0/T1。不以 cefsimple 单独启动代替现有 iced/winit 集成。
2. **人类浏览与登录切片**：T2/T3/T4。先保留当前浏览体验并验证同一 profile。
3. **Browser Use 切片**：T5/T6/T7/T8。不能只交付再次包装 DOM click 的版本。
4. **随包正式交付切片**：T9/T10。CEF 缺失或需要外部 Chrome/首次下载不算完成。

## 预期文件与所有权

下表中“新增”是计划创建的路径，当前不一定存在。T1 选定 binding/bridge 后可细化内部文件名，变更时同步计划。

| 仓库 | 文件/模块 | 责任 |
| --- | --- | --- |
| Bytehost | 新增 `crates/bytehost-browser-core/` | 中立后端接口、能力、身份、事件、错误 |
| Bytehost | 新增 `crates/bytehost-browser-cef/` | SDK/FFI、运行时、pump、surface、DevTools、profile、操作机制 |
| Bytehost | `Cargo.toml`、发布/SDK 获取脚本、CEF 示例 | 可选产品依赖、版本锁定与引擎探针 |
| Dozer | `crates/dozer-browser-use/` | 原型协议升级，移出固定 DOM 执行实现，增加观察/动作/operation schema |
| Dozer | `crates/dozer-core/src/protocol.rs`、`crates/dozer-client/src/lib.rs` | 版本化 UDS、command/event/operation 客户端 |
| Dozer | `crates/dozerd/src/browser_commands.rs`、`server.rs` | 注册/路由、队列、期限、幂等与结果未知 |
| Dozer | `crates/dozer-app/src/browser_native/` | CEF façade、scope/profile、产品事件/几何映射 |
| Dozer | `crates/dozer-app/src/main.rs`、`app/*`、`platform/window_events.rs`、`workspace/state.rs` | CEF 初始化/退出、pump、浏览器 surface 与后台命令接线 |
| Dozer | `crates/dozer-panel-browser/{src,locales}/` | 必要的中立 loading/history/capability/接管 UI 状态；不加引擎依赖 |
| Dozer | `crates/dozer-app` 新 helper 入口及 `packaging/macos/` | CEF subprocess app 与签名资源 |
| Dozer | 新增 `scripts/cef/`、修改 `scripts/build-macos-app.sh` | SDK manifest/校验、bundle、签名验证、产物清单 |
| Dozer | `crates/dozer-mcp/{src,tests}/` | Browser Use schema、图片响应、MCP 回归 |
| Dozer | 新增 `spike/cef-browser-probe/`、测试 fixtures、验收报告 | 前置验证与可重跑引擎测试 |
| Digger | 读取并验证 `Cargo.toml`、`crates/desktop/src/adapters/browser*.rs` | 保持原后端；仅在必须升级公共 API 时做最小适配 |

### T0：冻结基线、现有原型与 Digger 边界

**Files:** 读取规格列出的现有模块；新增 `docs/superpowers/reviews/2026-11-16-dozer-cef-baseline.md`。

- [ ] 记录三仓库 commit/tag、工作树改动、当前 Dozer/Digger 构建目标和本地 Cargo patch；识别原型与已发布 API，不能把未提交原型视为稳定下游承诺。
- [ ] 记录 Digger `dozer-panel-browser` pinned tag，以及 `bytehost-desktop::web_child`/wry 的实际依赖路径；确认其浏览器无 Dozer CEF helper/SDK 依赖。
- [ ] 建立人工基线：主页/项目切换、URL/标题、前后退、刷新、书签、find、缩放、中文输入、复制粘贴、tab 拖拽、隐藏、滚动与表单保留。
- [ ] 保存当前 Release bundle/压缩包尺寸、内容清单和启动/1-tab/5-tab/空闲资源数据；避免调用会自动 bump 版本的发布脚本仅为测基线。没有现成可用基线包则使用记录了命令的无 bump 构建。
- [ ] 运行并保存相关基线：`cargo test -p dozer-panel-browser`、`cargo test -p dozer-mcp`、`cargo test -p dozer-app --bin dozer browser_native`；记录既有失败而非改期望值。
- [ ] 盘点原型中需替换的部分：`dom.js`、`performance.timeOrigin`、5 秒总超时、聚焦项目轮询、结果大小、重复请求语义、隐藏销毁/项目换代策略。
- [ ] 建立真实 CEF fixture 目录规划：主站、不同端口的跨源 iframe、受控表单、SPA、open Shadow DOM、登录、dialog/popup、下载/上传、崩溃/慢请求。端口动态分配，数据隔离，不调用真实用户账号做自动测试。

**完成条件：** 有可追溯基线与差异清单；A02/A10 不依靠记忆中的体积数字。

### T1：CEF/winit/macOS 技术探针与 SDK 冻结

**Files:** 新增 Dozer `spike/cef-browser-probe/`；Bytehost CEF 示例/候选实现；新增 `scripts/cef/runtime-manifest.json`（字段名在实现中确定）；报告 `docs/superpowers/reviews/2026-11-16-dozer-cef-feasibility.md`。

- [ ] 选择可获得的稳定 macOS arm64 CEF Release，记录精确 CEF/Chromium 版本、来源、SHA-256、API/ABI、最低 macOS 与必要资源。审查候选 Rust binding 的维护和接口覆盖；缺失时验证窄 C/C++ bridge，禁止大规模复制完整封装或依赖猜测的 crate。
- [ ] 在真实 winit/iced 初始化与 NSApplication 环境中集成 CEF，不运行两个互相争夺主线程的主循环；以 `OnScheduleMessagePumpWork` 唤醒现有事件环。验证空闲不忙轮询、无重绘时仍能加载/回调、modal UI 不饿死浏览器。
- [ ] 同窗显示 CEF browser child view、iced chrome 和一个可信 wry preview；验证 resize/Retina/UI scale、遮挡、tab drag、find、焦点、系统 Edit 菜单、中文输入法组合与复制粘贴。
- [ ] 优先验证原生 child view 的 runtime style；若不满足，记录具体失败，再比较 OSR。冻结实际选型与输入/渲染职责，不让业务代码同时扩散两套未验证路径。
- [ ] 对同一个 CefBrowser 演示进程内 DevTools 观察、引擎输入、截图；分别验证同源 iframe、跨源/OOPIF 的消息/session 路由以及关闭后的 observer 注销。确认不依赖开放远程端口。
- [ ] 使用独立磁盘 profile，完成一次 Cookie/LocalStorage/IndexedDB 跨进程重启测试；不使用用户个人 Chrome 目录。
- [ ] 提前制作最小 `.app`：CEF Framework、资源、helper bundle、开发签名与运行路径；把包移到另一目录、隐藏 SDK 缓存，验证 helper 分流、正常退出与进程回收。
- [ ] 验证本版本 CEF 的 subprocess sandbox、helper/entitlements 与 winit 入口约束；若只能 `--no-sandbox` 启动，记录为 release blocker，不把探针通过当成发布通过。
- [ ] 报告写清：已验证/失败/未测、binding/bridge 结论、SDK lock、native child/OSR、消息泵、helper layout、frame 限制、后续要解决的问题。

**Gate G1：** A01/A08 的最小真实引擎路径成立才进入生产替换。API/SDK 不足以实现 B03 或同页控制时必须解决或明确修订规格；不能悄悄降级成外部 Chrome。

#### T1 后续解除阻塞复核

- [x] 修复 helper sandbox 初始化顺序（必须早于 Framework 加载），重建并静态验签。
- [x] 修复探针证据判定：HTTP 主文档未加载不能以退出 0 计成功；保留每次输出；mock Keychain 显式选择。
- [x] 增加只读签名检查、nested dylib 签名与分段退出计时。
- [x] 2026-11-17：构建独立无 winit helper 与 Generic/Alerts/GPU/Plugin/Renderer 五类 bundle，按角色签名并验证实际产物；修正最低 macOS 为 13.0。
- [x] 新增 LaunchServices 对照启动与 bundle preflight；当前执行上下文仍在 launcher 阶段失败，未取得新的 CEF 运行结果。
- [x] 普通 Terminal 新日志确认 helper 加载 sandbox dylib 被 Library Validation 拒绝；分离 ad-hoc 开发与有效身份 Hardened Runtime 签名，新增真实 dyld 正负对照，验证该早期库加载失败已修复。修复说明见报告 §9，成功运行证据见 §10。
- [x] 普通桌面终端重跑 sandbox-on + mock Keychain 的 HTTP 测试；主文档/跨源 iframe 均完成 200 加载，DevTools 求值/AX/截图成功，shutdown 完成。证据目录 `/private/tmp/dozer-cef-probe.dA1h4X`，见报告 §10。
- [x] 开发签名已跑通 HTTP/sandbox；本轮仍有一条 `-67030` 但无页面加载失败，因此不再把有效 Apple 身份当作本地启动前置条件。正式签名验证仍保留。
- [ ] 用真实 Keychain 补齐正常退出/profile flush 与保护页重启登录保持验收（已有启动/导航/退出开发记录，不代表整项完成）；补齐 G1 原有 GUI/frame 验收。

复核证据与具体命令见 [feasibility §7](../reviews/2026-11-16-dozer-cef-feasibility.md)。G1 尚未通过，正式后端切换仍待验证。

### T2：中立 BrowserHost、wire 与能力边界

**Files:** Bytehost 新 `bytehost-browser-core`；Dozer `dozer-browser-use`、core/client/MCP 类型；必要的共享面板接口。

- [ ] 定义 session/target/tab/frame/document/snapshot/ref 的不同职责与 generation 校验；public types 不含 wry/CEF/NSView 指针或 Dozer 项目结构。
- [ ] 定义 typed action、locator/ref、observation、capture、capabilities、event、operation status/cancel、错误分类与预算。为每个规格 B01–B12 明确产生/消费的接口。
- [ ] 版本化原型 wire/schema；保留历史工具形状，明确旧 selector/document_id 请求的兼容转换或迁移错误。增加新的完整 Browser Use schema fixture，不重生成历史 golden。
- [ ] 给 Dozer 项目身份与通用 scope 做单一映射；daemon 与 MCP 依赖闭包保持无 CEF。固定 DOM 脚本从通用契约移除或隔离到只用于旧原型的 adapter。
- [ ] 新建 CEF 后端 crate，作为 Dozer 显式产品依赖；不放入 `bytehost-desktop`、面板、core、daemon 的默认依赖，不用一个共享默认 feature 自动启用全产品 CEF。
- [ ] 确保 Digger 当前 pinned tag 不受本地新增 crate 影响；若随后升级共用 MCP 库，明确保持 Digger 现有工具/能力集，避免 `McpFeatures::all()` 无意宣告 CEF 能力。
- [ ] 增加契约测试：serde/schema 往返、未知能力、错误类别、跨 scope/target/document ref 拒绝、序号与迟到事件、预算/截断。
- [ ] 用 `cargo tree -p dozer-panel-browser`、Dozer core/daemon 与 Digger desktop 的独立 `cargo tree` 验证 CEF-free 闭包。共享库变更先在 Bytehost/Dozer libs 的干净发布快照验证，再按 tag 消费；不提交本地 path patch。

**完成条件：** 接口能由 CEF provider 实现且上层不持引擎句柄；Digger 不需要重写现有 adapter。

### T3：持久 Profile、登录与清理

**Files:** Bytehost CEF profile/request-context 模块；Dozer profile scope/path adapter、迁移标记与相关 UI 文案。

- [ ] 在产品数据目录建立独立 CEF root 与 Global/Project profile 映射，目录名使用稳定标识；不随版本、tab_id、agent session 或临时路径变化。
- [ ] 按所钉 SDK 设置 request context/cache/root path 与 session Cookie 持久策略；建立单实例/profile 所有权和正常退出 flush/完成顺序。
- [ ] 标签页复用同 scope context；关 tab/项目释放浏览器而保留 profile；Global/项目 A/项目 B 的 storage 不意外共享。
- [ ] 写 fixture：服务器设置持久 Cookie、session Cookie，页面写 LocalStorage/IndexedDB；保护页只有预期身份才能访问。测试新 tab、关闭重开、正常退出重启、模拟应用新版本路径后状态保持，另测 server expiry/logout 真实失效。
- [ ] 增加按 scope 清站点数据流程：结束关联操作/targets，清理完成后回报，不清其他 scope/可信应用；清理后的旧 element refs 无效。
- [ ] 迁移 tab URL/顺序/书签，首次提示 WebKit 登录需重新完成；旧 WebKit 数据不导入/不删除，不触碰日常 Chrome profile。
- [ ] 界面显示当前 Global/Project scope，说明首页登录不自动共享给项目。给 profile schema/version、备份与 CEF 回退不兼容的处置留记录。

**完成条件：** R-LOGIN 在自有 fixture 可重跑；不以“Cookie 文件存在”代替保护页实际访问成功。

### T4：Dozer 手动浏览器 CEF 替换与保活

**Files:** Dozer `browser_native` façade、新 CEF adapter、`main.rs`、`platform/window_events.rs`、app/workspace、必要面板状态与 locales。

- [ ] 最早初始化/分流 CEF helper，确保 helper 不初始化 Dozer 字体、GPU UI、数据库、Tokio/daemon/PTY；只让 GUI browser process 创建 CEF runtime。
- [ ] 将 Dozer 浏览器期望清单接 CEF surface；可信 Preview/App 等仍走原构建器；保留单一几何函数，修正地址栏/find/书签侧栏后的矩形。
- [ ] 连接 URL/title/loading/history/can-go-back、导航失败、popup、renderer crash 等真实事件；手动新建/激活/关闭/重排按稳定 ID 操作。
- [ ] 切 tab、切项目、隐藏面板只 park/unpark；不重新导航、不丢页面滚动与未提交表单。关项目取消 target 操作，保留 profile。
- [ ] 为后台 agent 操作保留 target；对确需前台 OS UI 的动作回 requires_foreground，不偷切项目或抢焦点。
- [ ] 对接标准 Edit/find/zoom、中文 IME、快捷键优先级和 tab drag 结束；区分真实输入与 provider 注入事件，为 T7 接管提供来源。
- [ ] 实现显式 CEF 故障/重试 UI，不静默回退 WebKit；绑定 session/target generation，drop 迟到事件。
- [ ] 正常退出按所有 browser close 完成、callback 释放、profile flush、CEF shutdown 排序，覆盖 renderer 卡住时有界故障退出与可见结果。
- [ ] 运行现有浏览器与可信预览回归；真实窗口验收 resize、Retina、分栏/放大、弹层和系统对话框。

**Gate G2：** 人类浏览与登录完整可用，不能以自动化接口完成代替 GUI 回归。

### T5：观察、定位、输入与可靠等待

**Files:** Bytehost CEF DevTools/AX/DOM/input/frame/operation 模块；中立契约测试与真实 CEF fixtures。

- [ ] 建立每 target 的 DevTools request/result/event 关联与 observer 生命周期；回调转中立事件，不把裸 JSON method 暴露给产品 MCP。
- [ ] 修复并以稳定页面/导航中 fixture 复核 legacy observe 的 `CEF returned no evaluate value`；明确页面未就绪、CDP exception 与解码失败的分类，不以单次真实站点导航成功替代观察验收。
- [ ] observe 提供 frame 树、可见正文、AX role/name/state、element refs、viewport 和截断；支持分页/限定范围。document identity 从宿主导航/loader 事件维护。
- [ ] locator 支持 role/name、label、text、CSS；refs 绑定 snapshot/frame/document。唯一性、detach/replace、renderer generation 必须在副作用前校验。
- [ ] 主 frame、同源/跨源 iframe、open Shadow DOM 分别测试；处理 OOPIF session、frame detach 和 frame 内导航，不能把跨源 frame 缺失当正常空页面。
- [ ] 以引擎输入完成 click/double-click/hover/drag、fill/type/key、check/select、page/container scroll。验证滚动定位、遮挡、布局稳定、Retina 转换与页面接收输入。
- [ ] 用受控 React/Vue fixture、中文/组合字符、number/password/textarea、checkbox/select、隐藏/disabled、遮挡/移动元素证明输入路径有效。不得靠 `el.click()` 或伪造 input/change 作为通用成功兜底。
- [ ] 实现显式条件等待、navigation commit/DOMContentLoaded/load、SPA 元素等待；允许定位阶段有界重查，不在已经提交动作后自动重放。
- [ ] 实现 per-target 变更串行、取消/超时、运行结果查询和结果未知；读观察和截图声明实际一致性点。
- [ ] 竞态测试：点击前 DOM 替换、完整导航、frame 重建、超时前后、callback 迟到、同 ID 请求、同 target 多 agent。不允许对新页面误点或重复提交计数增加。

**完成条件：** B02–B06 可由真实 CEF fixture 证明，页面生成的伪 document_id 与原型 DOM 输入退出正式路径。

### T6：截图、dialog/popup、文件与诊断

**Files:** Bytehost CEF capture/dialog/download/upload/diagnostics；Dozer artifact/path adapter；MCP 图片结果映射。

- [ ] viewport/full-page/element 截图返回 PNG/元数据和可选 artifact 引用；验证隐藏页、Retina、滚动与 iframe 元素，限制像素/字节，长页超限明确返回裁剪或拒绝信息。
- [ ] 将图片以标准 MCP image content 返回，其他 metadata 为 structured content；大文件不塞入 UDS 文本帧，不混用截图像素与 CSS 坐标。
- [ ] 列举和处理 JS dialog、beforeunload；处理 popup/new-window/opener 映射，接入同 scope profile 与导航策略；阻塞页面时仍能取消/处理对话框。
- [ ] 上传路径经 Dozer 既有项目/用户选址策略验证（含 symlink/路径穿越）；下载有目标目录、进度、限额、完成、取消和失败，不能自动运行下载文件。
- [ ] 实现 console/page-error/network-failed/请求摘要环形缓冲，查询分页、时间/target 过滤、dropped 计数；过滤 Cookie/认证头及敏感 URL 值，默认不采集 body。
- [ ] screenshot、downloads、diagnostics 使用本期有界 browser artifacts 存储，不为了本任务强制实现整个未来 Artifact Store。
- [ ] 实测无效文件、取消文件对话框、过大下载、导航中截图、dialog + input 同时发生；失败释放 per-target 队列，不永久阻塞后续操作。

**完成条件：** B07–B10 有对应真实引擎 fixture 和 MCP 响应断言。

### T7：MCP/broker、后台项目路由与用户接管

**Files:** Dozer `dozer-mcp/src/{server,features}.rs`、core/client、daemon browser broker、GUI service registry/poller 和接管 UI。

- [ ] 保留 `browser_use` typed action 工具；接 capabilities、targets、观察/输入/截图/诊断及 operation 查询/取消；保持历史 12 工具与 quiet mode 行为。
- [ ] 从 agent session 解析项目，绑定到已注册 GUI/session/targets。注册使用实例/lease/generation 防重复消费；Global 不给项目 MCP，未知/关闭/离线 scope 明确失败。
- [ ] 替换只消费聚焦项目的原型轮询，路由 GUI 当前持有的全部项目。GUI 活着、目标保活时，用户停在项目 B 也能执行项目 A 的浏览器命令，页面身份不得串线。
- [ ] 短 RPC 接受/查询与长 operation 分离；默认预算与最大期限落实规格；等待 GUI 不占满 daemon 普通工作名额，保留容量处理 report/cancel/close。
- [ ] 增加有界执行记录/幂等、客户端重连的 operation 查询、超时结果未知、过期命令不再启动；不以旧 5 秒统一 timeout 覆盖导航与人工登录。
- [ ] 接入 Idle/AgentOperating/AwaitingUser/UserTakingOver。真实用户输入取消未执行写命令，停止 agent 后续输入；agent 事件不会自触发接管；用户恢复后先重新观察。
- [ ] 登录/验证码/系统 UI 进入等待用户，面板可继续手动操作；明确取消/恢复，自动化不读取密码值、不绕过验证。
- [ ] MCP 错误分类：invalid_params、unsupported_capability、project/target/provider unavailable、stale_document/element、ambiguous_target、not_interactable、timeout、cancelled/user_interrupted、unknown_after_dispatch；结构化且可恢复。
- [ ] 真实 UDS 集成：多项目、GUI 换代、20+ 并发调用、关闭项目/重启 GUI、重复 ID、取消与迟到回报；验证没有队列饥饿、重复写入或串项目。

**完成条件：** 同页手动登录后 agent 可继续操作，后台项目与用户接管语义可重复验证。

### T8：真实 CEF → GUI → daemon → MCP 端到端验收

**Files:** 新增 CEF integration/fixture runner、MCP e2e tests；报告 `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`。

- [ ] 启动隔离产品数据根、临时 daemon 与真实 CEF GUI，fixture 服务绑定回环地址，不污染用户真实浏览器数据。测试失败也清理自己的进程、socket 和临时文件。
- [ ] 核心流程：用户在项目页输入 fixture 凭据/模拟扫码确认 → 同 tab MCP observe → fill/check/select → submit → 等待成功标识 → 截图与 console/network 摘要。用服务器计数断言只提交一次。
- [ ] 关闭重开 tab、重启 GUI、模拟升级包路径后访问保护页；同时验证 Global/A/B 的 scope 隔离和 logout/expiry 失效。
- [ ] 验收跨源 frame、open Shadow DOM、SPA、popup、dialog、上传下载、长页/元素截图；把 B01–B12 逐行链接到用例及证据。
- [ ] 故障流程：DOM 换目标、用户中途键入、navigation 超时、renderer crash、断开 MCP/GUI、项目关闭、相同 tab 编号跨项目、旧 ref 重放。每条验证最终状态和副作用计数。
- [ ] 至少一个允许 embedded 登录的真实站点做人工登录后 agent 操作验证；记录日期/SDK/站点限制，不保存真实凭据到测试 fixture，不把网站阻断误报为通用保证。
- [ ] 分层报告编译、纯契约、mock/DOM、真实 CEF、本机 GUI、真实站点与安装包验收。无 GUI/受限沙箱环境下无法启动的项标为未测，必须在能运行的环境补齐。

**2026-11-22 状态：** 已建立分层矩阵 [T8 验收](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)：
B01–B12 均有部分证据（B07–B10 见下）；隔离脚本未入仓。**Gate G3 未通过。**

**2026-11-26 状态：** B07 的 GUI 执行端已接线（viewport + full_page；element 仍明确拒绝），
`--features cef-browser` 编译/clippy 干净、dozer-app 1150 项测试通过，B07 从「未验」升为
「部分」。同日稍晚完成了**真机像素验收**：0.5.364 隔离实例 31/31（viewport 1252×1604 @
DPR 2、full-page 1222×5240 = 2620 CSS×2、JPEG、预算/element 拒绝、隐藏 target
`fromSurface=false`、截图与 target/document 关联），详见
[T8 验收](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md) 的「2026-11-26：B07
真机像素验收」一节。element/iframe 裁剪、导航中截图、真实站点与人工可读性仍未验，
**B07 保持「部分」，Gate G3 仍未通过。**

**2026-11-27 B07 补充：** 0.5.378 接通 element 截图（`css` + 可选 `frame`）：主页面元素与
同进程 `data:` iframe 内元素都按元素框出图（尺寸/像素校验），element 缺 css、viewport 带
css 为 `-32602`；导航中截图返回 `page_not_ready`（0.15s）并在加载完成后恢复。隔离实例
**18/18**，详见 T8 验收「2026-11-27：B07 element / iframe 元素 / 导航中截图」。OOPIF 内
元素仍受 CEF 限制。

**2026-11-26 B08：** bytehost `v0.4.29` + 本仓 0.5.365 接通对话框/popup：v2
`DialogList/DialogHandle`、MCP `browser_v2_dialogs`/`browser_v2_dialog`、CEF 30s 自动取消。
隔离实例 **25/25**（alert/confirm/prompt、beforeunload 取消/离开、popup url/opener 记录、
未知 dialog_id、超时恢复），详见 T8 验收的「2026-11-26：B08 对话框与 popup」一节。
真实站点、对话框挂起期间的命令预算/队列释放、popup 打开仍未验，**B08 保持「部分」**。

**2026-11-27 B10：** bytehost `v0.4.30` 给 DevToolsEvent 带上 target；本仓 0.5.367 在
`TargetCreated` 后打开 Runtime/Log/Network 域，建立每 target 256 条环形缓冲，新增 v2
`Diagnostics` 与 MCP `browser_v2_diagnostics`（kind/page，每页 50，新在前），URL 敏感值脱敏、
不采集 header/body。隔离实例 **17/17**（console/page_error/失败请求、丢弃计数、分页、
target/document 绑定、未知 filter），详见 T8 验收的「2026-11-27：B10」一节。时间过滤、
响应摘要、去重、面板 UI 与真实站点仍未验，**B10 保持「部分」**。

**2026-11-27 B09：** bytehost `v0.4.31` 新增 CEF `DownloadHandler`（下载路径/限额/记录/
取消）；本仓 0.5.368 增加 v2 `Upload`/`DownloadList`/`DownloadCancel` 与 MCP
`browser_v2_upload`/`browser_v2_downloads`/`browser_v2_cancel_download`。上传走 CDP
`DOM.setFileInputFiles`，MCP 先 canonicalize 并把路径限制在项目根（拒绝项目外、符号链接
逃逸、目录、非 file-input）。隔离实例 **17/17**（两文件上传、落盘内容/进度/target 绑定、
超限自动取消 `too_large`、已完成下载 cancel 报 `invalid_params`），详见 T8 验收的
「2026-11-27：B09」一节。2026-11-30 追加进行中取消真机 **15/15**
（`scripts/cef/run-b09-download-cancel-acceptance.py`：慢速 16 MiB → `in_progress` →
cancel → 异步 `canceled`、部分文件不完整、页面/后续下载仍可用）；面板按钮/系统下载 UI 的
人工取消、原生选择器、真实站点仍未验，**B09 保持「部分」**。

**2026-11-27 B03：** 纯 dozer（0.5.374）新增 v2 `FrameList` / MCP `browser_v2_frames` 与
`browser_v2_click/fill` 的 `frame` 参数：`Page.getFrameTree` → `Page.createIsolatedWorld` →
`DOM.getFrameOwner`/`DOM.getBoxModel` → 有界 frame 脚本；同源/`data:` 跨源/depth-2 嵌套
frame 的文本、元素（frame 内坐标）、viewport 与 owner 偏移都能读到，depth-1 同进程跨源
frame 内的 click/fill 通过缓存的 context + 偏移执行。隔离实例 **24/24**。**OOPIF 被 CEF
阻塞**：`Target.attachedToTarget` 后约 2ms 就 `Page.frameDetached`，page session 的 frame
tree 也不含它（`waitForDebuggerOnStart` + `runIfWaitingForDebugger` 无效）；bytehost
v0.4.32 已提供 session 透传，但 dozer 现在不启用 auto-attach。depth>1 输入、frame 内 ref、
每 frame AX、与 observe 合并仍未做。详见 T8 验收的「2026-11-27：B03」一节。

**2026-11-27 B12：** 纯验证（0.5.374）本地 HTTP fixture：localStorage + IndexedDB + 持久
Cookie 在关闭/重开 tab、GUI 进程重启、从另一路径启动复制后的 bundle 后都保留；`/reset`
登出清 Cookie 但保留 localStorage/IndexedDB；profile 固定在
`<state>/browser/cef/profiles/project-p1`，隔离实例 **11/11**（**2026-12-04 撤回其中两项持久
Cookie 结论**：旧脚本未入仓、不可复现；新脚本在 0.5.374/0.5.382 no-mock 下跨 GUI 重启都是
`cookie:none`，localStorage/IndexedDB 不受影响，见 2026-12-04 节与 T8 验收）。2026-11-30 追加
tab park/unpark 与项目 A/B 隔离 **23/23**（`scripts/cef/run-b12-park-scope-acceptance.py`）：
填表+滚动切 tab 两轮保持；项目 1 A / 项目 2 B 的 localStorage/IndexedDB/Cookie 跨重启
互不可见。脚本默认 `--use-mock-keychain`；不加 mock 时 0.5.381 上 Cookie 跨重启为
`cookie:none`，`dozer-cef.log` 报 `Encryption is not available`（OSCrypt/Keychain）；
「属 ad-hoc/隔离环境限制」的归因未成立（2026-12-03 复核撤回，2026-12-04 又排除了退出方式与
Cookie 来源）。真实 Keychain 路径仍需真实 `HOME`/可访问 Keychain 的环境复测。关闭/重开 tab
（新导航）预期不保留，Global scope、GUI 内切项目/隐藏面板、降级/回滚与 scope 清理 UI 仍未验。
详见 T8 验收的「2026-11-27：B12」「2026-11-30：B12」与「2026-12-04：B12 Cookie bisection」三节。

**2026-11-27 下一步（2026-11-30 更新）：** B12 的**真实 Keychain** Cookie 跨重启复测
（mock password store 下 profile/Cookie 隔离已 23/23；隔离实例不加 mock 时 CEF 报
`Encryption is not available`）、GUI 内切项目/隐藏面板与 Global scope、B09 的原生文件
选择器/真实站点/面板 UI；
B12 tab park/unpark 与项目 A/B 的 localStorage/IndexedDB 隔离、B07 element/iframe 与
导航中截图、B09 进行中 cancel 已完成。OOPIF 等 CEF 支持 flat session 后再接。

**Gate G3：** B01–B12 与 A03–A07 对应证据齐全。仅 unit test 或 jsdom 通过不能通过此 gate。

### T9：随包 Release、签名、升级与回滚

**Files:** `scripts/cef/`、`scripts/build-macos-app.sh`、`crates/dozer-app/packaging/macos/`、helper 构建入口、发布说明。

- [ ] 将 T1 manifest 变为可复用构建输入；下载失败/校验失败/arch/API hash 不匹配明确报错；支持 CI cache，但缓存不进入最终包。
- [ ] 构建 helper app 与所需变体，装配 CEF Framework/资源/locale/许可证；排除 SDK headers、debug symbols、示例程序和重复副本。
- [ ] 保留现有 Dozer/daemon/hook/MCP 和可信预览资源；CEF 浏览器路径与 wry 内容路径同时验证，不误删看似“旧 WebKit 资源”。
- [ ] 明确 dev bundle 和 release bundle 的运行路径；Framework/helper 路径由 bundle 定位，支持应用安装路径包含空格/中文，不能引用开发机绝对 SDK 路径。
- [ ] 内到外签名、entitlements、组件验证；用可用身份完成 Developer ID/notarization/staple 流程，缺凭据时如实列待完成项，不自动发布或替换用户运行中的应用。

  **永久阻塞（2026-11-26 按 A18 裁决标注）：** 本机没有 Developer ID Application 证书
  ——2026-10-13 诊断：`security find-identity -v -p codesigning` = 0，keychain 里只有不可用于
  签名的 Developer ID 中间 CA 与一张 2023-01-17 过期的 Apple Development；用户已裁决**不申请**
  付费的 Apple Developer Program。所以本项的 Developer ID/notarization/staple 只能永远停在
  「如实列为待完成」，产物是 ad-hoc 候选包（`scripts/build-macos-app.sh` 的 `CODESIGN_IDENTITY`
  默认 `-`、`--timestamp=none`，无 RFC3161 时间戳即不可公证），不公证、不分发。诊断与裁决记录见
  [Digger 接入验收 §4.6 第 3 条](../../dozer-v2/digger-bytehost-integration/acceptance.md)。
  两点不要混淆：**G4 不被这条阻塞**——G4 要的是「正式签名状态准确」，ad-hoc 包加如实记录即可
  评估；被永久阻塞的是「随包正式分发」。CEF 运行时也不要求 Developer ID：`runtime-manifest.json`
  记录开发签名即可通过运行时闸门，且从未证明存在对 Developer ID 的因果依赖。
- [ ] 从独立安装位置启动，关闭网络/隐藏源码与 SDK cache/不依赖外部 Chrome；验证浏览器首页、项目登录与 MCP、helper 退出、缺资源时的可读故障。
- [ ] CEF 升级不清 profile；记录 profile format/SDK 版本与备份。做一次旧包→新包有效登录验证；回滚只恢复兼容快照，不强开旧 CEF 去写新 profile。
- [ ] 收集压缩分发大小、安装 bundle、CEF 占比、增量、profile 初始/登录后大小和打包耗时；明确“约 300 MB”量级与实际差别。
- [ ] 写 CEF 更新流程：新 stable/security 版本评估、SDK lock 更新、ABI/bridge 检查、关键回归、发布包验收；许可/第三方声明随版本同步。

**Gate G4：** 用户拿到包即可离线启动内核，运行不依赖 SDK/Chrome/Node/Python；正式签名状态准确。

### T10：Digger 不变、资源对照与规格收口

**Files:** 两产品验收记录、Dozer 用户指南/README、历史原型说明；必要的共享库发布与消费清单。

- [ ] 运行 Dozer 相关单元/集成测试：`cargo test -p dozer-browser-use -p dozer-core -p dozer-client -p dozer-mcp -p dozer-panel-browser`、`cargo test -p dozerd` 与 `cargo test -p dozer-app`；Bytehost 新 core/cef 测试分开跑，真实引擎项记录环境要求。
- [ ] 运行 `cargo fmt --check`、适用 clippy、`bash scripts/check-i18n.sh`、`python3 scripts/audit/check_panel_boundary.py`、`bash scripts/check-shared-deps.sh`、`bash scripts/check-log-scope.sh`；区分既有失败和新增失败，不静默扩大基线。
- [ ] 在 Digger 独立 checkout 以当前 pinned tag 构建/测试；如果有必要重钉 libs，另测新 tag。执行 `cargo test -p digger-desktop`（以其当前 Cargo target 为准）和浏览器实机基线，禁止沿用 Dozer 的临时 path patch 掩盖发布依赖错误。
- [ ] Digger CEF-free：保存 `cargo tree -p digger-desktop`、产物 `otool -L`（含被依赖组件）、bundle inventory、体积对照；确认无 CEF Framework/helper、CEF SDK 下载或启动进程。macOS 上仍能确认 WKWebView/WebKit 路径。
- [ ] Dozer 的 Preview/Editor/App/Todo/群聊等原 wry 视图做可见回归；Dozer 同时保有 WebKit 依赖是预期，不能用“Dozer 链接里还有 WebKit”误判失败。
- [ ] 用 T0 同机/同构建口径记录首启/暖启、1/5 tabs、隐藏/切项目、空闲 CPU、内存、CEF 子进程数量、浏览器崩溃恢复与退出残留；把成本与原 WebKit 对照。若资源失控，先修复再标记正式交付。
- [ ] 清理正式路径中的 WebKit DOM 原型与误导性能力描述，保留可追溯历史文档；更新 MCP/Browser Use 指南、profile scope、首次重新登录、用户接管、网站限制、上传下载与常见故障说明。
- [ ] 按 A01–A10 填表：证据链接、结果、剩余问题、对应测试/实机记录；任何关键 gate 未通过则保持迁移未完成状态。
- [ ] 最终审查三个仓库的 diff/版本/tag/产物，只交付必要变更；未经用户要求不自动推送、打产品版本、发布或替换现有安装。

**完成条件：** Dozer 随包 CEF 与完整 Browser Use 按规格可用；Digger 原 WebKit、登录与浏览行为保留，依赖/包体无 CEF 污染；文档、源码、测试与安装包描述一致。

## 重点审查清单

1. **同页而非双浏览器：** 页面上手动输入的内存状态与 agent 读到的状态一致；同 URL 和相同 Cookie 不足以证明同 target。
2. **profile 与 target 解耦：** 关闭页签不能删除登录，切项目不能重新登录，跨 scope 不意外共享。
3. **真实输入与 frame：** 跨源 iframe/OOPIF、受控输入、IME、遮挡和副作用计数必须用真实引擎验证。
4. **主线程与退出：** 消息泵不阻塞/不忙转，helper 不初始化全应用，browser/observer/Framework 关闭顺序正确。
5. **命令未知结果：** 超时/断线后先观察；幂等不能通过“重复动作再试一次”实现。
6. **发布隔离：** Dozer 引入 CEF 不等于整个共享 workspace 的默认依赖都启用它；Digger 要检查真实包。
7. **无凭据实测替代：** 磁盘文件存在、mock token、编译成功、ad-hoc 签名分别不能替代真实保护页、真实引擎和正式公证。

## 验收产物目录

建议将可公开的汇总放 `docs/superpowers/reviews/`，大截图/日志/二进制放独立测试 artifacts，不提交 SDK 或用户 profile：

- `2026-11-16-dozer-cef-baseline.md`
- `2026-11-16-dozer-cef-feasibility.md`
- `2026-11-16-dozer-cef-browser-use-acceptance.md`
- `2026-11-16-dozer-cef-release-validation.md`（T9/T10 汇总）

报告日期可按实际执行日调整，但 spec/plan 链接与 A/B/T 编号保持可追踪。
