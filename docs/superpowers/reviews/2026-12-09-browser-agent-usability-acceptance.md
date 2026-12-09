# 浏览器 agent 可用性验收（2026-12-09）

计划：`docs/superpowers/plans/2026-12-09-browser-agent-usability.md`
分支：`docs/browser-agent-usability-plan`（worktree `dozer-browserplan`）
验收脚本：`scripts/cef/run-browser-agent-usability-acceptance.py`
证据：`/private/tmp/dozer-agent-usability/evidence/results.json`

## 结论

**20/20 通过**（0 跳过），`git_dirty=false`，`binaries_newer_than_sources=true`。

真实 GUI 跑的是本分支的 bundle（`target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app`，
CEF 156.0.30），隔离 `DOZER_STATE_DIR` + 临时 `HOME`（`--use-mock-keychain`），回环 fixture，
没有安装到 `/Applications`，也没有读用户真实数据。用到的 `dozer-mcp` 是 bundle 里那一份。

## 验收项与结果

| 计划项 | 检查 | 结果 |
|---|---|---|
| Task 5 | `initialize` 带 playbook，含 `browser_v2_targets` / `element_not_found` | PASS |
| Task 2 | `locator_text:"模型指标"` 命中无 `href`、带前导空格的 `<a>`，点击生效（标题变 `clicked-模型指标`） | PASS |
| Task 2 | `role=link,name=模型指标,exact=true` 命中同一元素 | PASS |
| Task 2 | 同名两处（`财务分析`×2）→ `ambiguous_target`，不静默点第一个 | PASS |
| Task 1 | 写错名（`模型指標`）→ `element_not_found`（不再是 `target_unavailable`） | PASS |
| Task 1 | message 带 `closest:`，候选按相似度排序：`link "模型指标", button "Save", link "财务分析", link "项目总览"` | PASS |
| Task 3 | 默认 observe 不带 AX 树 | PASS |
| Task 3 | 默认 observe 只返回可见元素 | PASS |
| Task 4 | `browser_v2_navigate` 完成且页面真的换了（`marker-big` 可见） | PASS |
| Task 3 | 200 元素页面默认被截到 120，`truncated=[{kind:elements,total:200,returned:120,reason:max_elements}]` | PASS |
| Task 3 | `max_elements=50` 进一步收缩（50 个元素，字节数下降） | PASS |
| Task 4 | 面板在屏幕上：v1 `navigate` 返回 `dispatched` 且页面真的到达 | PASS |
| Task 4 | 面板不在屏幕上：v1 `navigate` **不**返回 `dispatched` | PASS |
| Task 4 | 错误是 `panel_not_visible`，message 为 `The browser panel is not on screen; ask the person to show it, then navigate again` | PASS |
| Task 4 | 失败后页签保留旧 URL（面板状态与引擎不打架） | PASS |
| Task 4 | v2 导航在没有引擎目标时不会报成功 | PASS |

## observe 体量对比

同一台机器、同一 runner，200 个按钮（160 可见、40 `display:none`，名字 11 个汉字）：

| 请求 | 元素数 | 序列化字节 |
|---|---|---|
| 计划背景里的旧行为（155 元素 + AX 树） | 155 | ≈ 80 KB（会话实测） |
| 本次默认（`visible_only=true`, `max_elements=120`, 无 AX） | 120 | 48,066 B |
| `max_elements=50` | 50 | 23,974 B |

结论：默认值把体量压到旧值约 60%，`max_elements` 是继续下调的旋钮。**计划里"< 20 KB"
的数值在本页型上需要 `max_elements≈40` 才能达到**：每个元素都带完整 ref
（target/document/snapshot id ≈ 120 B），且 `observation.text` 会把按钮文案再抄一遍。
40 个元素以内可稳定 < 20 KB；这一取舍写进了 Task 3 的提交信息，没有偷偷改默认值。

## 发现并修掉的问题（不在计划文本内）

验收第一次跑出一个真 bug：`browser_v2_navigate` 返回 `completed`，下一帧页面又被
`sync` 导航回旧 URL——引擎确实导航了，但面板 spec 里还是旧 URL，`sync` 把它当成新的
URL 变化。修法：v2 Navigate 成功后把 URL 写回当前项目（当前窗口能拿到的那个）的
`browser::State`，页签 id 经引擎自己的 `tab_by_target` 反查（提交
`fix(browser): keep the panel tab list in step with a v2 navigation`）。

## 审阅后修正（2026-12-09，复审前）

审阅（`dozer-browserplan` 上的代码走读 + jsdom 复现）找出三个问题，各一个提交：

| 提交 | 问题 | 怎么验证的 |
|---|---|---|
| `30cc37f7` | `visible_only` 在页面脚本按 `observation_elements` 截断**之后**才过滤：250 个按钮（150 可见）只能取回 100 个可见的，另 50 个取不到。验收夹具恰好 200 个，没碰到 | 先写失败用例（`observe-smoke.cjs`：`visible_only filters before the element cap`，修前返回 200 个含隐藏），修后 150 个全可见、`elements_total=150`；Rust 侧 `script_carries_the_visibility_policy`、`policy_and_accessibility_come_from_the_observe_action` |
| `dc74755f` | `browser_v2_navigate` 接受 `wait` 却忽略它 | 从 MCP 参数里删掉（`deny_unknown_fields` 会拒绝）；`navigate_rejects_a_wait_it_would_not_honour`；`tools_list_golden.json` 只少了 `wait` 与 `NavigationWait` 定义 |
| `9f2fdc1a` | 后台项目的 v2 导航只更新引擎、不更新该项目的页签状态，项目切回前台时 `sync` 又把页面导航回旧 URL | 写回目标所属项目（经引擎的 target→(context, tab) 映射，不再只认前台项目）；`tab_owner_tests` 覆盖映射 |

验证范围（如实）：`dozer-browser-use` + `dozer-mcp` 214 个测试、node 冒烟 15/15、
`dozer-app --features cef-browser browser_native` 90 个测试、`cargo fmt --check` 均通过。
**第三项没有在真实 GUI 里复现过后台项目**（验收脚本是单项目环境，`App` 也没有测试构造器），
只有映射函数的单元测试；写回逻辑是 `App::mirror_browser_navigation` 里对 `with_project` 的
一次调用，需要复审时实机确认：项目 A 在前台，agent 在项目 B 里 `browser_v2_navigate`，
再切到 B，页面应停在新地址。

## 已知限制（记录，不在本计划范围）

1. **没有引擎目标时 v2 工具返回 RPC 错误**：`No browser target exists in this project`
   （`resolve_v2_target` 的历史行为）。v1 `navigate` 在这种情况下给的是类型化的
   `panel_not_visible`；v2 的同类提示留给后续统一错误类别。
2. **observe 体量的主要成本是 ref 与正文**：要真正稳定 < 20 KB，需要协议层瘦身
   （更短的 ref 或 text 预算），不是本计划的四件事。
3. **计划 Task 6 Step 3（另一个项目目录）未在 GUI 里重跑**：归属修复是 `0836991b`，
   由 `crates/dozer-mcp/tests/project_by_cwd.rs` 覆盖；本次验收是单项目环境。

## 复现

```bash
DOZER_SKIP_BUMP=1 DOZER_CEF=1 \
  CEF_DIR="$PWD/../dozer/.cef-sdk/cef/156.0.30/cef_macos_aarch64" \
  scripts/build-macos-app.sh release

python3 scripts/cef/run-browser-agent-usability-acceptance.py
# KEEP=1 保留隔离状态；ALLOW_STALE_BINARY=1 只用于审计旧包
```

## 本次分支的提交

- `637b52da` fix(browser-use): report a missed locator as element_not_found with candidates
- `ea2f709a` fix(browser-use): normalize names and treat href-less anchors as links in locators
- `8430dc7f` feat(browser-use): bound observe output for agents
- `49c2b260` fix(browser): navigation either reaches the engine or says why not
- `8dbcc8ef` feat(mcp): ship a browser usage playbook as server instructions
- `ed7b8444` docs(mcp): exact matching compares normalized names, not raw text
- `1b18e932` fix(browser): keep the panel tab list in step with a v2 navigation（验收发现）
