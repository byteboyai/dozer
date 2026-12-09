# CEF P6：收口、Digger CEF-free 与资源对照 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 证明迁移对两个产品都成立且没有污染：Dozer 随包 CEF 与 Browser Use 按规格可用；Digger 仍是纯 WebKit（依赖图、产物、行为都无 CEF）；A01–A10 逐项按证据填表；资源对照数据可信；用户文档与代码一致。最后给出「迁移是否完成」的裁决（可以是「未完成」并列出缺口）。

**Architecture:** 不写新功能。本计划是**核验与文档**：重跑全量门禁并分类失败，在 Digger 独立 checkout 上做只读核验（不改 Digger 仓库），补测 P5 遗留的不可信数据（WebKit 空闲 CPU），评估 CEF 小版本更新，清理文档中误导性的 WebKit DOM 原型描述并补用户指南，最后回填 A01–A10 与总览计划。

**Tech Stack:** cargo、Python 验收/测量脚本（复用 `scripts/cef/measure-resources.py`、`verify-bundle.sh`）、`cargo tree`、`otool`、`codesign`。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（§13 A01–A10、G4）；任务来源见归档 `2026-11-16-dozer-cef-browser-use-archive.md` 的 T10 小节；既有数据见 `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md` 与 `2026-11-16-dozer-cef-baseline.md`。

## Global Constraints

- **只读核验 Digger**：Digger 在同级目录 `../digger`，有自己的 agent 与发布流程。本计划**不修改、不提交、不重钉、不发版 Digger**，只在其 checkout（或 `git worktree`）里构建/测试/取证；发现问题写进报告交由用户决定。
- 禁止用 Dozer 的本地 `[patch]`（`.cargo/config.toml` path patch）掩盖发布依赖问题：Digger 的核验必须在不含本地 patch 的状态下做。
- 不 push、不 bump 产品版本、不打 tag、不替换 `/Applications`；构建验证 `DOZER_SKIP_BUMP=1`，独立 `CARGO_TARGET_DIR`，对比数据同机同口径，用 worktree 取其他 commit，不用 `git stash`。
- 证据纪律：结果带 `git_dirty`、`binaries_newer_than_sources`、commit；区分既有失败与新增失败，**不静默扩大基线**；受限环境未测的项标未测。
- Developer ID/公证按 A18 永久阻塞：G4 的「正式签名状态准确」= 如实写 ad-hoc 与不可公证原因，不是去公证。
- 「Dozer 链接里仍有 WebKit」是预期（wry 预览/应用/内容视图），不得据此判失败；判据是 Digger 无 CEF。
- 日志/测量不得含用户真实 profile 或凭据；隔离 `DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`；GUI 锁 `/private/tmp/dozer-cef-gui.lock` 仅 `mkdir` 成功才运行并 `rmdir`；杀进程只按 pid。

## Review Focus

- Dozer 引入 CEF 后，**共享 workspace 的默认依赖**不得带出 CEF：`cargo tree -p dozer-core -p dozerd -p dozer-mcp -p dozer-browser-use` 无 `cef`/`bytehost-browser-cef`，仅 `dozer-app --features cef-browser` 有。
- Digger 包体里不得出现 `Chromium Embedded Framework`、CEF helper、`libcef`，且 `otool -L` 的间接依赖里也没有。
- 资源对照里被辅助进程污染的数据（用户已安装的 Dozer 的 WebKit helper 被误归因）：必须在无其他 Dozer 实例的条件下重测，并写明测量时进程清单。
- 文档承诺与代码不一致：用户指南不得宣称尚未做到的能力（OOPIF、硬件接管未验证、公证、权限提示）。
- A 项勾选必须链接到 `git_dirty=false` 的证据；人工项（G1/G2 清单、硬件接管、真实站点）未做就不勾。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `docs/superpowers/reviews/2026-12-05-cef-closeout-gates.md`（新建） | 全量门禁结果与既有/新增失败分类 |
| `docs/superpowers/reviews/2026-12-05-cef-digger-cef-free.md`（新建） | Digger 核验记录：命令、输出摘要、结论 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md` | A10 最终对照表、WebKit 重测、CEF 更新评估追加 |
| `docs/browser-use-guide.md`（新建，Step 1 确认位置） | 用户/agent 指南 |
| `crates/dozer-browser-use/src/lib.rs` 等 | 仅文档注释/模块说明的纠正，不改行为 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` | A01–A10 填表 |
| `docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md` | 总览收口 |

---

### Task 1: 全量门禁基线与失败分类

**Files:** Create `docs/superpowers/reviews/2026-12-05-cef-closeout-gates.md`

**Interfaces:**
- Produces: 一张表，每条门禁一行：命令、结果、通过/失败数、失败用例名、归类（既有失败/新增失败/环境）、`git_commit`、`git_dirty`。

- [ ] **Step 1: 在带 `.git` 的干净 checkout 跑全部**（独立 `CARGO_TARGET_DIR`）：
  `cargo fmt --check`；`cargo clippy --all-targets`（记录告警总数与 `cef-browser` feature 下的告警，对照最近一次已知基线，新增的逐条说明）；
  `cargo test -p dozer-browser-use -p dozer-core -p dozer-client -p dozer-mcp -p dozer-panel-browser -p dozerd`；`cargo test -p dozer-app`；`cargo test -p dozer-app --features cef-browser`；
  `bash scripts/check-i18n.sh`、`python3 scripts/audit/check_panel_boundary.py`、`bash scripts/check-shared-deps.sh --offline`、`bash scripts/check-log-scope.sh`、`python3 -m unittest scripts/tests/test_cef_fetch.py`。
- [ ] **Step 2: 分类失败**：任何失败先在 `main` 的上一已知好提交复现判断是否既有；新增失败必须修复（回到相应 P 的代码）或明确裁决为已知并写理由，**不得放宽门禁或调基线掩盖**。`check_panel_boundary.py` 基线只允许收紧不允许放宽。
- [ ] **Step 3: 依赖闭包检查**（Review Focus 第 1 条）：对 `dozer-core`、`dozerd`、`dozer-mcp`、`dozer-browser-use`、`dozer-client`、`dozer-panel-browser` 各跑 `cargo tree -p <crate> -e normal | grep -i -E "cef|bytehost-browser-cef"`，期望无输出；`dozer-app` 默认 feature 同样无，`--features cef-browser` 才有。输出写入报告。
- [ ] **Step 4: 提交** `docs(cef): record the close-out gate run`。

---

### Task 2: Digger CEF-free 核验（只读）

**Files:** Create `docs/superpowers/reviews/2026-12-05-cef-digger-cef-free.md`

**Interfaces:**
- Consumes: `../digger` 的当前 pinned tag（读它的 `Cargo.toml`/`Cargo.lock` 里 `bytehost-*`/`byteui`/`bytegit` 的 tag）；Dozer 已发布 tag 的版本组（libs-2026-10-28 系列之后的实际值以 Cargo 清单为准）。
- Produces: 带命令与原始输出摘要的核验记录；结论三选一：CEF-free 成立 / 不成立（列出污染路径）/ 部分未测。

- [ ] **Step 1: 建只读环境**：`git -C ../digger worktree add /private/tmp/digger-verify <当前 HEAD>`（或在其干净 checkout 里直接读）；确认**没有**本地 `.cargo/config.toml` 的 path patch 指向 Dozer 或 `../bytehost`；有则在 worktree 里移除该文件（不动原仓库），并在报告里写明。
- [ ] **Step 2: 依赖图**：`cargo tree -p digger-desktop`（以其实际包名为准）→ 保存；`grep -i -E "cef|chromium"` 期望无命中；另跑 `cargo tree -p digger-desktop -i bytehost-browser-core`（若存在）确认只有中立契约、无 `bytehost-browser-cef`。
- [ ] **Step 3: 构建与测试**：在其 pinned tag 上构建并 `cargo test -p digger-desktop`，记录通过/失败数；失败先判断既有还是与本迁移相关；**不得**通过改 Digger 或加 patch 让它变绿。
- [ ] **Step 4: 产物核验**：构建 Digger 的 `.app`（按其自带脚本，不替换用户安装）后：`otool -L` 主二进制与各 helper 的完整链接清单；bundle 文件清单（`find ... -maxdepth 4`）；断言无 `Chromium Embedded Framework`、无 `*Helper (GPU|Renderer|Plugin|Alerts)*` CEF helper、无 CEF SDK 下载痕迹；体积记录。macOS 上确认仍链接 WebKit（`otool -L | grep WebKit`）。
- [ ] **Step 5: 行为基线（人工，本任务不勾选）**：Digger 浏览器面板打开页面、登录保持的目视清单（步骤+期望+结果栏），与 G2 人工矩阵同一次桌面会话做。
- [ ] **Step 6: 清理** worktree（`git worktree remove`），写报告，提交 `docs(cef): record the Digger CEF-free verification`。

---

### Task 3: 资源对照终版（A10）与 CEF 更新评估

**Files:** Modify `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md`；可能 Modify `docs/cef-update-process.md`（仅在评估暴露流程缺口时）

**Interfaces:**
- Consumes: `scripts/cef/measure-resources.py`（支持 `DOZER_MEASURE_APP_ARGS`）、`scripts/cef/_gui_harness.py`、P5 的对照数据（CEF 安装 447.6 MB vs WebKit 98.8 MB；压缩 186.8 vs 38.3 MB；RSS 712/1210 MB vs 230/485 MB；冷/暖启 1.92/0.87 s vs 2.03/1.04 s）。
- Produces: 补全 A10 要求的维度：1/5 tabs、隐藏/切项目、**空闲 CPU（重测）**、稳定内存、CEF 子进程数量、崩溃恢复、退出残留。

- [ ] **Step 1: 重测 WebKit 空闲 CPU**：先 `pgrep` 列出机器上所有 Dozer/WebKit 相关进程，**用户的日常 Dozer 在运行则无法完全排除**；此时改为用 `ps` 按 pid 树只采被测实例，并在报告写明采样方法与残余污染风险；仍不可信则标「未测」，不编造。
- [ ] **Step 2: 补测其余维度**：1 tab / 5 tabs 的 RSS 与进程数；隐藏面板与切项目后的 CPU/内存；浏览器崩溃恢复（隔离实例内 `Page.crash`，同 tab 恢复耗时）；退出后残留（复用 `scripts/cef/check-exit-residue.sh`，目标 0 残留）。所有数据写成表格，注明构建 commit 与 `git_dirty`。
- [ ] **Step 3: 说明「约 300 MB」**：表里明确写实际增量（P5 数据：安装约 349 MB、压缩约 149 MB），指出规格口径偏低，不改规格。
- [ ] **Step 4: CEF 更新评估**：按 `docs/cef-update-process.md` 对 156.0.33 与 158.0.7 做**评估**（读发布说明/安全公告、与 `runtime-manifest.json` 与 bytehost 的 API hash 兼容性、列出需回归的项），**不升级**；结论（建议升/暂不升及理由）写入报告。OOPIF 修复记录一并检索一次。
- [ ] **Step 5: 未 strip 的 release 二进制**：量化 strip 后的体积收益（只测算，不改构建脚本），写入报告供用户决定。
- [ ] **Step 6: 提交** `docs(cef): finalize the A10 comparison and the CEF update assessment`。

---

### Task 4: 文档清理与用户指南

**Files:** Create `docs/browser-use-guide.md`（Step 1 先确认放置位置：`docs/` 现有约定）；Modify `crates/dozer-browser-use/src/lib.rs` 的模块注释、MCP 工具描述中误导性文字（`crates/dozer-mcp/src/server.rs`，仅描述字符串；若改动影响 `tools_list_golden.json` 则同步并说明）

**Interfaces:**
- Produces: 指南覆盖——什么是同 target 协作、`browser_use` 与 `browser_v2_*` 工具索引、scope 与登录（Global 与项目不共享）、首次升级需重新登录与迁移说明条、用户接管与「交还 Agent」、站点限制（embedded 登录被拒、OOPIF 不支持、权限提示默认拒绝）、上传下载规则（项目根限制、不自动运行下载）、清理站点数据（只在面板、不开放 MCP）、常见故障（CEF 缺失的不可用页与重试、Keychain 提示、profile 版本不兼容、进程残留）。

- [ ] **Step 1: 盘点误导性描述**：`legacy`（WebKit DOM 原型）的模块注释、MCP 工具说明、README/docs 中提到旧「浏览器 DOM 原型」能力的位置；不删除可追溯的历史文档，只在正式路径里标明 legacy 仅为兼容旧 12 工具。列清单写进提交说明。
- [ ] **Step 2: 写指南**：每条断言都要能在验收文档或代码里找到依据；**未验证的能力（硬件接管、真实站点、权限提示、OOPIF、公证）明确写「未验证/不支持」**。
- [ ] **Step 3: 一致性核对**：指南中每个工具名/参数在 `tools_list_golden.json` 或 `features.rs` 能找到；每个路径/环境变量在代码里存在（`grep` 证实）；不存在的不写。
- [ ] **Step 4: 门禁**：`cargo fmt --check`、`cargo test -p dozer-mcp`（golden 若变要有理由）、`bash scripts/check-i18n.sh`。
- [ ] **Step 5: 提交** `docs: browser use guide and legacy-prototype wording`。

---

### Task 5: A01–A10 填表与迁移裁决

**Files:** Modify `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`、`docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md`

- [ ] **Step 1: 填 A01–A10 表**：每行「证据链接 / 结果（✓ 通过 / ◐ 部分 / ✗ 未通过 / ⌛ 待人工）/ 剩余问题 / 对应测试或实机记录」。依赖关系：A01（G1/G2 人工）、A03（P1 真实 Keychain）、A04（P2）、A05（P4）、A06/A07（P3 + P4 任务 5）、A08/A09（P5 + P1）、A10（任务 3）、A02（任务 2）。
- [ ] **Step 2: Gate 裁决**：G1–G4 逐个写通过/未通过与缺口；**任何关键 gate 未过则总览保持「迁移未完成」**，不得因脚本全绿而宣布完成。人工项（G1/G2 清单、硬件接管、真实站点、Digger 行为基线）逐条列出「谁在何时做」。
- [ ] **Step 3: 三仓库最终审查**：Dozer、`../bytehost`、`../digger` 各列 `git status`、与上次发布 tag 的差异摘要、是否有未推送提交/未发布 tag；Dozer 的 `Cargo.lock` 里 bytehost tag 与 bytehost 仓库最新 tag 是否一致；只交付必要变更，**不推送、不打 tag、不发版**，由用户裁决。
- [ ] **Step 4: 更新总览计划**：状态表、子计划表、阻塞项与后续待办收口为终态；归档文件不动。
- [ ] **Step 5: 提交** `docs(cef): fill the A01-A10 table and record the migration decision`。

**出口条件：** A01–A10 每项有裁决与证据链接；G1–G4 状态如实；Digger CEF-free 有一手记录；用户指南与代码一致；剩余人工项清单明确。迁移是否「完成」取决于人工项，不取决于本计划是否执行完。

## 与其他子计划的关系

- 依赖 P4（A05、G3 的脚本部分）与 P5（已合并）；任务 2、3、4 与 P4 互不冲突，可提前并行；任务 1 与 5 必须在 P1/P3/P4 代码都合并之后做，否则要重做。
- 本计划产生的人工项（Digger 行为基线）与 P1 的 G2 矩阵、P3 的硬件接管清单、P4 的真实站点清单合并为同一次桌面会话。
- 跨仓库：本计划不改 Digger/bytehost。若核验发现需要在其他仓库修复，写成需求交用户决定。
