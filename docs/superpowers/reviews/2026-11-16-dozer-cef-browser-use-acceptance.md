# Dozer CEF Browser Use — T8 分层验收（2026-11-22）

> 状态（2026-12-09 更新）：**G1–G4 已通过（带已接受的豁免），Dozer 侧迁移已收口**，见文末
> 「2026-12-09：收口」节。下面从这里起是按时间累积的证据，各段里的「未完成」「未验」是
> **写那一段时的快照**，不是现状。
>
> 以下为 2026-11-22 起的历史说明：本文件只汇总可复核的证据，并明确标出未验项；它不代表
> B01–B12 全部通过，也不代表 G2 人工矩阵通过。B07 行与文末结论于 **2026-11-26** 更新
> 两次：执行端接线，随后 **真机像素验收 31/31**（viewport/full-page/JPEG/预算/隐藏
> target）；B09 行于 **2026-11-30** 补上进行中取消 **15/15**，B12 补上 tab park/unpark 与
> 项目 A/B 隔离 **23/23**（mock password store；不加 mock 时 Cookie 跨重启为
> `cookie:none`，见该节）；其余行仍是原快照。
>
> **2026-12-03 复核（只读审计）**：B12 的两条 Cookie 结论互斥且尚未消解——本文件同时记有
> 「持久化真机 **11/11**（0.5.374）：持久 Cookie 跨 GUI 重启保留」与「不加 mock 时 Cookie
> 跨重启为 `cookie:none`」。支撑「不是项目 scope 或 debug 二进制的问题」这一归因的
> signed-bundle 复跑，经复核实为 **20/21**（失败项恰是 `project 2 starts with a fresh
> profile`）、`git_dirty=true`、二进制旧于源码，该推论**已撤回**；bytehost
> `v0.4.32`→`v0.4.33` 与 CEF 版本**已排除**为原因，未排除的是退出方式差异。详见下文
> 「2026-11-30：B12 tab park/unpark」节的 Cookie 加密环境诊断，与
> [计划文件 2026-12-03 复核节](../plans/2026-11-16-dozer-cef-browser-use.md)。
> 另：0.5.382 发版时 `cargo fmt --check` 与 `scripts/check-log-scope.sh` 仍为红（既存问题，
> 见 [v2 locators 复核](2026-11-30-browser-v2-mcp-locators.md) §7）。
>
> **2026-12-04 消解**：完成 0.5.374 × 0.5.382 的 Cookie bisection（干净树 `77cc4021`，6 次
> 运行；脚本新增 `DOZER_B12_EXIT` 与 HTTP/JS 双 Cookie 断言）——**11/11 的两项持久 Cookie
> 结论撤回**：0.5.374 与 0.5.382 在 no-mock 下跨 GUI 重启都是 `cookie:none`（21/23，只有
> Cookie 两项失败），mock 下都是 23/23。退出方式（SIGTERM vs AppKit graceful quit）、
> Cookie 来源（HTTP `Set-Cookie` vs 页面 JS）、版本与 bundle 路径（dev vs `/Applications`）
> 均已排除；剩余变量是 Keychain 可用性（隔离 `HOME`、ad-hoc 身份）。同一轮把
> `cargo fmt --check`、`scripts/check-log-scope.sh` 与
> `scripts/audit/check_panel_boundary.py` 修绿。详见下文
> 「2026-12-04：B12 Cookie bisection」。
>
> **2026-12-05 v2 输入动作**：hover / type / press_key / check / select / scroll 与 click 的
> `click_count`/`button` 接通 MCP + 宿主，真实引擎 **48/48**（干净提交 `466a330b`，
> `git_dirty=false`，0.5.382）。drag、显式条件等待、iframe 内 ref 与 OOPIF 仍未做；B04/B05
> 仍保持「部分」。
>
> **2026-12-05 P2 自动化补齐**：条件等待（`browser_v2_wait`）、drag（含原生 HTML5 DnD）、
> click 修饰键、`<select multiple>`、同源 iframe 内 ref（深度 1/2）、深度 2 跨源 `data:` frame 输入
> 全部落地，真实引擎 **103/103**（`b72e9c02`，`git_dirty=false`，二进制新于源码，
> `--use-mock-keychain`，0.5.382，证据 `/private/tmp/dozer-p2-evidence-run3/results.json`）。
> OOPIF 仍被 CEF 阻塞（见该节）。详见下文「2026-12-05：P2 自动化补齐（103/103）」。
>
> 构建：`0.5.381`（B09 进行中取消、B12 park/隔离）/ `0.5.378`（B07 element/导航截图）/ `0.5.374`
> （B03 跨 frame 输入）/ `0.5.369`（B03 frame 树）/ `0.5.368`（B09 上传下载）/
> `0.5.367`（B10 诊断）/
> `0.5.365`（B08 对话框/popup）/ `0.5.364`（B07 截图），CEF 156.0.30，ad-hoc 签名。
> 隔离验收使用 `DOZER_STATE_DIR` + 临时 `HOME` 启动独立 `dozerd` + GUI + MCP，不触碰
> 用户日常实例。

## 证据层级

| 层级 | 含义 | 本文件中的标记 |
| --- | --- | --- |
| 单元/契约 | Rust 测试、schema/状态机；不启动 CEF | `unit` |
| 真实引擎 | 真实 CEF fixture（`spike/cef-browser-probe/fixtures`） | `CEF` |
| App-MCP | 隔离 daemon+GUI，经 MCP/真实 UDS 调用 | `MCP` |
| 人工 GUI | 人在真实窗口里操作/观察 | `manual` |

## 核心证据入口

- [v2 observe 桥、operation、后台路由、click/fill、接管、等待用户、并发与重启](
  2026-11-20-browser-v2-observe-bridge.md) §7–§16。
- [阻塞修复：多 tab、慢导航、真实 Keychain 登录跨重启](
  2026-11-19-dozer-cef-blocker-fixes.md) 末节。
- [T5 观察/refs/引擎输入切片](2026-11-20-browser-observe-v2-t5-slice.md)。
- 隔离验收脚本（本机临时）：`/private/tmp/dozer_isolated_v2_acceptance.py`；
  最新一轮 **41/41**，覆盖 about:blank/file:// 观察、v2 click/fill、operation 查询/取消、
  24 并发、重复 request_id、取消/查询、未知/关闭项目、GUI 死亡与重启/旧 ref、等待用户、
  用户接管（AppKit 合成事件）。脚本未提交仓库。
- B07 真机截图验收（本机临时）：`/private/tmp/dozer_b07_capture_acceptance.py`，
  证据 `/private/tmp/dozer-b07-evidence/`（`results.json` + 4 张真实 PNG/JPEG），
  2026-11-26 **31/31**；脚本未提交仓库。
- B08 对话框/popup 验收（本机临时）：`/private/tmp/dozer_b08_dialog_acceptance.py`，
  证据 `/private/tmp/dozer-b08-evidence/results.json`，2026-11-26 **25/25**；
  依赖 bytehost `v0.4.29`；脚本未提交仓库。
- B10 诊断验收（本机临时）：`/private/tmp/dozer_b10_diagnostics_acceptance.py`，
  证据 `/private/tmp/dozer-b10-evidence/`（`results.json` + `console.txt`），2026-11-27
  **17/17**；依赖 bytehost `v0.4.30`（DevToolsEvent 带 target）；脚本未提交仓库。
- B09 上传/下载验收（本机临时）：`/private/tmp/dozer_b09_transfer_acceptance.py`，
  证据 `/private/tmp/dozer-b09-evidence/results.json`，2026-11-27 **17/17**；
  依赖 bytehost `v0.4.31`（DownloadHandler）；脚本未提交仓库。
- B07 element / iframe / 导航中截图验收（本机临时）：
  `/private/tmp/dozer_b07_element_acceptance.py`，证据 `/private/tmp/dozer-b07e-evidence/`，
  2026-11-27 **18/18**；0.5.378，脚本未提交仓库。
- B12 持久化验收（本机临时）：`/private/tmp/dozer_b12_persistence_acceptance.py`，
  证据 `/private/tmp/dozer-b12-evidence/results.json`，2026-11-27 **11/11**；
  纯验证（0.5.374），脚本未提交仓库。**2026-12-03 注**：其中 Cookie 跨 **GUI 进程重启**与跨
  **升级包路径**两项结论，与 2026-11-30 轮的 no-mock 结果互斥；因脚本未入仓，已无法用它对新旧
  bundle 做 bisection，需先重建该脚本或撤回这两项。localStorage/IndexedDB 部分不受影响
  （no-mock 重启后仍为 `ls:A`/`idb:A`，两轮一致）。
- B03 frame 树 / 跨 frame 输入验收（本机临时）：`/private/tmp/dozer_b03_frames_acceptance.py`，
  证据 `/private/tmp/dozer-b03-evidence/results.json`，2026-11-27 **24/24**；
  0.5.374 + bytehost `v0.4.32`（session 透传；探针证明 CEF 会立即 detach OOPIF），
  脚本未提交仓库。
- v2 输入动作验收（**已入仓**）：`scripts/cef/run-v2-locators-acceptance.py`，
  证据 `/private/tmp/v2-input-final-evidence/results.json`，2026-12-05 **48/48**，
  干净提交 `466a330b`、`git_dirty=false`、0.5.382；覆盖 hover/type/press_key/check/select/
  scroll 与 click_count/button。

## B01–B12 矩阵

| 编号 | 结论 | 已证内容 | 未验/缺口 |
| --- | --- | --- | --- |
| B01 | ◐ 部分 | 多 tab 创建/后台读取/关闭（`MCP`，0.5.337）；v2 TabList 新 target 身份；导航、慢导航 `page_not_ready`；GUI 重启后新 target 前缀（`MCP` §15） | **P4 Task 1（2026-12-05，29/29，1 项未测）**：后退/前进/刷新、`target=_blank` 与手势 `window.open` 开出同 scope 新 tab 且带 `opener`、关闭 opener 后 popup 不受影响（见下文 P4 Task 1 节） | 停止（`stop`）无任何 MCP 入口且 v2 未接线（`unsupported_capability`），未测；无手势 popup 被 Chromium 拦截不开 tab；tab 拖拽/激活切换的 v2 语义未验 |
| B02 | ◐ 部分 | v2 observe：URL/title/loading/viewport/frame 树/正文/elements/refs/AX/截断字段（`CEF`+`MCP`，§7、§10）；同源 iframe 元素；跨源/嵌套 frame 内容已由 `browser_v2_frames` 提供 | observe 本身仍未合并跨源 frame（用独立工具替代）；OOPIF、每 frame AX、元素截图未验；分页/范围只验字段存在 |
| B03 | ◐ 部分（P2：frame 内 ref 与深度 2 输入已证） | **P2 真机 103/103**：observe 为深度 1、深度 2 同源 iframe 内元素给出 ref（`frame-N`、`frame-N-M`），ref click/fill 各恰好生效一次；frame 重载后旧 ref（含其下深度 2）得 `stale_element` 且计数不变；深度 1、深度 2 的跨源 `data:` frame 用 CSS + frame id 真正点中按钮（深度 2 的 owner 盒在主视口坐标，**不需要**沿父链累加，见下节）。页面 locator 支持 ref/role+name/label/text/CSS 与 open Shadow DOM（`CEF` T5 8/8）；宿主 target/generation/document/snapshot 校验；进程实例前缀（§15）；**frame 树 + 跨 frame 输入真机 24/24（0.5.374）**：同源/data 跨源/depth-2 嵌套 frame 用 isolated world 读到文本、元素、viewport、owner 偏移；`browser_v2_click/fill` 可通过 `frame` 在 depth-1 同进程跨源 frame 内点击/输入（context + owner 偏移） | **OOPIF 被 CEF 阻塞**：`Target.attachedToTarget` 后约 2ms 就 `Page.frameDetached`，page session 的 frame tree 也不含它（已试 `waitForDebuggerOnStart` + `Runtime.runIfWaitingForDebugger`）；每 frame AX、与 observe 合并未做；跨源 frame 内元素没有 ref（只有 CSS/role locator + frame）；2026-12-05 复查 OOPIF 仍被阻塞（见下节） |
| B04 | ◐ 部分（P2：drag 与修饰键已证） | **P2 真机 103/103**：`browser_v2_drag`（pointer 事件排序列表 pointerdown/up 各一次、原生 HTML5 draggable 经 `Input.setInterceptDrags` 得到 dragstart+drop 载荷）；click 修饰键 `modifiers`（shift 单独、meta+alt 组合各恰好一次，未知值 `-32602`）。单次左键 click（`CEF`+`MCP`，#box 计数）；禁用目标 `not_interactable`；用户真实输入检测；**2026-12-05 真机 48/48**：click_count=2 触发 dblclick、右键触发 contextmenu、hover 触发 mouseenter、滚轮页面/容器滚动 | 遮挡/滚动后重新定位未单独验；ctrl+click 在 macOS 是右键（弹原生菜单），故修饰键用例用 meta+alt |
| B05 | ◐ 部分（P2：drag 与多选已证） | **P2 真机 103/103**：drag 起点/终点任一端缺失、隐藏或在视口外时零鼠标事件（计数不变）；`<select multiple>` 选两值恰为这两值、再选一值整组替换、含未知值整体失败且选中集合不变。fill `replace=true`（`CEF`+`MCP`，fill+submit）；legacy click/fill/scroll 真实 CDP 输入；登录页等待用户；**2026-12-05 真机 48/48**：type 两次追加不覆盖、字符/Enter keydown、页面级 Escape、check 设/取消/重复不翻转/非 checkbox 拒绝、select 改值/单选多值/未知值 | `replace=false` 未接；IME/受控表单只做基础；drag 的目的端必须已在视口内（起点会被滚入视野，终点不滚动，避免起点坐标漂移） |
| B06 | ◐ 部分（P2：条件等待已证） | **P2 真机 103/103**：`browser_v2_wait` 的 element_visible / element_hidden / text_contains / url_matches（pushState）/ document_ready 各自轮询到条件成立（1.2s 延迟页，耗时落在 0.5–6s）；DOM 整体替换后仍等到新节点；不存在的元素在 `timeout_ms`±500ms 报 `timeout`；歧义定位立即 `ambiguous_target`；缺字段 `-32602`。导航中 `page_not_ready`（0.35s 慢导航）；请求 deadline；GUI 离线/项目关闭即时失败（§14–§16） | 用户接管取消等待只有单测（真机无法伪造真实用户输入）；长 operation/进度未做；固定 sleep 仍出现在测试侧 |
| B07 | ◐ 部分 | 契约半片 + 单测（`dozer-browser-use/src/capture.rs`：CDP 解码、`capture_params`、预算判定、artifact 命名/清理计划）；MCP `browser_v2_screenshot` 返回标准 image content + structured 元数据；GUI 执行端（`Page.captureScreenshot` → 解码 → 预算 → `.part`+rename 落盘并即时清理 → `CaptureV2`）；**真机 31/31（0.5.364）**：viewport/full-page/JPEG/预算/隐藏 target/绑定；**element/iframe/导航中 18/18（0.5.378）**：主页面元素与同进程 iframe 内元素按元素框出图（像素与尺寸校验）、截图期间导航返回 `page_not_ready`（0.15s）并在加载完成后恢复、element 缺 css / viewport 带 css 为 `-32602` | **P4 Task 2（2026-12-05，45/45）**：tab 切换 park 后截图读回（隐藏 tab 现在明确 `target_unavailable`，不再返回别的页的像素；解 park 后像素正确）、超长页 full-page 在引擎上限前出图、超限立即带尺寸拒绝（见下文 P4 Task 2 节） | OOPIF 内元素（OOPIF 被 CEF 阻塞）、iframe 整块区域/滚动裁剪、**项目切换/隐藏整个面板**后的读回（只测了 tab 级 park，面板级按同一 `visible` 判据拒绝但未单独真机跑）、真实站点/登录页与人工可读性未验；G3 需要 |
| B08 | ◐ 部分 | alert/confirm/prompt/beforeunload 真机 **25/25**（`CEF`+`MCP`，0.5.365）：pending 列举、accept/dismiss、prompt 文本回填、beforeunload 取消留在原页/确认离开、30s 未答自动取消、popup url/opener 记录且不创建未跟踪 target、未知 dialog_id 为 `invalid_params` | 真实站点对话框与 opener 的 UI 展示未验；**P4 Task 2（2026-12-05）**：对话框挂起期间 observe/click/fill/viewport 与 full-page 截图都在 0.03 s 内以 `page_not_ready` 失败并点名 dialog id 与 `browser_v2_dialog`，回答后同 target 立即恢复且点击只落一次，30 s 自动取消后也恢复（见下文 P4 Task 2 节）；B01 的 popup 新 tab 与 opener 已在 P4 Task 1 完成 | 真实站点对话框；无人工 GUI |
| B09 | ◐ 部分 | 真机 **17/17**（`CEF`+`MCP`，0.5.368）：上传经 CDP `DOM.setFileInputFiles`；MCP 侧 canonicalize + 项目根限制（拒绝项目外文件、符号链接逃逸、目录、非 file-input、>8 文件）；下载由 CEF `DownloadHandler` 写入 `artifacts/downloads`，记录 state/bytes/percent/path、target 绑定、不可执行，超过 `max_download_bytes` 自动取消并标 `too_large`；已完成下载的 cancel 返回 `invalid_params`。**进行中 cancel 真机 15/15（0.5.381，2026-11-30）**：慢速 16 MiB 附件先到 `in_progress`/有字节，cancel 后异步进入 `canceled`、保留部分字节且不留下完整文件；页面仍可 observe，后续小下载仍完成，未知 id 与已完成 cancel 均干净失败 | **P4 Task 4（2026-12-05，29/29，3 项未测）**：agent 动作触发的原生文件选择器被拦截并让页面得到 `cancel`（不再留下原生窗口），上传/下载失败路径与取消回归通过（见下文 P4 Task 4 节） | **geolocation/notifications 权限提示**仍是缺口（页面回调永不触发，dozer 侧无 CDP 路径，需要 bytehost，见 `2026-12-05-bytehost-needs-file-chooser-and-permissions.md`）；人亲手点“选择文件”仍得到真选择器这一点未人工验证；面板按钮/真实站点下载与人工 GUI；进行中 cancel 是 MCP 路径，不是用户点击面板取消；上传只支持主 frame CSS |
| B10 | ◐ 部分 | console/page_error/失败请求真机 **17/17**（`CEF`+`MCP`，0.5.367）：每 target 256 条环形缓冲、`dropped` 计数、每页 50 条 newest-first、kind 过滤、请求总数、target/document 绑定；URL 的 userinfo/fragment/敏感 query 值脱敏，永不采集 header/body | **P4 Task 3（2026-12-05，25/25，1 项未测）**：请求记录带 `status`/`duration_ms`/`resource_type`（HTTP >=400 与传输失败为 `request_failed`，成功但 >=1 s 为 `request_slow`），`since_ms`/`until_ms` 闭开区间过滤，console 跨通道去重，脱敏与“不采集 header/cookie/body”真机断言（见下文 P4 Task 3 节） | 面板 UI、真实站点与**后台项目 target 的诊断读取**（harness 无法自动打开第二个项目，标未测）未验；无人工 GUI |
| B11 | ◐ 部分 | `AwaitingUser` 密码/CAPTCHA 只读探测；登录页 observe 不解锁；`UserTakingOver` + AppKit 真实输入监视 + 写命令取消/`user_interrupted`；面板 chip/交还按钮（视图级） | 真实人工输入密码/扫码/验证码后 agent 继续未验；系统 UI/文件选择器；面板按钮点击无 e2e；CAPTCHA 为启发式 |
| B12 | ◐ 部分 | 真实 Keychain 登录 + Cmd+Q flush + 重启保持（`MCP`，0.5.337）；GUI 重启 target 身份不串；**持久化真机 11/11（0.5.374）**：localStorage + IndexedDB 在关闭/重开 tab、GUI 进程重启、以及从另一路径启动的升级包后都保留；**其中持久 Cookie 跨 GUI 重启与跨升级包路径两项已于 2026-12-04 撤回**（旧脚本未入仓、不可复现；新脚本在 0.5.374/0.5.382 no-mock 下均为 `cookie:none`，见 2026-12-04 节）；`/reset` 登出清 Cookie 但保留 localStorage/IndexedDB；项目 profile 固定在 `<state>/browser/cef/profiles/project-p1`。**park/isolation 真机 23/23（0.5.381，2026-12-01，mock password store）**：填表+滚动后开第二 tab、切走/切回两轮，未提交值/scroll/target/document 不变，关第二 tab 不影响 tab 0；项目 1 A 与项目 2 B 的 localStorage/IndexedDB/Cookie 跨重启互不可见，profile 目录分离。**Cookie 加密环境（2026-12-04 bisection）**：no-mock 时 HTTP `Set-Cookie` 与页面 JS 持久 Cookie 跨 GUI 重启都丢失，`dozer-cef.log` 报 `Encryption is not available`；已排除 bytehost `v0.4.32`→`v0.4.33`、CEF 版本、退出方式（SIGTERM）、Cookie 来源与 bundle 路径（dev vs `/Applications`）；未排除的是 Keychain 可用性（隔离 `HOME`/ad-hoc 身份）。mock 下 23/23。**2026-12-07 linked 模式（真实 Keychain，无 mock）23/23，Cookie 跨重启保留**；同日修复 Cmd+Q 崩溃后真实登录跨退出重启保持（0.5.383，见该日小节） | 关闭/重开 tab（新导航，预期不保留）、GUI 内切项目/隐藏面板 park、Global scope 行为隔离、降级/回滚、按 scope 清理 UI、真实站点 cookie 过期未验；无人工 GUI；11/11 的 Cookie 两项已撤回而非另立回归 |

## 已明确失败/不可自动化的项

1. **G2 人工矩阵**：IME、wry 同窗、切项目、表单保活、系统对话框仍未人工验收；本环境没有
   Screen Recording/Accessibility 权限，`screencapture` 与 `cliclick` 不可用，面板 chip/按钮
   只有视图构建与状态机证据。
2. **多项目后台成功路径**：需要项目 B 在本进程先访问过（retained target）；本环境无法自动
   切项目，故只有“未知/关闭/离线”的失败分类和单项目并发证据。
3. **App-MCP 端到端仍基于 file://**：隔离第二个 GUI 实例的 HTTP 导航不启动；真实站点/登录
   只在已安装主实例上做过有限验证。

## 2026-11-26：B07 执行端接线（真机像素仍未验）

11-25 的两个提交只落了契约半片与 MCP 工具，GUI 侧 `ActionV2::Screenshot` 还落在 catch-all 的
`unsupported_capability`。本轮把执行端接上：

- `crates/dozer-app/src/browser_native/cef.rs`：`run_v2` 新增 Screenshot 分支 →
  `start_native_capture`（`Page.enable` + `Page.captureScreenshot`，参数由 `capture_params` 产出，
  隐藏 target 用 `fromSurface=false` 走渲染器读回）→ `finish_native_capture`（解码 → 预算 →
  落盘 → `CaptureV2`）。pending 表接进 `cancel_pending`、`poll` 的到期清理与 `next_wake`。
- 截图按只读处理：不向 takeover tracker 申请许可，也**不**调 `observed()`——它不产出 refs，
  清掉 re-observe 要求会让 agent 拿着过期 ref 去写。用户接管因此不打断在飞的截图。
- 超预算错误的文案与 `detail` 由 `capture::over_budget_error` 单点产出，MCP 测试改为调用它，
  两侧不再各存一份字面量。
- `store_capture` 先按 `plan_artifact_sweep` 清理再写 `<name>.part` 并 rename，稳态恰好等于
  `ArtifactRetention::max_files`；这是 `screenshots_root()` 与 `plan_artifact_sweep()` 的第一个
  生产调用方（此前两者只有测试在调）。
- 顺带把三处重复的 scope/target/document/loading 解析收成 `resolve_native_target`，避免截图
  路径与 observe/input 路径各自漂移（少一处 loading 检查就会截到导航中的页面）。

**验证边界：** `--features cef-browser` 下 `cargo check`/`clippy` 干净，`cargo test -p dozer-app
--features cef-browser` 1150 passed / 0 failed（含新增的 `store_capture` 落盘与清理测试），
`cargo test -p dozer-browser-use` 45+15 passed，`cargo test -p dozer-mcp --test
browser_v2_screenshot` 12 passed；`cargo fmt --check`、`check-shared-deps.sh`、
`check_panel_boundary.py`、`check-i18n.sh` 通过。`check-log-scope.sh` 仍失败，但报的是
`cef_helper.rs:9`、`cef.rs:497/513` 三处**既有** `eprintln!`（HEAD 上同样失败），本轮未新增。
**以上全是编译期与纯函数级证据：没有启动过真实 CEF，一张真实页面截图都还没产出。**

本机为了拿到编译回路装了 `cmake`/`ninja` 并跑 `scripts/cef/fetch-cef.sh`（CEF 156.0.30，sha256
校验通过）。该脚本此前不写 `<CEF_DIR>/archive.json`，而 `cef-dll-sys` 的 build script 要从中读
归档名做版本闸门，导致它填好的缓存会被判定无效并重新下载——已修，脚本现在会补写该文件。

## 2026-11-26：B07 真机像素验收（31/31）

用 target bundle `0.5.364`（CEF 156.0.30）在隔离 `DOZER_STATE_DIR` + 临时 `HOME` 里启动真实
daemon + GUI + MCP，fixture 全部 `file://`。脚本 `/private/tmp/dozer_b07_capture_acceptance.py`，
证据 `/private/tmp/dozer-b07-evidence/`（`results.json` + 4 张真实图片）。

- **viewport**（`input.html`）：PNG 1252×1604（CSS 626×802，DPR 2，38,718 B，217 色）；
  与 `Observation.viewport` 成比例，MCP `content[1]` 的 base64 字节数与 artifact 一致，
  截图的 `target`/`document_id` 与 observe 相同。
- **jpeg**：q70 输出 1252×1604、33,796 B 的真实 JPEG（`FFD8`）；`png + quality` 被
  `-32602` 拒绝而不是静默忽略。
- **预算**：`max_bytes=1024` 返回 `failed/unsupported_capability`，`detail` 带
  `actual_bytes`/`limit_bytes`，不产生 artifact，MCP `isError=true`。
- **element**：`capture=element` 明确 `failed/unsupported_capability`（未接线，不降级）。
- **operation**：截图完成后用 operation id 查回同一 artifact（缓存终态）。
- **full-page**（`tall.html`：2400px 渐变 + 220px 纯红底带，文档 2620 CSS px）：
  viewport 1252×1604，底部 400px 内 **0** 个红色像素；full-page 1222×5240
  （= 2620 × DPR 2），底部 400px 内 **474,701** 个红色像素——证明
  `captureBeyondViewport` 在 windowed widget 上确实越过视口；宽度少 30 设备像素 =
  15 CSS 滚动条。
- **隐藏 target**：`open_tab` 后取 inactive target，`fromSurface=false` 读回
  1252×1604、217 色的真实像素，结果 target 与请求 target 一致。
- **保留上限**：本轮的 screenshot artifact 数量在 64 文件上限内。

环境注记（会误导后续隔离验收）：

- `DOZER_STATE_DIR` 只覆盖 socket/DB/日志/CEF profile；`layout.json`、`open_projects.json`、
  `panel_layouts.json` 在 `config_dir()`（`~/Library/Application Support/ai.byteboy.dozer`）。
  只设 `DOZER_STATE_DIR` 时 GUI 仍读用户真实布局（project 1 是 Files），不会创建 Web 面板/
  CEF target。2026-11-20 记录 §4 的“这些文件全部落在指定目录”不准确；隔离运行必须同时
  覆盖 `HOME`，不要临时改用户真实配置。
- 临时 `HOME` 还避免 daemon 回填真实 agent 历史：首次误用真实 `HOME` 时回填了 428 条会话、
  DB 约 900MB，GUI 卡在初始同步。
- 验收后已终止隔离 GUI/daemon/helper 并删除临时 state；用户运行中的实例未替换。

**仍未验：** element/iframe 元素裁剪、导航中截图（`page_not_ready`）、项目切换或隐藏面板
park 后的读回、真实站点/登录页、人工视觉可读性；G3 仍未通过。

## 2026-11-26：B08 对话框与 popup（25/25）

Bytehost 先发了 `v0.4.29`（`bc2162d4`）：`JSDialogHandler` 记录 alert/confirm/prompt 与
beforeunload 并把 CEF callback 暂存；`pump()` 对超过 30s 未处理的对话框执行取消；新增
`pending_dialogs` / `respond_dialog`；`on_before_popup` 记录 url/opener 后仍阻断未跟踪 popup。
Dozer 侧追加 v2 `ActionV2::DialogList/DialogHandle` 的结果字段（`dialogs`/`popups`）、GUI 执行端
与 MCP `browser_v2_dialogs` / `browser_v2_dialog`。

0.5.365 隔离实例（`DOZER_STATE_DIR` + 临时 `HOME`，file:// fixture，脚本
`/private/tmp/dozer_b08_dialog_acceptance.py`，证据 `/private/tmp/dozer-b08-evidence/results.json`）
**25/25**：

- alert：点击后出现 pending dialog，绑定 observe 的 target，message 为页面原文；renderer
  被阻塞时 `browser_v2_dialogs` 仍可查询；accept 后页面恢复并执行后续脚本。
- confirm：dismiss 回传 `false`，页面收到 `confirm-result:false`。
- prompt：带 `default_prompt`；accept 时 `prompt_text` 回填，页面收到 `prompt-result:小测`。
- 未知 `dialog_id` 返回 `failed/invalid_params`，不是 internal 或挂死。
- popup：`window.open` 被拦下并记录 url/opener（opener 就是当前 target），target 数量不变。
- beforeunload：真实点击链接触发；dismiss 后仍停在 `beforeunload.html`，再次点击并 accept
  后到达 `plain.html`——没有擅自接受导致数据丢失。
- 超时：不回答 alert，约 30s 后由 runtime 自动取消，页面继续执行（不永久挂死队列）。

**仍未验：** 真实站点的对话框；对话框挂起期间对 observe/写命令的预算与队列释放没有单独
计时（只有“列表仍可用 + 30s 恢复”）；popup 仍只记录不打开；无人工 GUI。

## 2026-11-27：B10 Console / Network 诊断（17/17）

Bytehost `v0.4.30`（`6a48b7f`）给 `DevToolsEvent` 带上 target 归属（共享事件队列原本会丢掉
browser id）。Dozer 在 `TargetCreated` 后为每个 target 打开 `Runtime`/`Log`/`Network` 三个域，
把事件记进每 target 256 条的环形缓冲；v2 新增 `Diagnostics` 结果
（`entries`/`dropped`/`truncated`/`requests`）与 MCP `browser_v2_diagnostics`
（`kind` + `page`，每页 50，新在前）。URL 进缓冲前去掉 userinfo/fragment，并把敏感 query
值替换为 `redacted`；header/body 从不读取。

隔离实例 0.5.367（file:// fixture，脚本 `/private/tmp/dozer_b10_diagnostics_acceptance.py`，
证据 `/private/tmp/dozer-b10-evidence/`）**17/17**：

- console：log/error 文本与级别；CDP 的 warn 类型是 `warning`（按引擎原样保留）。
- page_error：未捕获异常带 message、source url 与行号。
- request_failed：`ERR_UNSAFE_PORT`、method GET；URL 保留 `ok=1` 且
  `access_token=redacted`，原始 secret 不出现在任何返回里。
- 300+ 条日志：`dropped > 0`，环形保持 256 条；page 0 = 50 条且 `truncated=true`，
  page 5 不再截断；时间戳新在前。
- 诊断绑定 observe 的 target/document；未知 `kind` 返回 `failed/invalid_params`；
  `requests` 汇总 ≥ 2。

**仍未验：** 时间过滤、响应状态/耗时等更完整的请求摘要（当前只有失败请求 + 总数）、
console API 与 Log 域的重复去重、面板 UI、真实站点与后台项目；无人工 GUI。

## 2026-11-27：B09 上传与下载（17/17）

Bytehost `v0.4.31`（`8604a19`）新增 CEF `DownloadHandler`：下载写入
`browser/cef/artifacts/downloads/`，文件名经清洗并去重，记录 `state`/`received`/`total`/
`percent`/`path`，超过 `max_download_bytes` 自动取消并标 `too_large`。Dozer 新开
`max_download_bytes`（可用 `DOZER_CEF_MAX_DOWNLOAD_BYTES` 覆盖），v2 增加
`Upload`/`DownloadList`/`DownloadCancel` 与 MCP `browser_v2_upload` /
`browser_v2_downloads` / `browser_v2_cancel_download`。上传走 CDP
`DOM.setFileInputFiles`（不弹原生选择器）；MCP 在发送前 canonicalize 每个路径并限制在
项目根内、只接受普通文件、最多 8 个 / 单个 64 MiB / 总计 128 MiB。

隔离实例 0.5.368（file:// fixture，脚本 `/private/tmp/dozer_b09_transfer_acceptance.py`，
证据 `/private/tmp/dozer-b09-evidence/`）**17/17**：

- 上传两个项目内文件后，页面 `<input type=file>` 的 change 事件收到
  `b09-upload-a.txt:<size>,b09-upload-b.txt:<size>`；结果绑定 observe 的 document。
- `/etc/hosts`、指向 `/etc/hosts` 的符号链接、目录路径都以 `-32602 invalid_params` 拒绝；
  选择非 file-input（`body`）得到 `failed/not_interactable`。
- 点击页面按钮触发 blob 下载：`hello.txt` 状态 completed、14 字节、100%、路径在
  downloads 根内、内容与页面 blob 一致、target 绑定正确、文件不可执行。
- 已完成下载再 cancel 返回 `failed/invalid_params`。
- 上限 256 KiB 下下载 16 MiB blob：状态 canceled、`interrupt_reason=too_large`。

**仍未验：** 进行中下载的手动 cancel 未在真机单独计时（只有超限自动取消与单测）；
原生文件选择器/用户手选、真实站点下载、面板 UI、上传的 iframe/shadow DOM 元素；
无人工 GUI。

## 2026-11-30：B09 进行中下载取消（15/15）

驱动已入仓：`scripts/cef/run-b09-download-cancel-acceptance.py`。它启动隔离
`dozerd` + 真实 CEF GUI + 本地 HTTP fixture，通过 bundle 内 `dozer-mcp serve` 的 stdio
调用 MCP；fixture 提供 16 MiB 的慢速附件（64 KiB/50 ms）和一个小附件。运行在干净提交
`22135743` 的 bundle 上（`dozer`/`dozer-mcp` 均构建于 16:44:25–26 +08:00），
`git_dirty=false`，`binaries_newer_than_sources` 两项为 true；
`started_at=2026-11-30T08:48:31+00:00`、`finished_at=08:48:48+00:00`。
证据：`/private/tmp/dozer-b09-cancel-state-evidence/results.json`。

**15/15**：

- 页面点击 “Download slow” 后下载进入 `state=in_progress`，`total_bytes=16 MiB`，
  cancel 前已收到 `received_bytes>0`。
- `browser_v2_cancel_download` 请求返回 completed；CEF 只能从 `on_download_updated`
  取消，状态随后异步变为 `canceled`，`received_bytes < total_bytes`。
- 取消 2 秒后仍为 `canceled`，不出现 `completed`；`path` 指向的 partial 文件不存在或
  ＜ total，不会留下完整文件。
- cancel 后页面仍可 `browser_v2_observe`（completed）；再点 “Download small”，
  100 KiB 附件仍能完成，说明下载 handler/队列未卡死。
- 未知 download id 干净失败（当前先过项目归属，报 `target_unavailable`；也接受
  `invalid_params`）；对已完成的小下载再 cancel 返回 `failed/invalid_params`。

**仍未验：** 面板按钮/系统下载 UI 的人工取消、原生文件选择器、真实站点下载、
上传 iframe/shadow DOM 元素；无人工 GUI。B09 仍为「部分」。

## 2026-11-27：B03 跨源/嵌套 frame 与跨 frame 输入（24/24）

纯 dozer 实现（0.5.374）：`FrameList` 先用 `Page.getFrameTree` 取全树，对每个非主 frame 走
`Page.createIsolatedWorld` → `DOM.getFrameOwner` → `DOM.getBoxModel` → `Runtime.evaluate`
（固定的有界 `FRAME_SCRIPT`），返回文本、交互元素、viewport 与 owner iframe 的 content-box
偏移。FrameList 会把每个已加载 frame 的 isolated-world context 与偏移缓存下来；
`browser_v2_click/fill` 新增 `frame` 参数，对 depth-1 的同进程跨源 frame，用该 context 执行
locator 脚本、把元素坐标加上 owner 偏移后再向页面 session 发引擎输入。元素坐标是 frame
本地 CSS 整数，偏移相对父 frame。

隔离实例 0.5.374（fixture：file:// 主页面 + 同源 iframe + `data:` 跨源 iframe + HTTP 跨站
iframe；同源 iframe 内再嵌 depth-2 `data:` iframe；脚本
`/private/tmp/dozer_b03_frames_acceptance.py`，证据 `/private/tmp/dozer-b03-evidence/`）**24/24**：

- frame 树包含主 frame、同源 frame、`data:` 跨源 frame、depth-2 嵌套 frame，depth 为
  0/1/1/2；嵌套 frame 的 `parent_id` 指向同源 frame。
- 三个非主 frame 都通过 isolated world 读到文本；跨源 `data:` frame 的按钮以
  `role=button` + `name` 返回，坐标在自身 viewport 内；每个 frame 都有 viewport 与
  owner 偏移。
- **跨 frame 输入**：用 data frame 的 `frame_id` 调 `browser_v2_click`，按钮文案变成
  “data clicked”；调 `browser_v2_fill` 后 frame 内出现 `input:跨源输入`；未知 frame id 返回
  `invalid_params`。
- **OOPIF 未过（CEF 平台限制）**：HTTP 跨站 iframe 的页面确实加载（本地服务器 200），
  但 CEF 在 `Target.attachedToTarget` 后约 2ms 就发 `Page.frameDetached`；
  `waitForDebuggerOnStart: true` + `Runtime.runIfWaitingForDebugger` 也留不住 session，
  page session 的 `Page.getFrameTree` 也不含该 frame。bytehost v0.4.32 已提供
  session 透传与 `send_devtools_in_session`，但 dozer 现在不启用 auto-attach，等 CEF 支持
  后再接。这条在验收里作为已知缺口记录，不当作通过。

**仍未验：** OOPIF（等待 CEF 支持 flat session 的 OOPIF）；depth>1 嵌套 frame 的输入
（需要沿 parent 组合偏移）；frame 内 ref 动作、每 frame AX、把 frame 内容合并进 `observe`；
人工 GUI。

## 2026-12-07：B12 真实 Keychain（linked 模式，23/23）

用户在桌面运行（agent 代为启动，日常 Dozer 已退出）：
`DOZER_B12_KEYCHAIN=linked DOZER_B12_APP_ARGS="" python3 scripts/cef/run-b12-park-scope-acceptance.py`

- 构建 0.5.382，commit `ee901865`，`git_dirty=false`，`binaries_newer_than_sources` 两项 true；
  `dozer` sha256 前缀 `0238b37c29556df3`，`dozer-mcp` `fbfa8c54ab6a1f9e`。
- `keychain_mode=linked`，`app_args` 为空（无 mock password store），`exit_mode=graceful`。
- **弹出了 Keychain 授权框**（用户确认）。
- **23/23**：两个项目的 HTTP 与 JS 持久 Cookie 跨 GUI 重启保留，且互不可见。
- 证据 `/private/tmp/dozer-b12-park-scope-state-evidence/results.json`（临时目录，可能被清理，关键字段见上）。

与 2026-12-04 的 no-mock 结果对照（均为 ad-hoc 包）：

| Keychain | mock password store | 真实 Keychain（无 mock） |
|---|---|---|
| 隔离 `HOME` | 通过 | 失败（`cookie:none`） |
| linked | 未跑（不需要） | **通过** |

判读：此前的 Cookie 丢失来自隔离 `HOME` 里没有可用钥匙串，不是 ad-hoc 签名身份；P1 Task 1 Step 6 不需要做。
范围限制：脚本是从外部进程请求应用退出（`NSRunningApplication.terminate`），**不覆盖用户按 Cmd+Q 的路径**（见下节，该路径当时会崩溃，同日已修复）；
Cookie 来自脚本化 fixture，不是真实保护页的人工登录；不代表正式签名包。

## 2026-12-07：真实保护页登录经 Cmd+Q 后丢失（失败，G2 第 10 项与 9a）

被测：构建目录的 `Dozer AI Coder.app` 0.5.382（与上节同一二进制），ad-hoc，真实 `HOME` 与真实 profile
（`<state>/browser/cef/profiles/project-p1`）。页面 `github.com/settings/profile`。

- 用户登录成功（日志 15:12:30 `title=Your profile`），Cmd+Q 后重开，回到登录页。未弹 Keychain 授权框。
- 15:11:46、15:12:36、15:13:09 三次退出都是崩溃（`~/Library/Logs/DiagnosticReports/dozer-2026-12-07-15*.ips`），
  日志为 `winit … event_handler.rs:135: tried to handle event while another event is currently being handled`，
  随后 `panic in a function that cannot unwind`。项目 Cookie 库无 github 记录，文件时间停在 12-03。
- 调用栈（15:12 那份）：`Runner::user_event 路径 → sync_previews → CefBackend::sync/poll → CefRuntime::pump`
  → Chromium → `-[NSMenu performKeyEquivalent:]` → `-[NSApplication terminate:]`
  → winit `app_will_terminate` 重入事件处理器 → abort。`exiting` 未执行，CEF 未 shutdown，Cookie 未落盘。
- 同一条 panic 在 11-30、12-01 的 `dozer-app.log` 里已出现过。

## 2026-12-07：Cmd+Q 崩溃修复与复测（登录保持通过）

两处根因，先后两个提交：

1. `0b6c2a8f`：`terminate:` 改为只记退出请求，由 `about_to_wait` 调 `event_loop.exit()`，消除上节的 winit 重入。
2. `4a778258`：只带第 1 个修复的包，16:12:59、16:13:32、16:13:47 三次退出在 `CefBackend::shutdown → pump`
   里崩溃（`-[NSApplication isHandlingSendEvent]: unrecognized selector`），无 `shutdown_complete`；用户当时看到登录仍在。
   修法是给 `NSApplication` 补 `CefAppProtocol` 并在 `sendEvent:` 期间置位。

复测：`/Applications/Dozer AI Coder.app` 0.5.383（`2e54bd43`），真实 `HOME` 与真实 profile。

- **用户确认**：网页焦点 Cmd+Q、终端焦点 Cmd+Q、Dock 退出三种都试过，登录保持。
- 日志核对：17:09:30、17:09:54（本地时间）两次退出有 `CEF shutdown_complete`（`remaining_targets=0`，
  `shutdown_ms` 855 / 54），无新崩溃报告、无新 panic。第三种退出在核对时尚无日志记录，以用户确认为准；
  日志也分不出各次的退出方式。
- 重新打包后首次启动弹出 “Chromium Safe Storage” 钥匙串授权框（推测因 ad-hoc 签名身份随构建变化）。
- 未做：`check-exit-residue.sh` 与整体退出耗时（G2 9a）、关主窗口退出（9b）、卡死渲染器（9c）、系统注销/关机。
- 另有未查问题：16:10:30 旧包点窗口关闭按钮时在 `cef_initialize` 内段错误（`dozer-2026-12-07-161030.ips`）。

## 2026-11-27：B12 持久化与恢复（11/11）

纯验证（0.5.374，无代码改动）。本地 HTTP fixture 在每次加载时把 localStorage `b12_runs`
加一、读写 IndexedDB `b12db/kv`，并显示持久 Cookie `b12_cookie`；首次通过 `/init` 设置
Cookie，`/reset` 登出。隔离实例（`DOZER_STATE_DIR` + 临时 `HOME`，脚本
`/private/tmp/dozer_b12_persistence_acceptance.py`，证据 `/private/tmp/dozer-b12-evidence/`）
**11/11**：

- 首次加载：`runs=1`、`idb=idb-1`、Cookie 已设置。
- 关闭 tab 再 `open_tab` 同一 URL：`runs=2`，IndexedDB 与 Cookie 都在（profile 未丢）。
- 只重启 GUI 进程（daemon 保持）：`runs=3`，IndexedDB/Cookie 保持；profile 位于
  `<state>/browser/cef/profiles/project-p1`。
- 用 `ditto` 把 bundle 复制到另一路径并启动（模拟升级包路径）：`runs=4`，存储与 Cookie
  保持——profile 不随安装路径变化。
- 访问 `/reset` 登出后再加载：Cookie 变 `none`，但 localStorage/IndexedDB 保留
  （`runs=5`、`idb=idb-1`）。

**2026-12-03 复核：本节 Cookie 结论存疑，不计为通过。** 上面第 2–4 项（跨 tab 关闭重开、
跨 GUI 进程重启、跨升级包路径）都断言 Cookie 保留，但 2026-11-30 那轮在**同为 ad-hoc + 隔离
`HOME`/`STATE`、同为 CEF 156.0.30、不加 mock** 的条件下测得 `cookie:none`。两次环境同类，
「ad-hoc/隔离环境的 Keychain 限制」解释不了差异——若纯属环境限制，本节也应失败。已排除
bytehost `v0.4.32`→`v0.4.33` 与 CEF 版本（见下节）；未排除的差异是**退出方式**：本节脚本用裸
`gui.terminate()`（SIGTERM），而 `run-b12-park-scope-acceptance.py` 的 `stop_gui()` 注释明确
SIGTERM 绕过 winit `exiting` 导致 CEF 不刷 cookie store，故改用 AppKit graceful quit + 5 秒
flush。**方法更差的一次通过、方法更严谨的一次失败**，说明两次至少有一次测的不是它声称的东西
（例如服务端 `Set-Cookie: Max-Age=86400` 与页面 JS 写 cookie 在 OSCrypt 是否介入上不同）。
反向旁证：[T3 profile 复核](2026-11-17-browser-profile-t3.md) 早在 11-17 即记录 Cookie 持久化
是在 **mock Keychain** 下验证的，即 mock 依赖比本节早两周，**本节的 no-mock 结果才是离群值**。
localStorage/IndexedDB 部分两轮一致，不受影响。

**2026-12-04 bisection：撤回本节两项 Cookie 结论。** 新脚本在干净树 `77cc4021` 上重跑：
0.5.374（`1e016580` 重建）与 0.5.382 在 no-mock 下跨 GUI 重启都是 `cookie:none`/`jsck:none`
（各 21/23，仅 Cookie 两项失败），mock 下 23/23；退出方式与 Cookie 来源都不是差异来源
（见「2026-12-04：B12 Cookie bisection」）。旧脚本未入仓，**11/11 的 Cookie 两项无法复现，
不再计为通过**；localStorage/IndexedDB 的保留结论不受影响。

**仍未验：** 关闭/重开 tab 的未提交表单与滚动位置（重开走的是新导航，按设计不保留）；
Global/项目 A/B 的 storage 隔离（已由 2026-11-30 轮 23/23 覆盖，mock password store 下）；
降级/回滚；按 scope 清理的 UI；真实站点 Cookie 过期/服务端失效；
真实 Keychain 路径（需要真实 `HOME` 或可用 Keychain 的环境，见 2026-12-04 节）。

## 2026-11-30：B12 tab park/unpark 与项目 A/B 隔离（23/23，mock password store）

驱动已入仓：`scripts/cef/run-b12-park-scope-acceptance.py`。运行在干净提交
`71ab4d96` 的 bundle 上（`dozer`/`dozer-mcp` 构建于 11-30 16:44:25–26 +08:00），
`git_dirty=false`，`binaries_newer_than_sources` 两项为 true；
`started_at=2026-12-01T02:04:59+00:00`、`finished_at=02:05:32+00:00`。
证据：`/private/tmp/dozer-b12-park-scope-state-evidence/results.json`。

**23/23**：

- **Tab park/unpark**：在 4000 CSS px 表单页填入 `parked value` 并滚到约 900 px；开第二个
  tab、切到它、再切回 tab 0，重复一轮。未提交值、`scroll_y`、target generation 与
  document id 都保持不变。关闭第二个 tab 后 tab 0 仍保持值。
- **项目 A/B 隔离**：项目 1 存 `ls:A`/`cookie:A`/`idb:A`；只打开项目 2 重启 GUI 后，
  页面看到 `ls:none`/`cookie:none`/`idb:none`，再存 B。再重启回项目 1 仍为
  `ls:A`/`cookie:A`/`idb:A`、不出现 B；再重启回项目 2 仍为 `ls:B`/`cookie:B`/`idb:B`、
  不出现 A。`profiles/project-p1` 与 `profiles/project-p2` 是两个独立目录。
- 这里测试的是**重启切换活动项目**，不是 GUI 内同时打开两个项目后的切项目；后者仍属
  T7 后台路由/人工 GUI。

**Cookie 加密环境诊断（2026-12-03 复核后重写；原推论已撤回）：** 不使用 mock password store
时，同一会话内 Cookie 能设置/读取，但 GUI 重启后为 `cookie:none`，`profiles/project-pN/Cookies`
没有行，`dozer-cef.log` 报 `ERROR ... Encryption is not available`
（`password_manager/login_database`）。**观测本身成立**，但原先由它得出的推论不成立：

- **撤回**「改用从 `/Applications` 复制的 0.5.381 signed bundle 也相同，说明不是项目 scope 或
  debug 二进制的问题」。该证据 `/private/tmp/dozer-b12-signed-evidence/results.json` 经复核为
  `passed 20 / total 21`，**失败项恰是 `project 2 starts with a fresh profile`**（detail 为空 =
  `await_text` 15 秒超时，页面根本未渲染），且 `git_dirty=true`、
  `binaries_newer_than_sources={dozer:false, dozer_mcp:false}`（二进制旧于被认证的源码）。
  一次项目 2 隔离检查失败的运行，无法支撑关于 scope 的结论；三点当时均未披露。对照同周期 B09
  证据 `/private/tmp/dozer-b09-cancel-state-evidence/results.json`（15/15、`git_dirty=false`、
  `newer=true/true`、commit 与新增脚本同为 `22135743`），纪律标准存在且被遵守，仅此份未达。
- **已排除的原因**：bytehost `v0.4.32`→`v0.4.33`（`a7ad93be`，进 0.5.381）——本地 cargo 缓存中
  两个 tag 的 checkout 都在，直接 diff 仅 `bytehost-browser-cef/src/runtime.rs` 与
  `bytehost-browser-core/src/event.rs` 两个源文件变化，内容全为 `target=_blank`/popup →
  `BrowserEvent::NewTabRequested`，对 `cookie|oscrypt|password|cache_path|persist` 的匹配为
  **0 处**；CEF 全程 156.0.30 未变；dozer 与 bytehost 生产代码中 mock-keychain/password-store/
  OSCrypt 设置为 **0 处**（`--use-mock-keychain` 只存在于验收脚本与 `spike/cef-browser-probe`，
  经 cef-rs `args::Args::new()` 捕获 argv 生效，故该开关确实有效、23/23 的 mock 前提成立）。
- **已排除（2026-12-04）**：退出方式差异（SIGTERM vs AppKit graceful quit）——两种退出在
  0.5.382 上都得到 `cookie:none`；Cookie 来源（HTTP `Set-Cookie` vs 页面 JS）也不是差异来源。
  详见「2026-12-04：B12 Cookie bisection」。
- **归因需拆分两个独立变量**：原文的「ad-hoc/隔离环境的 Keychain/OSCrypt 限制」把 (a) ad-hoc
  签名身份与 (b) 临时 `HOME`（无 login keychain）当成一件事。signed-bundle 那次只换了包、
  `HOME` 仍是隔离的，无法区分二者。仓库中唯一的干净数据点——
  [scope/observe 修复记录](2026-11-17-browser-scope-and-observe-fixes.md) 2026-11-19 节：
  正式安装 App + 真实 Keychain，0.5.336 登录保持**通过**——指向 (b)。因此复测所需的可能不是
  签名环境，而是一个真实 `HOME`。

脚本默认给 GUI 加 `--use-mock-keychain`（可经 `DOZER_B12_APP_ARGS` 覆盖），把 profile/cookie
隔离与宿主 Keychain 解耦；这一模式下 23/23 证明 CEF profile 级 Cookie 跨重启与 A/B 隔离都正常
——**这是 mock password store 下的结论，不外推到真实 Keychain**。真实 Keychain 加密路径仍未验，
本轮不记为通过；`5893756e`「close the B12 cookie root cause」的说法超出证据：已闭合的是「加
mock password store 测试能过」，不是「为什么不加 mock 会失败」。

**仍未验：** 关闭/重开 tab 的未提交表单/滚动（重开是新导航，预期不保留，未作为通过项）；
GUI 内切项目/隐藏面板 park；Global scope 的行为隔离；降级/回滚、按 scope 清理 UI、真实
站点 Cookie 过期；真实 Keychain 的 Cookie 跨重启；无人工 GUI。

## 2026-12-04：B12 Cookie bisection（撤回 11/11 的 Cookie 两项）

驱动与 fixture 变更已入仓：`scripts/cef/run-b12-park-scope-acceptance.py` 新增
`DOZER_B12_EXIT=sigterm|graceful`（默认 graceful）与 HTTP/JS 双 Cookie 断言
（`b12_scope` 由 `/init` 的 `Set-Cookie` 写入，`b12_js` 由页面 `document.cookie` 写入），
证据记录 `app_args`/`exit_mode`。除 C 为诊断轮（`git_dirty=true`）外，其余运行在干净提交
`77cc4021` 上（`git_dirty=false`）；全部使用隔离 `DOZER_STATE_DIR` + 临时 `HOME`，
CEF 156.0.30，ad-hoc 签名。

| # | bundle | app args | 退出 | 结果 |
| --- | --- | --- | --- | --- |
| A | 0.5.382（HEAD 构建） | `--use-mock-keychain` | AppKit graceful | **23/23** |
| B | 0.5.382 | 无（no-mock） | AppKit graceful | 21/23：两处 `cookie:none`/`jsck:none` |
| C | 0.5.382 | 无 | SIGTERM | 21/23：同上 |
| D | **0.5.374**（`1e016580` 干净重建） | 无 | AppKit graceful | 21/23：同上 |
| E | `/Applications` 0.5.382 | `--use-mock-keychain` | AppKit graceful | **23/23**（见下） |
| F | `/Applications` 0.5.382 | 无（no-mock） | AppKit graceful | 21/23：同上 |

- 证据：A `/private/tmp/b12-382-mock-evidence/results.json`；B
  `/private/tmp/b12-382-nomock-evidence/results.json`；C
  `/private/tmp/b12-exit-sigterm-evidence/results.json`（诊断轮，`git_dirty=true`）；D
  `/private/tmp/b12-374-nomock3-evidence/results.json`；E
  `/private/tmp/b12-app-mock2-evidence/results.json`；F
  `/private/tmp/b12-app-nomock-evidence/results.json`。
- D 的旧包是 `1e016580` 在**独立 target 目录**中重建的 0.5.374（`Info.plist` 0.5.374，二进制
  不含 0.5.378 的 B07 字符串，证明没有混入新代码）。同一状态跑了两次：`.../nomock2` 因
  `project 1 survives a restart` 的 `await_text` 15 秒超时得 20/23（与 2026-12-03 复核指出的
  signed-bundle 20/21 现象同类，属启动/渲染时序脆弱），`.../nomock3` 得 21/23，只有 Cookie
  两项失败。
- E/F 使用真正安装的 `/Applications` bundle（ad-hoc，0.5.382，`ALLOW_STALE_BINARY=1`，见下）：
  mock 下 23/23，no-mock 下仍是 21/23（只有 Cookie 两项失败）。所以 **bundle 路径/安装位置也不是
  差异来源**——同一 ad-hoc 身份下，唯一剩下的变量是 Keychain 是否可用。
- E 是 review 第 2 条要求重跑的 signed-bundle 诊断：`git_dirty=false`、`passed 23/23`，
  `project 2 starts with a fresh profile` 通过，**原 20/21 的 scope 结论可在披露
  `binaries_newer_than_sources={dozer:false, dozer_mcp:true}` 的前提下重新成立**——该 false
  仅因本日对 `cef.rs` 的注释级改动（`eprintln!` 去重/标注），产物仍是 0.5.382 且
  `ALLOW_STALE_BINARY=1`；最新二进制在 A 轮已用干净 HEAD 构建 23/23 覆盖。
- **结论**：版本（0.5.374 vs 0.5.382）、退出方式、Cookie 来源、bundle 路径都不是 no-mock
  差异的来源；
  11/11 的「持久 Cookie 跨 GUI 重启/跨升级包路径保留」**撤回**（旧脚本未入仓，不可复现）。
  2026-11-17 T3 的 mock 依赖比 11/11 早两周，mock 下 23/23 才是可复现的基线。剩余未分离的
  变量是 Keychain 可用性：真实 `HOME` vs 隔离 `HOME`、ad-hoc 签名身份；该路径仍未验，不因
  本轮任何通过而改写为真实 Keychain 通过。

**运维教训（写入脚本与台账）：** 不要把两个 checkout 的 `CARGO_TARGET_DIR` 指到同一目录再
交替构建——本轮首次重建 0.5.374 时 cargo 把新 checkout 的 `dozer-app`/`dozer-browser-use`
判成 Fresh，产出一个 `Info.plist=0.5.374` 但含 0.5.378 B07 字符串的混合包，靠 `strings`
校验才发现；旧包必须在独立 target 目录构建并做产物特征校验。

## 2026-12-05：v2 输入动作（48/48）

驱动已入仓：`scripts/cef/run-v2-locators-acceptance.py`。干净提交 `466a330b`、0.5.382、
`git_dirty=false`、`binaries_newer_than_sources` 两项 true；证据
`/private/tmp/v2-input-final-evidence/results.json`（`started_at=2026-12-04T16:36:21Z`）。
隔离 `DOZER_STATE_DIR` + 临时 `HOME`，CEF 156.0.30，ad-hoc 签名。

**已接并真机断言：**

- `browser_v2_click` 的 `click_count=2` 触发页面 `dblclick`；`button=right` 触发
  `contextmenu`（页面 preventDefault 计数）。
- `browser_v2_hover` 在元素中心发 `mouseMoved`，触发一次 `mouseenter`。
- `browser_v2_type` 两次调用把 `ab` + `cd` 追加为 `abcd`（不 select/清空）；`submit` 未在
  本 fixture 单独断言。
- `browser_v2_press_key` 带定位时把焦点移到元素后发送字符 `a` 与命名键 `Enter`，页面
  `keydown` 分别收到 `a`/`Enter`；不带定位的页面级 `Escape` 在置顶路径完成。
- `browser_v2_check` 勾选一次只触发一次 `change`；重复勾选不翻转；取消勾选再触发一次；
  非 checkbox 返回 `unsupported_capability`。
- `browser_v2_select` 把单选设为 `green` 并触发 `change`；给单选传两个值或未知值都返回
  `invalid_params`。
- `browser_v2_scroll` 页面级 `y=700` 使视口下移；带 `css` 定位的滚轮使容器 `scrollTop`
  从 0 增大。

**证据层级：** MCP 参数映射、可选/必需定位与半 target 拒绝为 `browser_v2_input.rs`
**10 项集成测试**（`cargo test -p dozer-mcp --test browser_v2_input`）；键位解析、checked/
options/selector 解码与 select 脚本为 **host/unit**；以上行为为 **真实引擎 48/48**。

**仍未验：** drag、显式条件等待（B06）、iframe 内 ref、OOPIF、多选 `<select>`、click 的
修饰键组合与遮挡/滚动后重定位。B04/B05 仍为「部分」，G3 不变。

**脚本硬化（不是产品修复）：** 首次 navigate 前等 legacy tab 队列就绪并重试导航；把隔离布局
的 `left_collapsed`/`right_collapsed` 强制为 false。用户真实 `panel_layouts.json` 若把左栏
收起（`left_collapsed=true`），隔离实例的 CEF surface 会一直是 `0×0`：observe 的 viewport
缺省、元素坐标不可按视口校验，所有输入返回 `not_interactable`；这不是输入链路缺陷。缺 ref
时脚本改为记录 FAIL，不再抛 `TypeError`。

## 2026-11-27：B07 element / iframe 元素 / 导航中截图（18/18）

0.5.378 把 element 截图接通：MCP `browser_v2_screenshot` 新增 `css`（element 必填）与
`frame`（`browser_v2_frames` 的 frame id）；宿主在目标 frame 的 isolated world 里执行
locator，取元素中心与 `width/height`，减去半宽高得到 clip 原点（frame 内坐标再加 owner
偏移），再走 `Page.captureScreenshot` 的 clip。`capture=viewport/full_page` 仍拒绝 css。
导航中的截图继续由 `resolve_native_target` 的 loading 检查返回 `page_not_ready`。

隔离实例 0.5.378（本地 HTTP fixture：红色 div + `data:` iframe 内绿色按钮 + `/slow` 延迟
1.5s；脚本 `/private/tmp/dozer_b07_element_acceptance.py`，证据
`/private/tmp/dozer-b07e-evidence/`）**18/18**：

- 主页面 `#red` 元素：PNG 240×120（120×60 CSS @ DPR 2），红色像素占满，`kind=element`，
  MCP content 含 image block。
- `data:` iframe 内 `#ib`：用 `frame` 指定 frame id，PNG 按 iframe 元素框出图（160×80），
  绿色像素占满。
- element 缺 `css`、viewport 带 `css` 都返回 `-32602`；不存在的元素返回 `failed`。
- 导航到 `/slow`（1.5s）后立刻截图：`failed/page_not_ready`，0.15s 返回；element 截图同样
  `page_not_ready`；慢页加载完成后截图恢复 `completed`。

**仍未验：** OOPIF 内元素（受 CEF OOPIF 限制）、iframe 整块区域/滚动区域裁剪、项目切换或
隐藏面板 park 后的读回、真实站点/登录页与人工可读性。

## 2026-12-05：P2 自动化补齐（103/103）

提交（在 `worktree-agent-a3f2e86f4286ad361` 分支，未推送）：`33a3ba78` wait、`2600ed8d` drag、
`74f25825` 修饰键与多选、`2d8d8a4f`/`3f2cfdfe` HTML5 DnD 修复、`b3a0fa64` frame ref、
`22a46a19` owner 偏移修正、`b72e9c02` mock keychain 默认参数。

**证据纪律**：`python3 scripts/cef/run-v2-locators-acceptance.py`（`DOZER_APP` 指向本分支
`DOZER_SKIP_BUMP=1 DOZER_CEF=1 scripts/build-macos-app.sh release` 的产物），commit
`b72e9c020f2b2dde4d712e80ec7df563568ce941`，`git_dirty=false`，
`binaries_newer_than_sources` 两项均为 true，`app_args=--use-mock-keychain`，**103/103**，
证据 `/private/tmp/dozer-p2-evidence-run3/results.json`（+ `frames-listing.json`）。二进制由
`22a46a19` 构建，其后只有该脚本的 `app_args` 改动（`b72e9c02`）。此前的两轮（79/86、94/101）
是脏路径上的失败轮，失败原因如下，不作为通过依据。

**真机发现（与计划假设不符之处）**

1. **ctrl+click 在 macOS 是右键**：ctrl+alt 组合会弹原生上下文菜单并吞掉同页后续检查
   （79/86 轮）；修饰键用例改为 meta+alt，shift 单独验证。
2. **原生 HTML5 DnD**：纯鼠标序列不触发 `drop`（`h5:idle`）。需要 `Input.setInterceptDrags`
   + `Input.dragIntercepted` 的载荷 + `Input.dispatchDragEvent`（dragEnter/dragOver/drop），
   且按下后的 `mouseMoved` 必须带 `button: left`（`none` 时 dragstart 不触发）。已在
   `crates/dozer-app/src/browser_native/cef/timed.rs` 实现；每次 drag 结束（完成/超时/接管/关页）
   都会 dragCancel（未 drop 时）、释放按钮并关闭拦截。**不是「CEF 限制」，B05 (b) 已通过。**
3. **计划的「深度 >1 偏移累加」是错的**：加上父 frame 偏移后，深度 2 的 `data:` 按钮点击
   「completed」却没点中（D2 保持未点击，D1 点中）。`frames-listing.json` 显示深度 1 owner 偏移
   (42,193)、深度 2 owner 偏移 (65,232)：后者已是主视口坐标。同进程 frame 的 owner 盒本来就是
   页面相对，改为直接使用后深度 2 点中。累加只适用于 OOPIF session（CEF 阻塞）。
4. **frame 内 ref 无需 frame 上下文或偏移**：observe 已给同源 frame 元素出 ref，定位脚本在主
   world 里沿 `frameElement` 链算页面坐标。真正缺的是 (a) MCP/宿主两处「仅主 frame」守卫，
   (b) frame 导航后的失效：旧 document 的节点 `isConnected` 仍为 true，所以 locator 脚本改为比较
   frame 当前 document token（`timeOrigin:url`）与 ref 的 document id 尾部，不符即 `stale_element`。
   ref 的 frame 信息放在 `ElementRefV2.frame_id`（既有字段），**线上形状无改动**；observe 递归到
   深度 4（`frame-1`、`frame-1-1`…）。
5. 新一轮首次启动新 bundle 时偶尔出现「fixture navigation never became ready」（首次运行 ad-hoc
   签名包较慢），重跑即过；未归因为代码问题。

**已知限制**：用户接管取消等待/拖拽只有单测（`wait_is_cancelled_by_takeover` 等经
`take_for_key` 分区与 `DragMachine::abort`），真机无法伪造真实用户输入；`CefBackend` 需要事件环
proxy，宿主层测试因此是纯函数式的。drag 终点不滚动。跨源 frame 内元素没有 ref。

**OOPIF 复查（T5，仅记录）**：`scripts/cef/runtime-manifest.json` 钉的是 CEF
`156.0.30`（Chromium 156.0.8078.96），bytehost `v0.4.33`。`cef-builds.spotifycdn.com/index.json`
的 macosarm64 stable 当前有更新版本：`156.0.33`（chromium 156.0.8078.114）、`158.0.7`
（chromium 158.0.8127.108）、`158.0.6`、`156.0.32`、`158.0.3`。针对「flat session auto-attach 后
frame 立即 detach」做了网页检索，没有找到任何 CEF/Chromium 说明或 issue 提到修复或同类现象
（只有通用的 `Target.setAutoAttach` 文档）。**结论：2026-12-05 仍被 CEF 阻塞**；是否升级到
`156.0.33`/`158.x` 属于 P5 的 CEF 更新流程，升级后需重跑 `Target.attachedToTarget` 探针
再判断，本计划不实现。

## 2026-12-05：P3 broker 真机验收（A06/A07 的 broker 部分，16/16，1 项未测）

脚本 `scripts/cef/run-broker-acceptance.py`；隔离 `DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`，
真实 UDS、真实 daemon/GUI/`dozer-mcp`，loopback fixture（页面点击经服务端计数）。证据
`/private/tmp/dozer-broker-evidence/results.json`：commit `c26c87b4`、`git_dirty=false`、
`binaries_newer_than_sources=true`（release 包由 `0dc7d273` 构建，其后只加了本脚本）。

| # | 检查 | 结果 |
|---|---|---|
| 1 | 多项目后台路由 | **未测**：后台项目必须已有 retained target，只有人访问过该项目才会有；切项目需要真实 GUI 输入，无头无法自动化（p2 `tab_list` → `project_unavailable`）。需人工，见下 |
| 2 | Global 拒绝 | 通过：raw `Scope::Global` → `project_unavailable`；外来 `target_id` → `target_unavailable`；`p999` → `project_unavailable`。项目 MCP 本身只构造 `Scope::Project`，不存在能发出 Global 的路径 |
| 3 | 离线/关闭 | 通过：从未打开的项目 1.6s 内 `project_unavailable`；GUI 被杀后 1.5s 内 `provider_unavailable`。「关闭项目」这个 GUI 动作未自动化，用「DB 里有但从未打开」等价（GUI 存活，同一 reap 分支） |
| 4 | GUI 换代 | 通过：新 GUI 起来后旧 ref → `target_unavailable`；新 GUI 正常服务（observe completed） |
| 5 | 已派发回收 | 通过：MCP `browser_v2_wait`（60s）派发后杀 GUI，1.9s 返回 `unknown_after_dispatch`；排在它后面、尚未派发的 click → `provider_unavailable`；新 GUI 起来后页面点击计数 0（不重放） |
| 6 | 迟到回报 | 通过：以外来 `gui_instance` 直连 UDS 伪造完成回报被拒（`error`），`query` 仍 `running`，请求最终是真实的超时结果。被顶替实例的拒绝由 bus 单测覆盖（`report_from_a_replaced_gui_instance_is_rejected`）；无 id 的旧客户端按设计仍被接受 |
| 7 | 重复 request_id | 通过：同 ID 两次 click 均 completed，页面点击计数 1 |
| 8 | 并发 | 通过：8s 阻塞 wait 在飞 + 22 读 + 1 写排队，cancel 0.00s 返回 `cancelled`，22/22 读完成、写完成且页面点击恰 1 次，最慢读 4.5s |
| 9 | 首次轮询窗口 | 通过：daemon socket 出现后立即发 `tab_list`，GUI 启动 1.79s 后得到 completed（首次轮询约 1.2s），无 `provider_unavailable`。`STARTUP_GRACE=3s` 余量不大，慢机器上可能需要上调 |

**人工补充（未测）**：用户停在项目 B、agent 操作项目 A（A 已访问过、有页面）时，A 的命令成功、
目标身份不串线、且不抢 B 的焦点。

## 2026-12-05：P3 用户接管与系统 UI（合成输入 14/14）

脚本 `scripts/cef/run-takeover-acceptance.py`；隔离 daemon+GUI+MCP，loopback http/https fixture。
证据 `/private/tmp/dozer-takeover-evidence/results.json`：commit `f2ee814d`、`git_dirty=false`、
`binaries_newer_than_sources=true`（release 包由 `adfe193f` 构建，其后只改了脚本）。
**「用户」是合成 NSEvent（`DOZER_CEF_AUTOTEST_USER_INPUT_FILE` 触发 `NSApplication.sendEvent`），
只证明接管状态机与取消路径，不是硬件输入。**

接管审查结论（Task 4 Step 1）：`note_user_input` 已经取消在飞的 native click/fill、所有 wait（含排队未开始的）
与 drag（定位阶段尚未按下；移动阶段经 `release_drag` 做 dragCancel + `mouseReleased`）。P2 报告的
「仅单测覆盖」属实，缺口是真机证据而非行为，因此没有改取消逻辑，只补了触发钩子与脚本。

| 检查 | 结果 |
|---|---|
| wait 进行中输入 | `user_interrupted`，输入后 0.00s 返回，状态 `user_taking_over` |
| 接管后写命令 | 被拒 `user_interrupted`，页面点击计数 +0 |
| 重新 observe 后 | observe 完成，状态回 `idle`；随后 click 恰好执行一次 |
| 排在 wait 后面的 click | wait 与 click 均 `user_interrupted`，页面点击 +0 |
| drag 中输入（30 次随机时刻） | 18 次落在拖拽中途并被取消、12 次已完成、0 次异常；每次页面 pointerdown 与 pointerup 数相等（无残留按下） |
| 证书错误 | 进入 `awaiting_user`；observe 证书页不解锁，写命令仍被拒；导航到别的页面后回 `idle` |
| beforeunload | 列在 `browser_v2_dialogs`，agent 可处理（accept 后 completed），状态保持 `idle`（不是 awaiting_user，见下） |

### 系统 UI 清单（Task 5 Step 1，真机实测）

| 情形 | 现状 | 处理 |
|---|---|---|
| HTTP Basic 认证 | 引擎直接取消（`ERR_INVALID_AUTH_CREDENTIALS`，`chrome-error://` 页），无 UI，人也无法输入 | 不纳入：没有人能回答的界面 |
| 证书错误 | Chromium 页内插页（Your connection is not private）；「继续访问」是安全决定 | **纳入**：`ERR_CERT_*`(-200..-219) → `awaiting_user` |
| JS 对话框 / beforeunload | bytehost 排队，agent 可列出并处理 | 不纳入：agent 能继续，归 P4 |
| 权限请求（定位/通知） | bytehost 没有 permission handler；页面回调 4s 内不触发，原生气泡有无无法从这里确认 | **未纳入，需 bytehost 改动**（权限事件 + 处理接口）；列入人工清单 |
| 原生文件选择器 | 无 handler；真实点击 `<input type=file>` 是否弹 NSOpenPanel 未测 | 未纳入；列入人工清单 |

### 错误分类可达性（Task 5 Step 4）

静态：除 `request_expired`（代码里没有生产者，超时走 `Expired` 状态 + `timeout` 类）外，每个类在生产代码都有
构造点。动态证据：`invalid_params`、`project_unavailable`、`target_unavailable`、`provider_unavailable`、
`unknown_after_dispatch`、`cancelled`、`timeout`（broker 验收）；`user_interrupted`（本节）；
`stale_document`、`stale_element`、`ambiguous_target`、`not_interactable`、`unsupported_capability`（
前文 locators 验收 48/48）。`page_not_ready` 见 beforeunload 阻塞期间的 observe。`navigation_denied` 与
`internal` 未单独构造。历史 12 个工具、quiet mode 与 `tools_list_golden` 未动。

### 接管硬件清单（人工，**未测**，与 G2 人工矩阵同一次桌面会话做）

| 步骤 | 期望 | 结果 |
|---|---|---|
| agent 发起 60s `browser_v2_wait`，真实敲一个键 | wait 立即 `user_interrupted`，面板 chip 显示接管 | 未测 |
| agent 发起 wait，真实点击页面 | 同上 | 未测 |
| agent 发起 wait，触控板滚动页面 | 同上 | 未测 |
| agent 发起 `browser_v2_drag`，拖拽中真实按键/点击 | drag 取消，页面无残留按下态 | 未测 |
| agent 发起 `browser_v2_type`，真实键盘打断 | type 取消或拒绝，页面不留半截输入以外的副作用 | 未测 |
| 打断后 agent 直接写 | `user_interrupted` | 未测 |
| 点面板「交还 Agent」后 agent 写 | 仍要求先 observe；observe 后恢复 | 未测 |
| 首次需要 Accessibility / Screen Recording 的操作 | 系统权限提示出现且文案可理解 | 未测 |
| 页面请求定位/通知权限 | 有可见提示，agent 不会被静默卡住 | 未测（见上，需 bytehost） |
| 点击 `<input type=file>` | 观察是否弹原生选择器，agent 是否被阻塞 | 未测 |
| 访问自签名 https 页 | chip 显示等待用户；人点「继续访问」后 agent observe 恢复 | 未测 |

## 2026-12-08：P3 硬件接管清单与后台项目路由（人工）

用户在桌面操作，agent 经 dozer MCP `browser_v2_*` 发起请求，目标为本机测试页。被测实例是 `../target` 下的
0.5.384（2026-12-08 10:22 构建），**不能确认其不含 bytehost 未提交改动**，按证据纪律不能单独作为勾选依据。
对照日志 `dozer-app.log` 的 `CEF user takeover` 记录。

| 步骤 | 结果 | 说明 |
|---|---|---|
| wait 中真实敲键 | **失败** | 焦点在页面输入框，字符进了页面，日志无接管记录，wait 跑满超时 |
| wait 中真实点击页面 | 通过 | `user_interrupted`；手动拖动方块时同样打断，pointerdown/up 成对 |
| wait 中触控板滚动 | 通过 | `user_interrupted`（惯性滚动会产生一串事件） |
| drag 中真实输入 | 未测 | 派发不到一秒，手工来不及；沿用合成事件证据 |
| type 中真实键盘打断 | 未测 | 受上面的键盘缺陷影响，修复后测 |
| 打断后直接写 | 通过 | `user_interrupted` |
| 「交还 Agent」后写 | 通过 | 仍要求先 observe；observe 后写成功 |
| Accessibility / Screen Recording 提示 | 未测 | 本轮没有触发这类操作 |
| 页面请求定位/通知 | **失败** | 无任何可见提示，页面回调不触发；agent 未被卡住（需 bytehost 权限接口） |
| 点击 `<input type=file>` | 通过 | 用户点击弹出原生选择器；之后 agent 只读请求正常 |
| 自签名 https 页 | **失败** | 证书页上写被拒（符合预期）；用户点「继续访问」后 observe 仍不解锁，需点「交还 Agent」 |
| A07 检查 1：后台项目执行 | **失败** | 用户切到另一项目后，本项目请求立即 `project_unavailable`（`The requested scope is not the active browser context`）。用户确认停在另一项目时界面未跳回、输入未被打断；但请求当即被拒、没有实际执行，**不能**据此认定后台执行不抢焦点 |

缺陷与读代码得到的原因（均未经修复验证）：

1. **键盘接管漏检**：事件监视器按 `UserInputSignal.focus` 归属按键，该值只在宿主调用 `CefBackend::focus` 时设置；
   用户直接点进网页不会更新。建议改为看窗口 first responder 是否在某个页面视图内。
2. **证书页继续访问后不解锁**：`cert_hold_applies` 以「就绪页 URL 等于出错 URL」判定仍在拦截页；继续访问加载的
   正是同一 URL，`cert_holds`/`auth_challenges` 不清，observe 不解锁。
3. **后台项目不可执行**：`cef.rs` 的 v2 执行入口要求 `self.current == 请求的 context`。与规格 A07「后台项目可执行」
   不符，属功能缺口而非测试缺口。

### 缺陷 1、2 修复与复测（2026-12-08，`3c85cb8c`）

被测为干净 worktree 在 `3c85cb8c` 上的构建（bytehost 已发布 tag `v0.4.34`，无本地 `[patch]`），用户在真实
state 目录下运行。

| 步骤 | 结果 | 说明 |
|---|---|---|
| wait 中真实敲键 | **通过** | 点进输入框后打字（含中文输入法组合），日志连续记接管、其间无鼠标点击；wait 约 0.6s 返回 `user_interrupted` |
| 自签名 https 页 | **通过** | 证书页上写被拒；用户点「继续访问」后**未点「交还 Agent」**，observe 后写成功 |

缺陷 1 的归属逻辑依赖真实 AppKit 视图，没有单测，只有本次真机证据；缺陷 2 有单测。缺陷 3（后台项目不可执行）
与定位/通知无提示仍未解决。浏览器会记住对某张证书的「继续访问」，复测需换新证书。

## 2026-12-08：隐藏页面能否接收输入（后台项目执行计划任务 1，10/12）

脚本 `scripts/cef/run-hidden-input-acceptance.py`：同一项目内非当前页签即隐藏页面，用显式 target 操作，副作用以
页面自己的回报为准。隔离 state/HOME + mock keychain。脚本 commit `81a48b91`、`git_dirty=false`；被测包由
`3c85cb8c` 构建（浏览器代码与 `main` 一致）。

| 项 | 结果 |
|---|---|
| observe（`visibilityState=hidden`）、click、fill、type、press_key、select、drag、`setTimeout` 回调 | 通过（0.02–0.55s） |
| `requestAnimationFrame` 回调 | **失败**：5s 内不执行 |
| scroll（mouseWheel） | **失败**：返回 `completed`，页面 `scrollY` 仍为 0 |

scroll 这一项在现在的版本里就存在（对同项目非当前页签滚动即触发）：agent 拿到「完成」而实际什么都没发生。
check 与 hover 未单独测。

### 一次性实验：让隐藏页面继续渲染（2026-12-08）

临时改动（环境变量开关，未提交）后用同一探针各跑一遍：

| 做法 | `requestAnimationFrame` | scroll | 隐藏页截图仍拒绝 | 页面 `visibilityState` |
|---|---|---|---|---|
| 基线 | 失败 | 失败 | 是 | hidden |
| 只不通知引擎「已隐藏」，原生视图仍隐藏 | 失败 | 失败 | 是 | hidden |
| 另外让原生视图保持非隐藏、移到窗口外 | **通过** | **通过** | 是 | visible |

第三种做法其余输入项也全部通过（探针 12/13，唯一「失败」是断言页面应报告 hidden，这正是被改变的行为）。
未测：CPU/内存代价；移到窗口外的视图是否可能仍持有键盘焦点（需真机键盘验证）。

### 按需后台渲染实现后复跑（2026-12-08，`c5c7ba2d`，14/14）

干净 worktree 打包。隐藏页面在收到操作类请求后移到窗口外渲染（页面报告 `visible`），`requestAnimationFrame`、
scroll 与其余输入项全部通过，隐藏页面截图仍拒绝。空闲 30s 后恢复隐藏由单测覆盖，未实机计时；CPU/内存代价未测。

## 2026-12-05：P4 Task 1 — B01 导航历史与 popup 映射（29/29，1 项未测）

**归属判定（计划 Step 1）：能在 dozer 侧完成，不需要改 bytehost。** bytehost v0.4.33 的
`on_before_popup` 始终阻断原生 popup，记录 url/opener，用户手势的 popup 再发
`NewTabRequested`（带来源 target）；dozer 已把它转成 `Message::BrowserNewWindow`，由浏览器
面板在同一 context 开一个普通 tab——所以 popup 天然落在同 scope profile，不存在未登记 target。
缺的只是 opener 关系：`TabInfoV2` 追加 `opener: Option<TargetRef>`（`default` +
`skip_serializing_if`，旧负载/历史 golden 不变），`cef/opener.rs` 在 `NewTabRequested` 时记下
(context, url, opener)，创建该 URL 的 tab 时在同 context 内认领（10 s TTL，只认同 context，一次
消费），opener 关闭不清除。单测 4 条（`popup_opens_as_a_tracked_target_in_the_same_scope`、
`popup_records_the_opener_target`、`closing_the_opener_keeps_the_popup`、`stale_requests_are_never_claimed`），
另有 `tab_opener_is_additive_on_the_wire` 契约测试。

真机：`scripts/cef/run-b01-popup-nav-acceptance.py`，证据
`/private/tmp/dozer-b01-evidence/results.json`（commit `2e2a6053`，`git_dirty=false`，
`binaries_newer_than_sources=true`，release 包含 `CEF popup tab linked to its opener`，隔离
`DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`）：

- 后退/前进显示上一页/下一页（URL 与页面标记）；刷新让服务器恰好多收到 1 次请求。
- `target=_blank` 链接与按钮 `window.open`（均由真实 CDP 点击产生手势）各开出一个新 tab，
  `browser_v2_targets` 里 `opener` 等于来源 target；popup 可 observe，页面标识不串线
  （popup 只含自己的标记，opener 仍是原页）；opener 页面设置的 Cookie 在 popup 里可见
  （同 scope profile）。
- `browser_v2_dialogs.popups` 记录两条手势 popup 及其 opener。
- 关闭 opener 后两个 popup 仍在、仍可 observe，且保留记录的 opener。
- 无手势 `window.open`（页面脚本定时器）被 Chromium 的 popup blocker 在 `OnBeforePopup` 之前
  拦下：没有新 tab、服务器零请求；它也**不会**出现在 popup 记录里（此前 B08 的“被拦下并记录”
  只覆盖进入 `OnBeforePopup` 的那类）。

**未测/缺口：** 停止（`stop`）——没有 MCP 工具暴露，v2 `ActionV2::Stop`（以及 Back/Forward/
Reload/Navigate）在原生 v2 路径未接线，后退/前进/刷新是经旧 `browser_use` 面验证的；若要
v2 一级支持导航动作，需要新增 MCP 工具与 golden，不在本任务内。popup 的 UI 展示、tab 拖拽无人工 GUI。

## 2026-12-05：P4 Task 2 — B08 对话框挂起队列释放 + B07 park 读回与长页边界（45/45）

脚本 `scripts/cef/run-b07-b08-queue-acceptance.py`，证据 `/private/tmp/dozer-b07-b08-evidence/results.json`
（commit `fe85b55b`，`git_dirty=false`，`binaries_newer_than_sources=true`，release，二进制含
`is blocking this page; answer it with` / `bring it to the front (select_tab)` /
`CEF full-page capture size`；隔离 `DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`）。

**Step 1 基线（改动前，同一脚本，22/30 与 38/41）**——alert 挂起时：

| 命令 | 耗时 | 结果 |
| --- | --- | --- |
| observe | 2.11 s | `timeout`：“Observation expired; observe again”（没说是对话框） |
| click（Hit 按钮） | 2.81 s | `timeout`：“Input resolution expired; observe again”，无副作用 |
| fill | 3.19 s | 同上 |
| viewport 截图 | 10.0 s | `timeout`：“Browser v2 request expired”（跑满请求期限） |
| full-page 截图 | 12.3 s | 直到 30 s 自动取消把对话框关掉后才返回 completed |
| `browser_v2_dialogs` | 0.03 s | 始终可答 |

per-target 队列没有永久阻塞（基线里 30.9 s 自动取消后立即恢复），缺口是：失败要等满预算、
截图要等满请求期限，且错误里没有任何对话框线索。

**修复**：`resolve_native_target`（observe/输入/wait/drag/upload/frames/capture 的共同入口）在
目标上有 pending 对话框时立即 `page_not_ready`，消息点名 dialog id 与 `browser_v2_dialog`
（不回显对话框正文，那是页面内容）；已派发后才弹出的对话框，observe/输入/AX/截图的过期路径
也用同一条消息。真机后：observe/click/fill/viewport/full-page 均 **0.03 s** 失败并点名对话框；
`browser_v2_dialogs` 仍可答；无页面副作用（命中数 0→0）；回答后同 target 0.08 s 内恢复
observe/click/capture，点击恰好落一次；不回答则 30.9 s 自动取消，之后同样恢复。

**B07 park**：以前隐藏 tab 用 `fromSurface=false` 截图，真机发现它在隐藏视图上抓的是
**屏幕上该位置的内容**——被 park 的蓝色页返回了可见 tab 的红色页（中心像素 (255,0,0)）。
此前 B07“隐藏 target 读回 217 色真实像素”只验了非空，没验是不是对的页，结论作废。
现在：不可见 target 的截图（viewport/full-page/element）一律 `target_unavailable`（Safe 重试），消息
要求先 `select_tab`；解 park 后读回蓝色 (0,0,255)，当前页读回红色 (255,0,0)，新开的前台页读回绿色。
**限制**：这使“用户把浏览器面板切走时，agent 仍想截图”变成明确拒绝（observe/click 不受影响）；
需要后台出图得由 bytehost 提供隐藏视图的离屏渲染，不在 dozer 侧。

**B07 长页**：`Page.captureScreenshot` 的引擎边长上限约 16384 设备像素：4000 CSS px（8100 px，
0.55 s）与 8000 CSS px（16100 px，0.67 s）正常出图且在 8 MiB 预算内；12000 CSS px
（24100 px）与 60000 CSS px 在引擎里**不返回**，基线里跑满 20 s 后只得到泛泛的
“request expired”。现在 full-page 先发 `Page.getLayoutMetrics`，超过 16384 px 立即
`unsupported_capability`（Never 重试），消息和 `detail`（`width_px`/`height_px`/`limit_px`）带尺寸并指向
viewport/element，**0.3 s** 内返回，不裁剪、不落盘、不留 `.part`，target 之后仍可 observe。
纯函数单测在 `dozer-browser-use/src/capture.rs`（`full_page_capture_over_limit_reports_crop_or_refusal`
等）与 `cef.rs`（`commands_during_a_pending_dialog_fail_within_budget`、
`queue_recovers_after_dialog_is_handled`、`capture_after_park_reads_back_or_fails_clearly`）。

**未测**：整个浏览器面板被切走（项目切换/换到别的面板）时的截图——与 tab park 共用 `visible`
判据，但没有单独真机跑；`queue_recovers_after_dialog_auto_cancel` 已真机，但“beforeunload 对话框
挂起”的同类命令没有单独计时。

## 2026-12-05：P4 Task 3 — B10 诊断补全：请求摘要、时间过滤、去重（25/25，1 项未测）

脚本 `scripts/cef/run-b10-diagnostics-acceptance.py`，证据 `/private/tmp/dozer-b10-evidence/results.json`
（commit `76c7aae7` 在功能提交之后只改了脚本；`git_dirty=false`，`binaries_newer_than_sources=true`，
release 包含 `slow response (` 与 `since_ms must be earlier than until_ms`；隔离 state + 临时 HOME +
`--use-mock-keychain`）。读取全部走 MCP `browser_v2_diagnostics`。

**新增字段（均只追加）**：`DiagnosticV2.status: Option<u16>`、`duration_ms: Option<u64>`、
`resource_type: Option<String>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`，
console/page_error 条目与旧负载不变）；`ActionV2::Diagnostics.since_ms/until_ms: Option<u64>`
（同样默认缺省不序列化，`since >= until` 为 `invalid_params`）；MCP `browser_v2_diagnostics` 新增
`since_ms`/`until_ms` 两个可选整数参数。`tools_list_golden.json` **变了**，且只变这一个工具：
description、`kind` 说明文字、两个新参数；其它工具与历史 golden 字节不变。语义变化一处：
`network` 过滤现在涵盖 `request_failed` 与新的 `request_slow` 两类（`request_failed` 仍只含失败）。

真机断言：

- `GET /missing.txt`（404）→ 一条 `request_failed`，`status=404`、`duration_ms=2`、`resource_type=Fetch`、
  消息 `HTTP 404 Not Found`；1.6 s 的慢 200 → `request_slow`（`duration_ms=1608`、`status=200`）；
  快速 200 不占环形缓冲；500 且带 `?token=abc&keep=1` → URL 为 `?token=redacted&keep=1`。
- 带内嵌凭据的图片 `http://u:p@host/img.png?token=abc#frag-secret`：记录里 URL 已脱敏，
  `u:p@`、`token=abc`、fragment 均不出现。
- 响应头 `X-Secret`/`Set-Cookie`、请求头 `Authorization: Bearer …`、响应体里的秘密值**一个都没进**
  MCP 输出（逐页全量检查）；每条记录只含文档化字段。
- `since_ms` 只留之后的条目、`until_ms` 只留之前的、两者组成 `[since, until)`、窗口落在全部记录之后为空、
  `since > until` 为错误。
- 每页 50 条、新在前、`truncated`、第二页接续；发 300 条 console 后 `dropped=56`；请求总数 8。
- 去重：页面 `console.log('once')` 在 CEF 156.0.30 上**基线就只有一条**（引擎并不会把普通
  `console.log` 再经 `Log.entryAdded` 报一次）；页面真的连打两次同一条仍计两条。所以跨通道去重
  现在是防御性的，由 `cef.rs` 单测覆盖（两通道先后到达都只留一条、同通道两次保留两条、超过 250 ms
  视为新消息），不是被真机复现的缺陷。

单测：`cef.rs` 新增 `console_message_is_not_counted_twice`、`request_summary_carries_status_and_duration`、
`time_filter_excludes_outside_range`、`sensitive_url_values_stay_redacted_in_summaries`、
`headers_and_bodies_are_never_collected` 等；`v2_contract.rs` 新增 `diagnostics_summary_and_window_fields_are_additive`、
`diagnostics_window_must_be_a_forward_interval`。事件处理从后端方法挪到 `DiagnosticsBuffer::ingest`，不需要引擎就能测。

**未测**：后台项目 target 的诊断读取（需要手工开第二个项目，同 P3 broker 检查 1 的限制）；面板 UI。

## 2026-12-05：P4 Task 4 — B09 文件选择器与权限提示（29/29，3 项未测）

脚本 `scripts/cef/run-b09-chooser-acceptance.py`，证据 `/private/tmp/dozer-b09-chooser-evidence/results.json`
（commit `f8600be5`，`git_dirty=false`，`binaries_newer_than_sources=true`，release；二进制含
`CEF file chooser cancelled for the page`，且**不含**已撤回的 `CEF permission prompts denied by default`，
证明没有混入中间版本；隔离 state + 临时 HOME + `--use-mock-keychain`）。

**Step 1 归属判定（用真机探针，不是猜）**

| 项 | 基线（改动前） | dozer 侧 CDP 能否完成 |
| --- | --- | --- |
| 原生文件选择器 | agent 点击 `<input type=file>` 后 GUI 进程多出一个 880x448 的原生窗口（窗口数 1→2），页面没有任何事件 | **能**：`Page.setInterceptFileChooserDialog {enabled, cancel:true}` 页面会话可用，页面得到 `cancel`，且仍发 `Page.fileChooserOpened` |
| geolocation / notifications | 页面回调 5 s 内**不触发**（提示永远挂着）；camera 本来就立即 `NotAllowedError` | **不能**：`Browser.setPermission` 不带 context 回 `{}` 但只作用于默认 context；带 `Target.getTargetInfo` 给的 `browserContextId` 每条都回 `Failed to find browser context for id …` |

结论：文件选择器在 dozer 完成；**权限提示需要 bytehost**，已按要求停止该部分实现，需求写在
`docs/superpowers/reviews/2026-12-05-bytehost-needs-file-chooser-and-permissions.md`（`RuntimeClient` 加
permission handler、默认 Deny 且永不授予、`PermissionDenied` 事件、测试点）。中间提交 `6494a4d0` 曾
实现过 CDP 版权限默认值，真机证明无效后在 `f8600be5` 撤回（连同那条不实的“默认拒绝”主机诊断）。

**实现（文件选择器）**：仅在 agent 动作进行中（takeover 状态 `agent_operating`）加 1.5 s 宽限开启拦截，
人接管（`user_taking_over`/`awaiting_user`）立即关闭，所以人自己点“选择文件”仍应得到真选择器（该点见下
“未测”）。每次拦截记一行日志与该 target 诊断里一条 host note（`source=dozer-host`），提示改用
`browser_v2_upload`。选择“默认由宿主取消、让页面得到 `cancel`”而非 `AwaitingUser`：agent 无法操作原生
对话框，把页面挂在等待用户上只会让命令悬空。

真机 29/29（3 项未测）：

- agent 点击“Open picker”→ 页面日志出现 `cancel`、无 `change`，GUI 进程窗口数 1→1（不再多出原生窗口），
  之后 observe 0.18 s 返回、普通点击正常；直接点 `<input>` 两次也各得 `cancel`；`showOpenFilePicker()` 同样被拦下，
  页面得到 `AbortError`（4 条拦截日志，target 不挂）。
- 受信路径 `browser_v2_upload`（项目内文件）仍触发 `change:1`。
- 失败路径逐项拒绝且页面无变化：项目外文件、符号链接逃逸、目录、不存在的文件、非文件 input、
  9 个文件、空列表（MCP 层 `-32602` 或 `failed`）。
- 下载回归：100 KiB 小下载 `completed` 且文件存在、不可执行；16 MiB 慢下载进入 `in_progress` 后
  `cancel_download` → `canceled`，不留完整文件。camera 请求仍 `NotAllowedError`。

**未测**：(1) 人亲手点击“选择文件”得到真选择器（需要真人，且合成输入会被当作用户输入而接管，
不能冒充）；(2) geolocation / notifications 的页面回调（需要 bytehost，见需求文档）；
(3) 下载超限（`too_large`）本轮未重跑，沿用 0.5.368 的 B09 17/17 结论。

## 2026-12-06：P4 Task 5 — T8 端到端核心流程与故障流程（96/96，3 项未测，修了 3 个产品缺陷）

脚本：`scripts/cef/run-e2e-core-flow.py`（**44/44**，1 项未测）、`scripts/cef/run-e2e-fault-flows.py`
（**52/52**，2 项未测）；共用 `scripts/cef/_e2e.py`（两个项目、可优雅退出/按 pid 杀/复制 bundle
重启的隔离 GUI）。证据：`/private/tmp/dozer-e2e-evidence/{core-flow,fault-flows}/results.json`
（含 GUI 日志、截图、诊断摘要），均 `git_dirty=false`、`binaries_newer_than_sources=true`，提交
`bce0d1aa`；包 `0.5.382`（独立 `CARGO_TARGET_DIR=/private/tmp/dozer-h-target`，`DOZER_SKIP_BUMP=1
DOZER_CEF=1`，CEF 156.0.30，ad-hoc，`--use-mock-keychain`）。`strings` 校验 GUI 含本轮新增串
（`renderer crashed; navigate or reload`、`Inspector.enable`），dozerd 含 `client disconnected
mid-operation`。

**登录是脚本化的，不是真人输入**：浏览器跟随 `/login/preset?as=NAME`，服务器下发会话 Cookie，等价于
“登录完成后的状态”；没有合成键鼠去输入凭据，也不声称覆盖真人登录。用户中途键入用 GUI 的
`DOZER_CEF_AUTOTEST_USER_INPUT_FILE` 合成 NSEvent（**不是硬件输入**，硬件另见 P3 清单）。

### 核心流程（逐项见 results.json 的 `B??_*` 名）

登出页（密码框→`awaiting_user`）→脚本化登录→同 tab `observe`→按 ref `fill`/`check`/`select`→
`click` 提交→`wait` 成功标识→视口截图+诊断摘要；服务器计数断言**只提交一次**且收到的值正确。随后
跨源 frame、open Shadow DOM、SPA（`pushState`，文档未重载）、`target=_blank` popup（带 opener 且读到
同 scope Cookie）、`confirm` 对话框、上传（服务器收到字节一致）与下载（落盘、不可执行）、长页
full_page 与元素截图；然后持久化：关闭重开 tab、GUI 重启（Cmd+Q 路径）、**复制 bundle 到
`/private/tmp/dozer e2e 重定位/…`（含空格与中文）后启动**，保护页均仍有效；项目 2 看不到项目 1 的登录
并有自己的登录，回到项目 1 仍是 A 不是 B；`/logout` 后保护页失效；`Max-Age=4` 的登录在 6 s 后失效。

### B01–B12 逐行链接到用例

| B | 用例（脚本内 check 名） | 脚本 |
|---|---|---|
| B01 | `B01_target_blank_opens_a_tab_in_the_same_scope`、`B01_popup_records_its_opener`、`B01_popup_sees_the_session_cookie_of_its_scope`（后退/前进/刷新/停止仍见 P4 Task 1 的 29/29） | core |
| B02 | `B02_observe_lists_the_form_controls_with_refs`、`B02_extras_page_loaded` | core |
| B03 | `B03_cross_origin_frame_is_enumerated`、`B03_click_inside_the_cross_origin_frame_lands_once`、`B03_click_inside_an_open_shadow_root_lands_once` | core |
| B04 | `B04_submit_click_completes`、`B04_submit_reaches_the_server_exactly_once`、`B04_still_exactly_one_order_after_all_follow_up_reads`；故障：`B04_click_on_a_ref_of_a_replaced_node_is_stale_and_has_no_effect`、`B04_relocated_click_after_stale_lands_exactly_once`、`B04_clicks_on_a_churning_dom_never_land_more_than_once_each` | core / fault |
| B05 | `B05_fill_check_select_by_ref_complete`、`B05_no_server_request_before_submit`、`B05_server_received_the_filled_values` | core |
| B06 | `B06_wait_for_the_success_marker_completes`、`B06_spa_route_change_is_awaited_by_text_and_url`、`B06_spa_navigation_did_not_reload_the_document`；故障：`B06_observe_during_a_navigation_that_never_answers_fails_fast_as_page_not_ready`、`B06_hanging_page_was_requested_exactly_once`、`B06_client_disconnect_does_not_replay_the_click`、`B06_orphaned_wait_does_not_block_the_next_command_for_its_whole_timeout` | core / fault |
| B07 | `B07_viewport_screenshot_after_submit_is_a_png`、`B07_full_page_capture_covers_the_whole_long_page`、`B07_element_capture_is_only_the_card` | core |
| B08 | `B08_confirm_dialog_is_pending_and_listed`、`B08_accepting_the_dialog_lets_the_page_continue_once` | core |
| B09 | `B09_upload_inside_the_project_reaches_the_server_once`、`B09_download_completes_on_disk_and_is_not_executable` | core |
| B10 | `B10_diagnostics_summary_records_the_failed_request_with_status`、`B10_diagnostics_never_carry_headers_or_cookies` | core |
| B11 | `B11_password_page_puts_the_tab_in_awaiting_user`、`B11_authed_page_returns_the_tab_to_idle`；故障（合成输入）：`B11_user_input_cancels_an_in_flight_wait`、`B11_write_after_the_user_touched_the_page_is_refused_without_effect`、`B11_user_input_during_a_type_ends_it_cleanly_with_no_submit`、`B11_next_agent_click_after_a_fresh_observe_lands_once` | core / fault |
| B12 | `B12_scripted_login_cookie_makes_the_protected_page_valid`、`B12_reopened_tab_is_still_logged_in`、`B12_protected_page_valid_after_gui_restart`、`B12_protected_page_valid_from_a_copied_bundle_path`、`B12_project_2_does_not_see_project_1_login`、`B12_project_1_still_sees_its_own_login_not_project_2`、`B12_logout_invalidates_the_protected_page`、`B12_expired_cookie_invalidates_the_protected_page`；故障：`B12_both_projects_use_the_same_tab_number`、`B12_same_tab_number_has_a_different_target_per_project`、`B12_a_project_1_target_cannot_drive_a_project_2_page`、`B12_closed_project_1_is_project_unavailable_in_bounded_time`、`B12_project_2_target_cannot_drive_project_1` | core / fault |
| A05/A06 | 旧 ref 重放：`A05_old_ref_replayed_after_navigation_is_stale_and_count_unchanged`；renderer crash：`A05_*`（见下）；GUI 被杀：`A06_*`（见下） | fault |

### 故障流程实测

- **DOM 被替换**：对被替换节点的 ref 点击得 `stale_element`、服务器计数不变；重新 observe 后点击恰好一次；
  每 20 ms 重建按钮的页面上 8 次点击全部落点 ≤ 每次 1 次（8 完成/8 命中）。
- **用户中途键入（合成）**：进行中的 `wait` 在输入后以 `user_interrupted` 结束；之后的写命令被拒绝且
  计数不变；打断一次 400 字符 `type` 后无提交；observe 后交还给 agent，下一次点击恰好一次。
- **导航超时**：服务器永不应答的页面——**v2 线上没有 navigate**（`unsupported_capability`），legacy
  `browser_use` navigate 只返回 `dispatched`；实测服务器恰好收到一次请求，加载期间 observe 在 0.3 s 内
  以 `page_not_ready` 失败（不挂起），之后 tab 可恢复且状态回 `idle`。**没有“导航超时”这一终态**，
  这是契约缺口，记入未测/缺口，不是通过项。
- **renderer crash（对隔离实例的 renderer helper 按 pid 发 SIGKILL）**：见下节。
- **断开 MCP（杀 dozer-mcp pid）**：在途的 6 s 忙页点击只落一次（不重放）；新 MCP 会话 3.9 s 内可 observe
  同一 tab（等页面忙完）；被杀客户端遗留的 60 s `wait` **不再占用队列**——下一条写命令 0.1 s 内完成
  （修复前 10 s 后失败，见缺陷 2）。
- **杀 GUI（按 pid）**：已确认完成的点击保留；进行中的 `wait` 2.0 s 内以 `unknown_after_dispatch` 结束；
  重启后无任何重放（计数仍为 1），旧 request_id 不再执行，旧 target ref 在新 GUI 实例上被拒绝且无副作用。
- **项目关闭 / 相同 tab 编号**：两个项目的 tab 都是 `tab-0` 但 `target_id` 不同；项目 1 的 target 驱动不了
  项目 2 的页面（失败且计数不变）；只开项目 2 时项目 1 的请求 <10 s 得 `project_unavailable`，反之亦然。
  项目关闭用“只开另一个项目重启 GUI”近似，**不是点击关闭项目页签**（需真人）。
- **旧 ref 重放**：导航离开再回来后重放旧 ref 得 `stale_element`，计数不变。

### renderer crash 实测行为

- 修复前（`0.5.382` 旧二进制，已实测）：in-flight `wait` **不会被打断**，跑满自己的 40 s 超时后才以
  `timeout` 结束；崩溃后紧接着的 `observe` 以 `expired/timeout` 失败而不是明确的 `target_unavailable`；
  同 tab 第二次崩溃后的写命令 `Input resolution expired`。
- 修复后：CEF 经 CDP 报 `Inspector.targetCrashed`（`RendererCrashed` 事件对 SIGKILL 的 renderer 不触发，
  实测日志无该行）。进行中的 `wait` 在崩溃后 **1.6 s**（崩溃发生在 +1.5 s）以
  `target_unavailable` 结束；崩溃后 observe **0.3 s** 内 `target_unavailable`（消息指向 navigate/reload）；
  GUI 进程存活；已确认的忙页点击没有被重放（`/hit/after` 为 0）；**同 tab 可恢复**：换 URL 导航或
  `reload` 后 observe/写命令正常，`tab state` 回 `idle`。
- 已知限制：对**与当前 URL 相同**的 URL 做 legacy navigate 对任何 tab（含健康页）都是 no-op
  （状态差分驱动），所以崩溃后用同 URL navigate 不会恢复，要用 `reload`（脚本第二轮即如此）。
  **写命令在途时崩溃**：CDP 点击在浏览器进程确认后即返回 `completed`（忙页点击 ≈0.5 s 返回而页面
  handler 还在跑 6 s），因此“在途写命令以 `unknown_after_dispatch` 结束”这一路径用 `wait`（读）
  验证为 `target_unavailable`、写命令路径只有确认后崩溃的情形；真正跨崩溃的未确认写命令未构造出来
  （见未测）。

### 发现并修复的产品缺陷（TDD：先红后绿，各一个提交）

1. `1fba4dad` **诊断漏记页面没读 body 的 4xx/5xx**：`fetch()` 丢弃 Response 时 CEF 不发
   `Network.loadingFinished`，该请求从摘要里消失（`unread_body_404_has_summary=false`，读 body 的同类请求
   却有）。改为 `responseReceived` 且状态 ≥400 时即记录，`loadingFinished` 到达时只修正耗时、不重复记。
2. `3c421ea3` **MCP 客户端断开后其在途请求占着项目唯一的在途槽位直到自己的 deadline**（最长 60 s）：
   dozerd 在请求运行期间对连接做不消耗字节的 hang-up 探测，断开即取消该请求。
3. `3106a148` **renderer 崩溃后在途操作与后续命令都等满超时**：见上节；新增 `cef/crash.rs`
   （`CrashTracker`）+ `Inspector.enable`/`Inspector.targetCrashed`；`bce0d1aa` 撤销了一个不在真实路径上的
   “同 URL 导航改 reload”分支（实测 legacy navigate 走状态差分，不经过它）。

脚本自身还暴露了一个**harness 缺陷**（不是产品缺陷）：沿用 `broker.Env.kill_gui` 的“排除 dozerd 后代”
写法，在 Dozer 终端里运行时会把**用户自己的 Dozer** 的 dozerd 后代（含运行脚本的 shell 与被测 GUI）都当成
守护进程而不杀被测 GUI；`_e2e.py` 现在只排除“命令行含本次 bundle 路径”的 dozerd。

### 未测与缺口

| 项 | 原因 / 补测条件 |
|---|---|
| Global scope 隔离（B12） | Global 浏览器不能经 MCP/v2 寻址（设计如此），打开它需要真实 GUI 输入；需人工桌面会话 |
| 点击关闭项目页签（B12） | 需真实 GUI 输入；本轮用“只开另一个项目重启 GUI”近似，项目 2 无法与项目 1 同时有保留 target（T7 后台路由限制） |
| 用户真实硬件键入/触控板接管（B11） | 合成 NSEvent 不是硬件；见 P3 硬件清单 |
| 真人登录、真实 Keychain、真实站点 | 本轮登录是脚本化 Cookie；mock keychain 下的持久化不代表真实 Keychain（见 B12 Cookie 节） |
| “导航超时”终态 | v2 无 navigate；legacy 只 `dispatched`；缺契约，非测试缺口 |
| 未确认写命令跨 renderer 崩溃 | CDP 点击确认后即返回，构造不出“已派发未确认”的写命令；该路径仅有单测级覆盖 |

## 结论

- 可重复的自动化证据集中在 v2 observe/输入、operation、并发/幂等、GUI 生命周期、接管/等待
  用户、**B07 真机截图**、**B08 对话框/popup**、**B10 诊断**、**B09 上传下载** 与
  **B03 跨源/嵌套 frame**；**B01–B12 均为部分通过，没有整项未验的 B。**
- Gate G3 要求的“B01–B12 与 A03–A07 证据齐全”**未达到**；T8 未完成。
- 下一步优先级（2026-12-04 更新）：
  1. ~~B12 Cookie 差异 bisection~~ **已完成（2026-12-04）**：0.5.374/0.5.382 在 no-mock 下
     均为 `cookie:none`，退出方式、Cookie 来源与版本均排除；11/11 的 Cookie 两项已撤回。
  2. **拆分 ad-hoc 签名与隔离 `HOME` 两个变量**（唯一剩下的 Cookie 变量）：用真实 `HOME`
     （有 login keychain）跑一次已安装 App，再决定是否需要正式签名包。0.5.336 的干净数据点
     指向 `HOME` 而非签名。注意不要覆盖用户真实布局/项目配置。
  3. ~~重跑 signed-bundle 诊断~~ **已完成（2026-12-04）**：`/Applications` 0.5.382 在
     干净树 + 披露 stale 二进制的前提下 **23/23**，`project 2 starts with a fresh profile`
     通过；最新二进制另由干净 HEAD 构建的 dev bundle 23/23 覆盖。
  4. ~~补齐既存红门禁~~ **已完成（2026-12-04，`f479d6b1`）**：`cargo fmt --check`、
     `scripts/check-log-scope.sh` 与 `scripts/audit/check_panel_boundary.py` 全绿；后者还发现并
     修掉了 `a57762b3` 引入的 R-FOCUS-PRODUCT-KEYS 基线 +1。
  5. ~~v2 输入动作~~ **已完成（2026-12-05，`c22e7234`/`6e8a78d1`）**：hover/type/press_key/
     check/select/scroll 与 click_count/button 真机 **48/48**；下一步是 drag、显式条件等待
     （B06）、iframe 内 ref 与多选 `<select>`。
  6. B12 的 GUI 内切项目/隐藏面板 park 与 Global scope；B09 的原生文件选择器/真实站点/面板 UI
     （进行中 cancel 已有 MCP 路径 15/15）。
- B12 的 tab park/unpark 与项目 A/B 的 localStorage/IndexedDB/Cookie 隔离**在 mock password
  store 下**已完成（23/23）；B07 element/iframe 与导航中截图已完成，OOPIF 等待 CEF 支持 flat
  session 后再接。随后再用可用权限的环境补人工 G2 矩阵。

### 后台项目执行实机验收（2026-12-08，`17fec560`，干净 worktree 打包，`git_dirty=false`）

GUI 与 dozer-mcp 来自该包；dozerd 是此前已在运行的进程（本次改动未涉及 dozerd）。

用户停在另一项目并在终端打字，agent（dozer MCP）操作本项目页面。

| 项 | 结果 |
|---|---|
| targets / observe / click / fill / scroll | 通过（计数 0→1，填写值读回，scroll_y 0→600） |
| 截图 | 按预期拒绝 `target_unavailable` |
| `confirm` 对话框 | 后台可列出并接受，页面收到 `true` |
| `target=_blank` | 页签记在本项目；引擎页面在用户切回后创建 |
| 界面是否跳转、输入是否丢失或中断、是否弹窗 | 均无（用户确认） |
| 用户在页面打字后离开项目 | 直接写入被拒 `user_interrupted`；重新 observe 后写入成功 |

未覆盖：空闲 30s 恢复隐藏未实机计时；后台下载未实机验；CPU/内存代价未测。「按键不进入屏外页面」依据是
用户在另一项目打字期间，本项目仍持有页面内焦点的输入框内容未变；没有专门构造页面抢焦点的场景。

## 2026-12-08：公开站点免登录冒烟（44/44）

被测包：`963963dd` 干净构建（bytehost `v0.4.34`，ad-hoc），复制到 `/private/tmp` 后运行。脚本
`scripts/cef/run-public-sites-smoke.py`（运行时尚未提交，因此 `results.json` 记 `git_dirty=true`；脚本不参与构建）。
隔离 state/HOME、mock password store、单一页签、联网。

站点：example.com、维基百科、GitHub 仓库页、MDN、Hacker News、httpbin 表单、the-internet（下拉框、动态加载）、
react.dev、百度、哔哩哔哩。每站导航、observe、视口截图；部分站点做 click / fill / check / select / press_key。
目视抽查了 react.dev 与哔哩哔哩两张截图，渲染正常。

观察到的行为（不是失败，但使用方要知道）：

- 导航过程中 observe 会返回 `page_not_ready`，按提示重试即可；脚本在 15 秒内自动重试。GitHub 有一次在页面已报
  加载完成后仍返回 `page_not_ready`（未重试时三步失败，同脚本此前两次通过）。
- 大页面元素被截断到 200 个（维基百科 693、GitHub 338、MDN 1361），响应带 `truncated`。
- CSS 匹配到零个元素时错误类别是 `target_unavailable`，文案却是 `CSS selector must match exactly one element`
  （随后在 `de4a795b` 改为区分「没有匹配」与「匹配到 N 个」，冒烟没有在新包上重跑）。
- `select` 与 httpbin 的 `check` 只断言了工具状态或表单提交后的 `custname`，没有读回选中值。

不覆盖：登录、验证码、上传下载、权限、真实 Keychain。**不能**代替 H4。

## 2026-12-09：H9 隐藏后的 CPU 与内存

已安装的 0.5.387（`/Applications`，ad-hoc），本机动画页（canvas 400 个圆，requestAnimationFrame），每种状态静置
20 秒后采样 60 秒，CPU 为累计 CPU 时间差 / 墙钟。统计 GUI 及其 CEF helper，不含 `dozerd`。单次采样。

| 状态 | CPU 合计 | renderer | GPU | GUI | RSS 合计 |
|---|---|---|---|---|---|
| 面板可见 | 39.4% | 16.9% | 19.5% | 3.0% | 955 MB |
| 面板收起 | 22.5% | 10.1% | 9.5% | 2.9% | 961 MB |
| 切到别的项目 | 2.9% | 0.1% | 0.0% | 2.8% | 902 MB |

**缺陷：收起面板后页面仍在渲染。** `App::browser_desired` 在收起时只返回 0×0 矩形，`spec.visible` 仍为 true，引擎
没有收到隐藏；该测量窗口内日志没有 `CEF surface visible: visible=false`。切项目会正确隐藏。

**已修并复测**（`39dc1b68`，0.5.388，`fb6fb5a5` 干净构建后安装到 `/Applications`），同一页面与方法：

| 状态 | CPU 合计 | renderer | GPU | GUI | RSS 合计 |
|---|---|---|---|---|---|
| 面板可见 | 38.9% | 16.4% | 19.4% | 3.1% | 911 MB |
| 面板收起 | 3.3% | 0.0% | 0.0% | 3.3% | 875 MB |

日志在收起时记 `visible=false`，展开时记 `visible=true`。收起状态下 agent 的后台操作与截图拒绝未单独实机验
（与其他隐藏页面同一代码路径）。

## 2026-12-09：收口——A01–A10 终表、Gate 与迁移裁决

取代下面 2026-12-06 的表（保留作历史）。✓ 达成；✓* 达成但带已接受的限制；◐ 部分。全部限于 ad-hoc 候选包。
A 表的判定由本次收口按已记录的证据与豁免填写。

| 项 | 判定 | 依据 | 限制 / 缺口 |
|---|---|---|---|
| A01 同窗运行 | ✓* | G2 人工矩阵；2026-12-08 回归（⌘F、右栏地址栏、书签侧栏、卡死页 ⌘Q） | 地址栏「编辑」菜单撤销灰色（已豁免）；启动时 CEF 初始化重入崩溃观察到一次，未处理（C5） |
| A02 Digger CEF-free | ✓* | 2026-12-09：Digger 升级到 `libs-2026-12-09b`/bytehost `v0.4.34` 并从干净克隆打包；依赖图、`Cargo.lock`、包内文件、进程里均无 CEF；CI 通过；人工基线见[核验](2026-12-05-cef-digger-cef-free.md)「Step 5」 | 人工基线 7 步里 1、4、6、7 已验，2、3、5 未回报；升级暴露一处共享面板语义变化造成的书签侧栏空白，已修（`6c7df1e`）；Digger 的浏览历史是空实现 |
| A03 登录与持久化 | ✓ | H4（真人密码登录、同页签继续、重启保持）、H5（0.5.386→0.5.387 升级保持）、H6 与 B12（隔离、tab park） | 扫码、验证码登录未验 |
| A04 观察/输入闭环 | ✓* | P2 真机 103/103；公开站点冒烟 44/44；H4 | OOPIF 不支持（CEF 平台限制，G3 豁免） |
| A05 截图/对话框/上传下载/诊断 | ✓ | B07–B10 真机 fixture；P4 端到端 | 权限提示不在本项要求内，仍不支持 |
| A06 误写与重复提交 | ✓* | P3/P4 故障流程；硬件点击、滚动、键盘接管（2026-12-08）；H4 登录后直接写被拒 | `type`/drag 进行中的硬件打断只有合成事件与单测（G3 豁免） |
| A07 后台项目与 Global | ✓ | 后台执行实机（`17fec560`）；broker 16/16；H6 首页与项目隔离 | H6 只查了 targets 列表看不到首页页签 |
| A08 随包 Release `.app` | ✓* | 已安装 0.5.389 `verify-bundle.sh` 45/0（2026-12-09；此前 0.5.388 同为 45/0）；重定位启动 11/11（早先构建） | 离线启动是 lsof 采样，不是强制断网（2026-12-09 用户接受）；只有 ad-hoc 签名 |
| A09 迁移与 profile 流程 | ◐ | profile 版本标记与升级/回滚脚本；scope 徽标、清除站点数据、迁移说明条目视通过 | 本次运行未打开且无 cookie 的站点 localStorage/IndexedDB 清不到（C4，需 bytehost）；说明条重启后不再出现未单独确认 |
| A10 资源对照 | ✓* | 发布验证报告终表；H9 补齐收起面板与切项目 | H9 单次采样；WebKit 空闲 CPU 偏高原因未查，不作引擎结论 |

| Gate | 裁决 |
|---|---|
| G1 | ✓（2026-12-08） |
| G2 | ✓（2026-12-08，一项豁免） |
| G3 | ✓（2026-12-09，带豁免：OOPIF、权限提示、`type`/drag 中途打断） |
| G4 | ✓（2026-12-09 用户裁决，接受离线启动的采样证据；按 A18 只是 ad-hoc 候选包） |

**迁移裁决：G1–G4 通过，Dozer 侧迁移收口。** 未闭合：A09（C4，需 bytehost 接口）。A02 见本节末的「后续（2026-12-09 晚）」。

收口门禁（`b23f8db4`）：`cargo fmt --check`、i18n、日志来源、面板边界通过；`dozer-core`/`dozerd`/`dozer-mcp`/
`dozer-browser-use` 960 过 0 败（`product_isolation` 在共用 `target` 目录的机器上要用
`CARGO_BIN_EXE_product_daemon` 指定示例程序，否则 5 个用例找不到它）；`dozer-app --features cef-browser` 1222 过；
jsdom 9 过；clippy 有存量告警，没有一条落在 `127726ee` 之后改的行上。

三仓库（收口当时只读）：dozer `main` 领先 `origin/main`；bytehost `3916e54`（`v0.4.34`）干净；digger `583cae3`。
**后续（同日）：** dozer `main` 已推送（`0dcb7e31`），打了 `libs-2026-12-09a`；Digger 已升级并推送（`d3c3a74`，
bytehost `v0.4.34`、Dozer `libs-2026-12-09a`，CI 通过，`Cargo.lock` 无 cef 包）。Digger 界面当时未启动验证，A02 因此当时仍为 ◐（后来的验证见下）。

**后续（2026-12-09 晚）：** Digger 界面已由用户在打好的包上实机验收：A1–A15 冒烟通过（缩放、错误页、书签侧栏、
弹窗改成独立原生窗口等发现的问题均已修复并合并，Digger `main` `aa48646`，CI 通过）；Digger 随后可升到
`libs-2026-12-09c`（只改 tag，已用本地路径覆盖验证：全 workspace 编译，1104 测试 0 败），升级与验收由 Digger 侧自行做。
因此 A02 按 ✓* 记：依赖图与包内均无 CEF，行为经人工验证；限制仍是人工基线 7 步里 2、3、5 三步当时没回报，
Digger 的浏览历史是空实现（做不做由 Digger 决定）。
另外 Dozer 里「星标加到本项目」已由用户在真实界面验证通过。

## 2026-12-06：A01–A10 终表与迁移裁决（历史，已被上节取代）（P6 Task 5）

> **裁决：迁移未完成。**（2026-12-08 更新：G1、G2 已通过，见下面的 Gate 表）撰写时 G1–G4 全部未通过；缺口主要是人工验收项，不是脚本项。脚本侧的门禁
> 全绿（见 [收口门禁记录](2026-12-05-cef-closeout-gates.md)，`5b50f59a` 起，后续告警清理提交均复测通过），
> 这不等于迁移完成。

### A01–A10

结果：✓ 通过 / ◐ 部分 / ✗ 未通过 / ⌛ 待人工。

| A | 结果 | 证据 | 剩余问题 |
|---|---|---|---|
| A01 同窗运行 | ◐ | 开发路径与 T4 已能同窗运行、SDK/bridge 版本冻结（见上文 T1/T4 记录）；[G2 人工矩阵](2026-12-05-cef-g2-manual-matrix.md)（2026-12-07/08，用户确认）：IME、焦点归属、wry 同窗、resize/缩放、切 tab/切项目保活、弹层与系统对话框、拖拽、三种退出均通过 | 矩阵第 2 项记失败：地址栏内「编辑」菜单撤销为灰色（快捷键可用，用户接受为已知限制）；脚本抢焦点只复测一次、此前失败且无针对性修复；启动时 CEF 初始化重入崩溃观察到一次，未处理；第 5、9a–9c 项已于 2026-12-08 用已发布 tag 干净重打包复测通过 |
| A02 Digger CEF-free | ◐ | [Digger CEF-free 核验](2026-12-05-cef-digger-cef-free.md)：Digger HEAD `fbfd07f` 依赖图无 cef、app bundle 无 Frameworks/helper/libcef、`cargo test -p digger-desktop` 825/0；Dozer 侧库 `cargo tree` 命中 0；依赖闭包复测见收口门禁记录 | 现在的 CEF-free 是「Digger 钉在迁移前版本」，不是迁移后验证（Digger 重钉 tag 后要重跑）；Digger 行为基线（人工）未测；Digger 已提交的 `Cargo.lock` 过期，`--locked` 会失败 |
| A03 登录与持久化 | ◐ | 项目 A/B 隔离、tab park/unpark：B12 23/23（mock password store）；真实 Keychain 下 Cookie 跨重启：linked 模式 23/23（2026-12-07，`ee901865`） | 真实登录经 Cmd+Q 丢失的问题已修复并复测保持（2026-12-07，0.5.383，用户确认）；升级后保持有效状态未在真实 Keychain 下验 |
| A04 观察/输入闭环 | ◐ | P2 真机 103/103：主 frame、同源与深度 2 跨源 `data:` frame、open Shadow DOM、受控表单、键盘、条件等待、drag、修饰键、多选 `<select>` | OOPIF 内元素被 CEF 阻塞（156.0.30，未发现修复记录）；真实站点未验 |
| A05 截图/对话框/上传下载/诊断 | ◐ | B07–B10 与 P4 任务 1–5 的 fixture 真机验收（核心流程 44/44、故障流程 52/52） | 权限提示需要 bytehost 改动（需求已写）；原生文件选择器的人工项、真实站点、面板级隐藏后的截图读回未验 |
| A06 误写与重复提交 | ◐ | P3/P4 故障流程：旧 ref 重放、GUI 被杀、renderer crash、重复 request、超时/取消（含修的 3 个缺陷）；P3 合成事件接管 14/14 | 真实硬件键盘/触控板接管未测；「已派发未确认」的写命令跨 renderer 崩溃构造不出，仅单测覆盖 |
| A07 后台项目与 Global | ◐ | P3 broker 真机 16/16（检查 2–4 绿：关项目/GUI/provider 离线报明确错误，Global 不被项目 MCP 操作）；检查 1（后台项目执行）2026-12-08 实机通过（`17fec560`，见上节；截图按裁决拒绝） | Global scope 隔离需人工桌面会话 |
| A08 随包 Release `.app` | ◐ | [发布验证报告](2026-11-16-dozer-cef-release-validation.md)：bundle 内容与签名断言 45/0，重定位启动 11/11，缺 Framework 崩溃已修（`a7df80e0`）并有可读的不可用页，脚本 13/13 | 「离线」只是 lsof 采样，不是强制断网（`sandbox-exec` 与 CEF helper 冲突，未查清）；公证按 A18 永久阻塞，只有 ad-hoc 候选包 |
| A09 迁移与 profile 流程 | ◐ | profile 版本标记、升级/回滚脚本验证（`ceed318d`、`cfd6bee8`）；scope 站点数据清理（宿主侧，`b95ce340`） | scope 徽标、首次 WebKit 迁移说明条要目视；本次运行未打开、无 cookie 的站点的 localStorage/IndexedDB 清不到，需要 bytehost 提供销毁 scope context 的接口；回滚需恢复升级前 profile 备份 |
| A10 资源对照 | ◐ | 发布验证报告「A10 终表」：安装/压缩体积、冷/暖启、1/5 tabs、空闲 CPU、稳定内存、崩溃恢复、退出残留，均写明方法与 commit | 隐藏整个面板/切项目后的 CPU 与内存未测（harness 无法自动切项目）；WebKit 空闲 CPU 偏高的原因没有隔离，不能当作 WebKit 引擎本身的结论；规格「约 300 MB」口径偏低（实际安装增量约 349 MB、压缩约 149 MB） |

### Gate

| Gate | 裁决 | 缺口 |
|---|---|---|
| G1 | ✓ 通过（2026-12-08 用户裁决） | 依据：真实 Keychain linked 模式 23/23（`ee901865`），真实登录经 ⌘Q 重启保持（0.5.383，G2 第 10 项）。范围限于 ad-hoc 候选包，不代表正式签名包 |
| G2 | ✓ 通过（2026-12-08） | [人工矩阵](2026-12-05-cef-g2-manual-matrix.md)：1、3–8、9a–9c、10 通过，第 5、9a–9c 项已在无本地改动的包上复测；第 2 项的地址栏「编辑」菜单撤销灰色经用户豁免。目视项见[会话清单](2026-12-06-cef-p1-manual-session-checklist.md)第 2 节。限于 ad-hoc 候选包 |
| G3 | ✓ 通过（2026-12-09 用户裁决，带豁免） | 豁免三项：OOPIF（CEF 156.0.30 平台限制）、权限提示（D4 已接受为限制）、`type`/drag 进行中的硬件打断（手工做不了，只有合成事件与单测）。硬件接管见 2026-12-08 记录，真实站点见[清单](2026-12-05-cef-real-site-checklist.md)。限于 ad-hoc 候选包。A 表各行的 ◐ 未因本裁决改动 |
| G4 | ✗ 未通过 | 按 A18 口径只能到 ad-hoc 候选包；离线启动是采样而非强制断网 |

### 人工项清单（谁在何时做：均为用户，同一次桌面会话）

1. P1：~~跑 `linked` 模式~~（2026-12-07 已过）、~~执行 G2 人工矩阵~~（2026-12-07/08 已做）；目视项与干净包复测已于 2026-12-08 完成。
2. P3：硬件接管清单（真实键盘/触控板）。
3. P4：真实站点清单、真人登录；然后做 P4 任务 6 的 G3 裁决。
4. P6：Digger 行为基线（`2026-12-05-cef-digger-cef-free.md` 的 Step 5 表）。
5. 需要其他仓库的需求（不在本计划范围，已写成需求交用户决定）：bytehost 的权限提示接口与销毁 scope context 接口；Digger 提交最新 `Cargo.lock`。

### 三仓库状态（只读，未推送、未打 tag）

| 仓库 | 分支 / HEAD | 工作区 | 说明 |
|---|---|---|---|
| dozer | `main` / `7e379dbc` | 干净 | 领先 `origin/main` 164 个提交，最近的 tag 是 `libs-2026-11-03a`（没有新 tag）；`Cargo.lock` 里 `bytehost-browser-cef` 钉 bytehost `v0.4.33`（`1be48835`） |
| bytehost | `feat/b08-dialogs` / `1be4883` | 干净 | 与最新 tag `v0.4.33` 是同一提交，Dozer 的 lock 与之一致 |
| digger | `main` / `fbfd07f` | `Cargo.lock` 有未提交改动（本地 `[patch]` 联调副产物） | 钉 bytehost `v0.4.23`、Dozer 库 `libs-2026-11-04a`，都在 CEF 迁移之前 |

本计划没有推送、打 tag 或发版；是否推送 164 个提交、是否发新的 `libs-*` tag 由用户决定。
