# CEF 迁移剩余工作（2026-12-08 整理）

取代 P1、P3–P6 里分散的剩余项；原子计划保留作历史记录。总览见
[CEF 总览](2026-11-16-dozer-cef-browser-use.md)，证据见
[验收记录](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)。

基线：`main` = `a13ce81f`（PR #1）。**G1 已通过（限 ad-hoc 包），G2–G4 未通过。** P2 已完成（仅 OOPIF 被 CEF 阻塞）。

证据纪律不变：验收结果要带 commit 与 `git_dirty`；用本地 `[patch]` 或脏依赖打的包不能作为勾选依据。
`../bytehost` 目前有未提交改动（`bytehost-browser-cef`），打验收包要用无 patch 的干净 worktree。

## 一、裁决（2026-12-08）

| # | 问题 | 结果 |
|---|---|---|
| D1 | A07「后台项目可执行」实测不通过：`cef.rs` 要求请求的项目就是当前显示的项目 | **实现**（截图维持拒绝），见[实现计划](2026-12-08-cef-background-project-execution.md) |
| D2 | G1 | **通过**，限 ad-hoc 包 |
| D3 | G2 第 2 项菜单缺口 | **豁免**；G2 仍待 H1–H3 |
| D4 | 定位/通知请求无提示 | **接受为已知限制**，用户指南已写明；C2 不在本轮，需求挂 bytehost |

## 二、代码工作

| # | 工作 | 依赖 | 验收 |
|---|---|---|---|
| C1 | 后台项目执行（仅当 D1 选实现）。先单独出方案：隐藏页面的输入、焦点、截图（现在隐藏 tab 拒绝截图）、接管状态、scope 隔离 | D1 | 两个项目各有页面，停在 B 时对 A observe/click 成功、目标不串、不抢 B 焦点 |
| C3 | 补测试：`cancel_pending` 结束原生 observe（今天的行为修复，无单测）；键盘按 first responder 归属只有真机证据 | 无 | 前者有单测；后者能否抽出可测逻辑，不能就保持记录 |
| C4 | scope 清理缺口：本次运行未打开且无 cookie 的站点，localStorage/IndexedDB 清不到 | bytehost 提供销毁 scope context 的接口 | 清理后重访该站点为空 |
| C5 | 启动时 CEF 初始化重入崩溃（观察到一次，用户曾决定暂不处理） | 无 | 再现一次再排查 |

## 三、人工验收（需要你在桌面前，用一个干净包一次做完，约 60 分钟）

先从 `main` 打干净包（我做）。

| # | 内容 | 对应 | 说明 |
|---|---|---|---|
| H1 | CEF 不可用页与「重试」 | P1、G2、G4 | [会话清单](../reviews/2026-12-06-cef-p1-manual-session-checklist.md) 2.1–2.3 |
| H2 | scope 徽标、清除站点数据、首次迁移说明条 | P1、A09 | 同清单 2.4–2.8；迁移条需要一份旧 WebKit 数据，没有我来造 |
| H3 | G2 第 5、9a–9c 项在干净包上复测 | G2 | 原结果的包含 bytehost 未提交改动 |
| H4 | 真实站点清单、真人登录（密码/扫码/验证码后 agent 继续） | P4 任务 6、A05、B11 | |
| H5 | 升级后登录态在真实 Keychain 下保持 | A03 | |
| H6 | Global scope 隔离；GUI 内切项目/隐藏面板后的状态与截图读回 | B12、A07 | Global 只能人工打开 |
| H7 | type 进行中键盘打断；需要系统权限（辅助功能/录屏）的提示 | A06 | drag 中途打断手工测不了，沿用合成证据 |
| H8 | Digger 行为基线 | A02 | [记录](../reviews/2026-12-05-cef-digger-cef-free.md) Step 5 |
| H9 | 隐藏面板/切项目后的 CPU 与内存 | A10 | 自动化做不了 |

## 四、收口（二、三完成后）

1. 回填 A01–A10 与 G1–G4（G3 在 H4–H7 后裁决；G4 按 A18 口径，只能是 ad-hoc 候选包）。
2. A08 的「离线启动」目前是 lsof 采样，不是强制断网（`sandbox-exec` 与 CEF helper 冲突，根因未查）：接受现状或手工断网验一次。
3. 更新总览与用户指南（写明不支持项）。
4. 发版与否由你决定。

## 阻塞或不在本轮

- OOPIF：CEF 156.0.30 平台限制。
- Developer ID 公证：A18 永久阻塞。
- 单独排期：CEF 补丁升级（156.0.34 需先有 bytehost 绑定与 `fetch-cef.sh` 支持 xz）；release strip（约省 17.6 MB）；
  WebKit 对照构建空闲 CPU 偏高的原因；Digger 已提交的 `Cargo.lock` 过期（交 Digger 处理）。

## 建议顺序

定 D1 → 打干净包做 H1–H3（最短，能推进 G2）→ H4–H9 → 若 D1 选实现则出 C1 方案 → 收口。
C3 可随时做。
