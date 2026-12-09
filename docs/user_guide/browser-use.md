# Browser Use 指南（Web 面板 + agent 工具）

本文面向两类读者：用 Dozer 浏览器面板的人，和通过 `dozer-mcp` 操作它的 agent。每条承诺都对应代码或验收记录；**没有验证过或不支持的能力集中列在第 8 节，不要当作已有能力**。验收证据见 [CEF Browser Use 验收](../superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)，规格见 [CEF 规格](../superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md)，CEF 升级流程见 [cef-update-process](../cef-update-process.md)。

## 1. 两个引擎，别混淆

- **发布包（`DOZER_CEF=1` 构建，`Contents/Frameworks/` 里带 Chromium Embedded Framework）**：Web 面板用随包 CEF 渲染，`browser_v2_*` 工具真实可用。
- **默认 `cargo build`（不带 `cef-browser` feature）**：Web 面板仍是 WebKit（wry）；`browser_v2_*` 返回 `unsupported_capability`（"CEF browser backend is not enabled"，见 `crates/dozer-app/src/browser_native/automation.rs`）。
- `browser_use`（旧工具，schema v1）只为兼容旧的 12 个动作保留，**不在 v2 的能力承诺内**；新工作用 `browser_v2_*`。在 CEF 构建里它的 click/fill/scroll 也走引擎真实输入；在 WebKit 构建里是合成 DOM 事件。
- 文件/HTML 预览、预览里的网页标签、应用 webview 仍用 WebKit，与浏览器面板不是一回事。

## 2. 同 target 协作：人和 agent 看同一个页面

agent 操作的是**当前 agent 会话所属项目**的浏览器面板里的真实 tab，不是另开的无头浏览器：登录状态、页面、tab 都共享。项目由会话环境变量 `DOZER_SESSION_ID` 反查，调用者不能指定别的项目或全局 profile；页面操作不会替你切项目或抢焦点。

**后台项目**：你在看别的项目时，agent 可在后台观察和操作本次启动后打开过的页面；不能截图、不能导航；需要你处理时 agent 会收到错误，界面不会跨项目提醒。后台页面打开的新页签记在它自己的项目名下，但要等你下次切到该项目才会真正加载，依赖新页签继续的流程在后台会停住。首页右侧的全局浏览器不开放给 agent。

面板会显示状态：「Agent 操作中」「等待你登录/验证」「你正在操作」，以及「交还 Agent」按钮。

## 3. 站点数据范围（scope）与登录

- 浏览器数据按范围隔离：**全局**（首页右侧常驻浏览器）与**每个项目**各有一份独立的 Cookie / localStorage / IndexedDB，**互不共享**。面板提示：「首页登录不会自动共享给项目。」
- 数据在 `<应用数据目录>/browser/cef/profiles/` 下（项目在其直接子目录，例如 `project-p1`；`<应用数据目录>` 可用 `DOZER_STATE_DIR` 覆盖，验收脚本就是这样隔离的）。
- **首次升级到 CEF 版本需要重新登录**：旧 WebKit 的登录数据不迁移，也不删除。检测到旧数据时面板出现一次性说明条「浏览器已升级,需要重新登录网站;旧数据未被删除。」，点「知道了」后不再出现（标记文件 `browser/cef/migration-notice-dismissed`）。标签页是内存状态，书签在 `dozer.db`，所以书签原样保留。
- Cookie 加密依赖 macOS 钥匙串。没有可用钥匙串的环境（如验收用的隔离 HOME）里，持久 Cookie 跨重启会丢（日志 `Encryption is not available`）。真实钥匙串下的登录保持在 ad-hoc 包 0.5.386 → 0.5.387 上验证过（重启与升级）。

## 4. 用户接管与「交还 Agent」

- 遇到登录页（密码框）、验证码等，操作进入「等待你登录/验证」；你直接在页面里操作。
- 检测到你的真实键鼠输入进入「你正在操作」：agent 的写操作被取消，返回 `user_interrupted`；只读观察和截图不受影响。
- 点「交还 Agent」后 agent 才能继续，恢复前需要重新 observe。
- 已验证：状态机、AppKit 输入监视与面板按钮的视图构建有测试。人工验证过（2026-12-09，GitHub）：真人输入密码登录后 agent 在同一页签继续，重启与升级后仍登录。**未验证：扫码、验证码登录。** CAPTCHA 识别是启发式。

## 5. 工具索引

`dozer-mcp` 以 `McpFeatures::all()` 启动，浏览器工具与其他工具一起出现（`crates/dozer-mcp/src/features.rs`）。

| 工具 | 作用 | 主要参数 |
|---|---|---|
| `browser_v2_targets` | 列 tab/target | 无 |
| `browser_v2_observe` | 观察页面（文本、元素 ref、AX、frame） | `target_id`, `generation` |
| `browser_v2_click` | 单击/双击/右键/带修饰键 | 定位 `css` / `element` / `role`(+`name`,`exact`) / `label` / `locator_text` 任选其一；`click_count`、`button`、`modifiers`、`frame` |
| `browser_v2_fill` | 替换字段内容 | 定位同上 + `text` |
| `browser_v2_type` | 在光标处追加键入 | 定位 + `text`, `submit` |
| `browser_v2_press_key` | 按键/组合键 | `keys`，可选定位 |
| `browser_v2_hover` / `browser_v2_check` / `browser_v2_select` / `browser_v2_scroll` | 悬停 / 勾选 / 选 option / 滚动 | `checked`、`values`、`x`/`y` 等，见工具描述 |
| `browser_v2_drag` | 拖拽（含 HTML5 DnD） | `from_*` / `to_*` 两组定位 |
| `browser_v2_wait` | 条件等待 | `condition`（element_visible / element_hidden / text_contains / url_matches / document_ready）、`timeout_ms`（默认 10 s，上限 60 s） |
| `browser_v2_screenshot` | 截图（PNG/JPEG） | `capture`（viewport/full_page/element）、`css`、`format`、`quality`、`max_bytes` |
| `browser_v2_frames` | frame 树与 frame 内元素 | `target_id` |
| `browser_v2_dialogs` / `browser_v2_dialog` | 列出/处理 alert、confirm、prompt、beforeunload 与被拦截的 popup | `dialog_id`, `accept`, `prompt_text` |
| `browser_v2_diagnostics` | console / page_error / 失败与慢请求 | `kind`, `page`, `since_ms`, `until_ms` |
| `browser_v2_upload` | 上传项目内文件到 `<input type=file>` | `css`, `files` |
| `browser_v2_downloads` / `browser_v2_cancel_download` | 列出/取消下载 | `download_id` |
| `browser_v2_operation` / `browser_v2_cancel` | 查询/取消一次 operation | `operation_id` |
| `browser_use` | 旧工具（schema v1），含导航与 tab 管理 | `tab_id`, `action.kind`（`open_tab`/`select_tab`/`close_tab`/`navigate`/`back`/`forward`/`reload` 等） |

导航与开关 tab 目前只有 `browser_use` 提供（v2 契约里有 `Navigate` 等动作，但没有对应的 MCP 工具）。典型流程：`browser_v2_targets` → `browser_v2_observe` → 用 observe 返回的 `elements[].element`（重新 observe 后旧 ref 失效，得到 `stale_element`）或 css/role/label 定位 → click/fill → `browser_v2_wait` 等业务结果 → 再 observe 验证。操作「完成」不等于页面副作用已经发生。

## 6. 上传与下载规则

- 上传：文件必须在**项目根内**，经 canonicalize；符号链接逃逸、目录、非文件会被拒绝；最多 8 个、单个 ≤ 64 MiB、合计 ≤ 128 MiB；目标是主 frame 的 `<input type=file>`（CSS 定位）。
- 下载：落在 `<应用数据目录>/browser/cef/artifacts/downloads/`，文件名经清洗并去重，**不会自动打开或执行**；超过上限（默认 512 MiB，环境变量 `DOZER_CEF_MAX_DOWNLOAD_BYTES` 可改）自动取消并标 `too_large`。
- agent 动作触发的原生文件选择器被拦截，页面得到「取消」，不弹原生窗口。

## 7. 清除站点数据

只能在面板里做：面板的范围入口「清除此范围的站点数据」，确认后清除该范围的 Cookie 与站点数据（会退出其网站登录）。**不开放给 MCP**，agent 不能清除。已知缺口：本次运行没访问过、也没有 Cookie 的站点的 localStorage/IndexedDB 可能残留。

## 8. 限制：未验证 / 不支持

- **OOPIF（真正跨进程的跨站 iframe）不支持**：CEF 在 flat session 里立即 detach，被平台限制阻塞（验收 B03）。同进程的同源 / 跨源 `data:` frame 可读可输入（`frame` 参数，深度 1、2 已验）。`browser_v2_frames` 的“跨源”只指这种同进程 frame，不要理解为 OOPIF 内容可读。
- **权限请求（定位 / 通知等）不支持**：不会出现任何提示，页面的回调也不会触发（2026-12-08 实测）。需要这类权限的站点功能在 Dozer 里用不了。需要 bytehost 支持后才能提供。
- **嵌入式登录**：部分站点（如 Google OAuth 的安全浏览器策略）会拒绝嵌入式浏览器；Dozer 不承诺任何站点可以登录。目前只人工验证过一个真实站点（GitHub）登录后重启与升级保持。
- **接管**：真实点击、滚动、键盘输入会打断 agent（2026-12-08 人工验证）；agent 拖拽或键入进行到一半时的打断只有合成事件与单测。
- **公证**：发布包是 ad-hoc 签名、不可公证（Developer ID 永久阻塞，A18）；`scripts/cef/verify-bundle.sh` 会如实打印 `NOT NOTARIZABLE`。
- **v2 navigate 超时**：没有 v2 导航 MCP 工具；`browser_use` 的 `navigate` 只表示已下发，不保证加载完成，v2 导航超时语义**未验证**。
- **收起面板、切到别的项目或页签后页面不再渲染**，此时截图会被拒绝；展开或切回后截图正常（切项目、收起面板后读回已人工验过）。agent 的其他操作走后台渲染，收起面板状态下未单独实机验。
- **观察结果里的页面内容**：元素名称不会取输入框里的内容；但可见文本框与多行框的内容仍出现在 `accessibility` 树里（密码框为圆点），与截图能看到的一致。
- `replace=false` 的 fill、IME/受控表单深度支持：未做或仅基础。
- 其余阶段性状态以验收文档 B01–B12 矩阵为准（目前都是「部分」，不是「通过」）。

## 9. 常见故障

- **「浏览器引擎不可用」页**：随包 CEF 缺失 / 不可读 / helper 缺失 / profile 版本问题 / 初始化失败时，面板显示原因和「重试」按钮。缺 Framework 请重新安装；补回后点「重试」恢复。面板实际绘制只有日志/MCP 级自动化证据，**目视确认是待办人工项**。
- **钥匙串提示**：Chromium 用钥匙串保存 Cookie 加密密钥，真实使用可能出现系统提示。自动化验收使用 `--use-mock-keychain`，不代表真实钥匙串行为。
- **「浏览器数据由更新版本的 Dozer 创建」**：profile 带格式标记（`profiles/.dozer-profile.json`），新旧版本不会互相覆写。回滚请退出 Dozer，用升级前备份的 `browser/cef/` 覆盖后再启动旧版（见 [CEF 更新流程](../cef-update-process.md) §7）。
- **退出后残留进程**：`bash scripts/cef/check-exit-residue.sh`，输出 `no Dozer/CEF residue` 表示无残留。
- **`page_not_ready` / `target_unavailable`**：页面在导航、对话框挂起，或渲染进程崩溃。先 `browser_v2_dialogs`，再 `browser_v2_observe`；崩溃后用 `browser_use` 的 `reload` 恢复同一个 tab。
