# CEF P1：G1/G2 人工验收与 Profile 收口 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. **标注「人工」的步骤必须由用户在桌面前操作，agent 只准备脚本/清单并记录结果；不得用 CDP 改表单冒充真实键盘/IME。**

**Goal:** 关闭 G1 与 G2：查清并解决真实 Keychain 下 Cookie 跨重启，收口人类浏览的 GUI 回归（IME/Edit/焦点/wry 同窗/保活/退出/故障重试），并补齐 T3 缺的 scope 清理、scope 显示与 WebKit 迁移提示。

**Architecture:** 三类工作混在一起，必须分开交付：(1) 一个诊断（真实 Keychain），用现有 B12 验收脚本加一个隔离布局但放行登录钥匙串的模式；(2) 一份可执行的人工 GUI 清单，附最小辅助脚本，结果回填文档；(3) 三个产品缺口（故障重试 UI、scope 清理、scope/迁移提示），按 TDD 在 `dozer-app` / `dozer-panel-browser` 实现。

**Tech Stack:** Rust（`dozer-app` `cef-browser` feature、`dozer-panel-browser`）、iced 0.14、Python 验收脚本、macOS Keychain。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（§5 CEF 运行时、§6 Profile/登录/迁移、§12 回归矩阵、A01/A03/A09）；总览计划 T1/T3/T4。

## Global Constraints

- **绝不触碰用户真实 profile 与日常 Chrome 数据**；所有自动化只用 `DOZER_STATE_DIR` 隔离的状态根。
- **不要把 `DOZER_B12_HOME` 设成真实 HOME**：`scripts/cef/run-b12-park-scope-acceptance.py` 的 `cleanup()` 会 `shutil.rmtree(HOME_DIR)`，且 `write_config()` 会覆盖其下 `Library/Application Support/ai.byteboy.dozer/layout.json`。
- 不得把 ad-hoc 签名通过当作正式签名通过；不得把磁盘 Cookie 文件存在当作登录保持（必须保护页访问成功）。
- 不静默回退到 WebKit；CEF 故障必须有可见状态与重试入口。
- 所有用户可见字符串走 `dozer-panel-browser/locales/{en,zh-CN}.json`，`bash scripts/check-i18n.sh` 必须绿。
- 瞬时失败走 `App::push_toast`，持久状态（如 CEF 不可用）留在原位，不进 Toast（见 CLAUDE.md）。
- 日志走 `dozer_core::log_*!`，面板日志来源名必须是 `web`。
- 提交前 `git diff --cached --stat` 看全貌；不用 `git stash`；不 bump 版本、不发布 tag、不替换 `/Applications`。

## Review Focus

- 退出时 renderer 卡死：必须在有界时间内强制退出并给出可见结果，不能留僵尸 helper 进程。
- 失败后「重试」连点：只创建一次 runtime，不叠多个 CEF 初始化。
- scope 清理进行中又有 agent 操作到达：操作必须以 `target_unavailable`/`cancelled` 失败，不能在半清理状态下读写。
- scope 清理后旧 element ref：必须 `stale_document`/`stale_element`。
- Global scope 清理不得影响任何项目 scope，反之亦然。
- 迁移提示只在首次出现并可被持久关闭；关闭后重启不再弹。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `scripts/cef/run-b12-park-scope-acceptance.py` | 新增「隔离布局 + 放行登录钥匙串」模式与 2×2 诊断矩阵输出 |
| `docs/superpowers/reviews/2026-12-05-cef-g2-manual-matrix.md`（新） | G2 人工清单与结果表 |
| `scripts/cef/check-exit-residue.sh`（新） | 退出后检查残留 Dozer/CEF helper 进程 |
| `crates/dozer-app/src/browser_native/cef.rs` | init 失败状态、`ClearScopeStorage` 宿主处理 |
| `crates/dozer-panel-browser/src/{state,view,update}.rs` + `locales/*.json` | CEF 不可用状态与重试、scope 徽标、迁移提示 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` | 回填 |

---

### Task 1: 真实 Keychain 下 Cookie 跨重启诊断（G1，部分人工）

**背景（已核实）：** 隔离 `HOME` 下 6 次运行（0.5.374/0.5.382 × mock/no-mock × graceful/SIGTERM）no-mock 一律 `cookie:none`、mock 一律通过；版本、退出方式、Cookie 来源、bundle 路径已排除。仓库中唯一的真实 Keychain 通过数据点是 2026-11-19 正式安装 App 的登录保持。剩余变量是 Keychain 可用性（真实 HOME vs 隔离 HOME）与 ad-hoc 身份，二者此前从未分离。

**Files:**
- Modify: `scripts/cef/run-b12-park-scope-acceptance.py`
- Modify: `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`

**Interfaces:**
- Produces: 环境变量 `DOZER_B12_KEYCHAIN=isolated|linked`（缺省 `isolated`，行为不变）。`linked` 时脚本在隔离 `HOME_DIR` 下创建符号链接 `Library/Keychains → ~/Library/Keychains`（以及 `Library/Preferences/com.apple.security.plist` 若存在则链接），**HOME 仍是隔离目录**，因此 `layout.json` 与 `rmtree` 不碰真实数据；`cleanup()` 删除 `HOME_DIR` 前必须先 `unlink` 这些符号链接（`shutil.rmtree` 不跟随链接，但先显式 unlink 以防误删）。`results.json` 增加字段 `keychain_mode`。

- [ ] **Step 1: 写失败的脚本自检** 在脚本里加 `--self-check`：构造临时目录，调用 `link_keychain(home_dir, real_home)`，断言链接存在且指向 `real_home/Library/Keychains`；再调用 `cleanup()` 后断言 **真实目录仍在且内容未变**（用临时「假 real home」验证，不碰真实 `~`）。运行 `python3 scripts/cef/run-b12-park-scope-acceptance.py --self-check`，预期 FAIL（函数不存在）。
- [ ] **Step 2: 实现 `link_keychain` 与 cleanup 的 unlink**，重跑 `--self-check`，预期 PASS。
- [ ] **Step 3: 构建被测包**：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 scripts/build-macos-app.sh release`（需要 `CEF_DIR` 或 `CEF_PATH`），记录 commit、`git_dirty`、产物路径。
- [x] **Step 4（人工）: 跑 `linked` 模式**：`DOZER_B12_KEYCHAIN=linked DOZER_B12_APP_ARGS="" python3 scripts/cef/run-b12-park-scope-acceptance.py`。**首次会弹 Keychain 授权对话框（创建/读取「… Safe Storage」项），用户需点允许。** 记录弹窗出现与否。
  - **结果（2026-12-07，0.5.382，`ee901865`，`git_dirty=false`）：23/23 通过；授权框弹出。**
- [x] **Step 5: 判读并写入验收文档**，补成 2×2 表：
  - `linked` 通过（`cookie:present`）→ 变量是隔离 HOME 的无钥匙串，不是 ad-hoc 身份；G1 的 Cookie 项可勾，B12 的「真实 Keychain」项改为「通过（linked 模式，日期，commit）」。
  - `linked` 仍 `cookie:none` → 变量是 ad-hoc 身份（Keychain ACL 绑定签名），进入 Step 6。
  - 若 Step 4 因授权被拒/无法弹窗而无结果 → 标「未测」，不得推断。
  - **判读：命中第一条**（变量是隔离 HOME 无钥匙串），Step 6 不需要做。2×2 表见验收文档「2026-12-07」节。G1 仍待保护页登录重启保持。
- [ ] **Step 6（仅当仍失败）: 与 2026-11-19 的通过点对账**：在 `/Applications` 的已安装包上做同一保护页登录→Cmd+Q→重启，确认通过点仍可复现；若可复现，差异就是签名身份，立项「T9：Developer ID 之外的稳定签名身份」并回写 A18 备注，**不要**在代码里加 mock password store。
- [ ] **Step 7: 提交** 脚本与文档：`git commit -m "test(cef): separate Keychain availability from ad-hoc identity in B12"`。

---

### Task 2: G2 人工验收清单与退出残留检查（人工）

**Files:**
- Create: `docs/superpowers/reviews/2026-12-05-cef-g2-manual-matrix.md`
- Create: `scripts/cef/check-exit-residue.sh`

**Interfaces:**
- Produces: `check-exit-residue.sh`：无参，退出码 0 表示无 Dozer/CEF 残留进程；非 0 时打印残留 PID 与命令行（`pgrep -fl 'Dozer AI Coder|dozer-cef-helper|dozerd'`）。

- [ ] **Step 1: 写清单文档**，每行含「步骤 / 期望 / 结果 / 日期 / commit / 备注」，覆盖（来自总览 T4 与交接 §3）：
  1. 中文 IME 组合输入（地址栏、页面 `<input>`、`<textarea>`、contenteditable），候选框位置、上屏正确、不丢字。
  2. 系统 Edit 菜单与 ⌘C/⌘V/⌘X/⌘A/⌘Z 在地址栏与页面内各自生效；焦点不被网页抢回地址栏。
  3. 点 tab 条、地址栏、书签侧栏、空白列后，键盘焦点归属正确（对应 `webview_geometry::point_in_browser_content`）。
  4. 同窗 wry 可信预览（Preview/Todo/群聊）与 CEF 面板同时显示，互不遮挡、互不抢焦点。
  5. resize / Retina / UI scale / find 条 / 书签侧栏 / 分栏与放大后矩形正确。
  6. 两个 tab：滚动与未提交表单在切 tab、切项目、隐藏面板后保留，且无重新导航。
  7. 弹层（tab 溢出、右键菜单、系统对话框）与 CEF 面板的叠放。
  8. tab 拖拽结束后无「隐形拖拽」，无卡住的指针状态。
  9. 退出：Cmd+Q、关主窗口、渲染器卡住（打开一个死循环页面）三种，每种之后运行 `scripts/cef/check-exit-residue.sh`，退出耗时 ≤ 规格上界，且有可见结果。
  10. 真实登录重启保持（接 Task 1 的结论，使用实际 profile 路径与保护页结果）。
- [ ] **Step 2: 写 `check-exit-residue.sh`**，用 `bash -n` 校验语法；手工在 App 运行时执行一次确认返回非 0，退出后确认返回 0。
- [ ] **Step 3（人工）: 用户逐项执行清单**，agent 只记录结果；失败项先修复后重测，**不得改期望值**。
- [ ] **Step 4: 失败项分流**：属于 Task 3 的（故障/重试 UI）进 Task 3；其余产品缺陷各自开 commit，commit message 写明对应清单行号。
- [ ] **Step 5: 提交** `docs(cef): add the G2 manual matrix and exit residue check`，结果行在人工完成后另一次提交。

---

### Task 3: CEF 不可用/初始化失败的可见状态与重试

**背景：** 总览 T4 要求「显式 CEF 故障/重试 UI，不静默回退 WebKit」。当前 `cef.rs` 只有创建失败的退避与「This page could not be created; reload to retry」文案；runtime 初始化整体失败时面板侧没有持久状态与重试入口（需先确认，见 Step 1）。

**Files:**
- Modify: `crates/dozer-panel-browser/src/state.rs`、`view.rs`、`update.rs`、`locales/{en,zh-CN}.json`
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（上报与响应重试）
- Test: `crates/dozer-panel-browser/src/view_tests.rs`、`tests.rs`；cef.rs 单测

**Interfaces:**
- Produces（面板）：`BrowserAvailability { Ready, Unavailable { reason_key: String } }` 存于面板 state；消息 `BrowserMsg::RetryEngine`。`Unavailable` 时内容区显示说明 + 「重试」按钮，不显示空白、不回退 WebKit。
- Produces（宿主）：`cef.rs` 在 runtime 初始化失败时置位 Unavailable 并带可本地化的原因 key；收到 `RetryEngine` 时**至多一次**重建 runtime（已在重建中则忽略）。

- [ ] **Step 1: 先确认现状**：读 `cef.rs` 中 runtime 创建失败的路径与 `dozer-panel-browser` 的 state，确认是否已有等价状态；若已有则本任务缩减为补测试与文案。把结论写进提交说明。
- [ ] **Step 2: 写失败的视图测试** `unavailable_state_shows_retry_and_no_blank_content`、`retry_emits_retry_engine_once_per_click`；写 `update` 测试 `retry_is_ignored_while_already_retrying`。跑 `cargo test -p dozer-panel-browser`，预期 FAIL。
- [ ] **Step 3: 实现面板状态/视图/i18n**，`cargo test -p dozer-panel-browser` PASS，`bash scripts/check-i18n.sh` 绿。
- [ ] **Step 4: 写宿主单测** `init_failure_sets_unavailable_with_reason`、`retry_during_retry_creates_one_runtime`、`stale_events_from_failed_runtime_are_dropped`（对齐 cef.rs 既有 `failed_creation_waits_for_backoff_or_an_explicit_retry` 的写法）；实现后跑 `cargo test -p dozer-app --features cef-browser browser_native::` PASS。
- [ ] **Step 5（人工）: 注入故障验证**：用一个临时环境变量指向不存在的 Framework 路径触发初始化失败（**该开关仅测试用，不做用户可见入口，不提交到发布路径**，用 `#[cfg(test)]` 或开发 bundle 专用），确认出现不可用状态与重试，修复路径后重试成功。
- [ ] **Step 6: 提交** `feat(browser): visible CEF unavailable state with retry`。

---

### Task 4: 按 scope 清理站点数据（T3）

**背景：** `ActionV2::ClearScopeStorage { scope }` 已在契约里，但 dozer-app/dozerd/mcp 均未接（grep 无宿主处理）；总览 T3 要求清理流程。

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`
- Modify: `crates/dozer-panel-browser/src/{state,view,update}.rs`、`locales/*.json`（入口放 scope 徽标的菜单，见 Task 5）
- Modify: `scripts/cef/run-b12-park-scope-acceptance.py`（清理后的保护页/隔离断言）

**Interfaces:**
- Produces（宿主）：`fn clear_scope_storage(&mut self, scope: &Scope) -> BrowserResultV2`：顺序固定为 ①取消该 scope 所有 pending 操作（失败为 `cancelled`）→ ②关闭该 scope 的所有 target（保留其他 scope）→ ③清除该 scope 的 request-context 存储（Cookie/localStorage/IndexedDB/cache）→ ④回报完成并使该 scope 旧 snapshot/ref 失效。**机制选择在 Step 1 决定**：优先 request-context 级清除（`Network.clearBrowserCookies` + `Storage.clearDataForOrigin("*")` via 该 scope 的一个临时 target）；若不能覆盖 IndexedDB/cache，则关闭 context 后删除 `profiles/project-<key>` 目录并在下次使用时重建。
- 不提供 MCP 入口（清理是人类动作，agent 不能清用户登录）；只经面板 UI。

- [ ] **Step 1: 决定机制并记录**：在小脚本/测试里实际验证「清 Cookie 后保护页登出、localStorage/IndexedDB 为空」两种机制哪个满足；把选择与理由写进 cef.rs 函数注释。
- [ ] **Step 2: 写失败单测** `clear_scope_cancels_pending_then_closes_targets_then_clears`（断言顺序）、`clear_scope_leaves_other_scopes_untouched`、`clear_scope_invalidates_old_snapshots`；预期 FAIL。
- [ ] **Step 3: 实现并让单测通过**。
- [ ] **Step 4: 真机断言**：沿用 B12 的两项目 fixture，项目 1 清理后：保护页登出、localStorage/IndexedDB 空；项目 2 完全不变；清理前取得的 ref 重放得 stale 且计数不变；清理期间到达的 agent 点击以错误失败。跑脚本（`DOZER_B12_APP_ARGS="--use-mock-keychain"`，与 Task 1 无关），通过数与 `git_dirty=false` 入证据。
- [ ] **Step 5: 提交** `feat(browser): clear a scope's site data`。

---

### Task 5: scope 徽标与首次 WebKit 迁移提示（T3/A09）

**Files:**
- Modify: `crates/dozer-panel-browser/src/{state,view,update}.rs`、`locales/{en,zh-CN}.json`
- Test: `crates/dozer-panel-browser/src/view_tests.rs`、`tests.rs`

**Interfaces:**
- Produces: 浏览器工具栏显示当前 scope 徽标（`Global`/`Project: <名>`）；点击展开菜单含「清除此范围的站点数据」（触发 Task 4，需二次确认）与说明「首页登录不会自动共享给项目」。首次启动 CEF 且检测到旧 WebKit 数据时，显示一次性说明条：「浏览器已升级，需要重新登录网站；旧数据未被删除」，带「知道了」，持久记录已读（沿用面板现有的持久化通道，Step 1 确认位置）。tab URL/顺序/书签不变（因为是 Dozer 自有数据，Step 1 确认未随 WebKit 数据存放）。

- [ ] **Step 1: 先确认**：tab/书签存放位置（确认与 WebKit 存储无关）、已读标记的持久化位置、「检测到旧 WebKit 数据」的判据（不读取、不删除旧数据，只检测存在）。结论写进提交说明；若 tab/书签实际依赖 WebKit 存储，则停下并回报，不在本任务硬迁移。
- [ ] **Step 2: 写失败测试** `scope_badge_shows_global_vs_project`、`migration_notice_shows_once_then_stays_dismissed`、`clear_scope_requires_confirmation`；预期 FAIL。
- [ ] **Step 3: 实现与 i18n**，`cargo test -p dozer-panel-browser`、`bash scripts/check-i18n.sh` 通过；`python3 scripts/audit/check_panel_boundary.py` 绿（面板不得直接依赖 CEF/client）。
- [ ] **Step 4（人工）: 目视**：首次启动提示出现、关闭后重启不再出现；徽标在首页与项目页正确；视觉符合 ByteBoy2077 主题。
- [ ] **Step 5: 提交** `feat(browser): scope badge and one-time WebKit migration notice`。

---

### Task 6: 出口回填

**Files:** Modify 验收文档与 `docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md` 顶部状态。

- [ ] **Step 1:** 汇总 Task 1–5 的证据（通过数、`git_dirty`、commit、人工清单结果）写入验收文档与总览计划。
- [ ] **Step 2:** G1 仅在「真实 Keychain 登录保持 + 退出 flush + 保护页重启」都有记录时勾；G2 仅在清单 1–10 全部通过时勾。任何一项未测，就保持未通过并列出具体缺口。
- [ ] **Step 3:** 门禁：`cargo fmt --check`、`cargo test -p dozer-panel-browser`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-i18n.sh`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py` 全绿。
- [ ] **Step 4: 提交** `docs(cef): record the G1/G2 outcome`。

**出口条件：** G1、G2 通过；A01 的 GUI 部分、A03 的登录保持、A09 的提示与清理部分有证据。
