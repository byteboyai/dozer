# Dozer 内嵌 CEF 与 Browser Use：总览计划

日期：2026-11-16；2026-12-05 拆分为六份子计划，本文件只保留目标、依赖与状态索引。

唯一对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md)

**完整原文（含全部历史状态叙述、T0–T10 任务正文、交接记录）**：[归档](2026-11-16-dozer-cef-browser-use-archive.md)。证据与逐项验收见 [T8 验收矩阵](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)。

## 目标与约束

把 Dozer 首页/项目浏览器迁移为随包内嵌 CEF，完成规格 B01–B12；用户在该页登录后，MCP agent 使用同一个 target，并持久保存站点状态。Digger 继续原 WebPool/WebKit；Dozer 的可信预览与内容 WebView 继续 wry。

- CEF 平台机制在 Bytehost 独立 crate，Dozer 只接产品策略/宿主适配，不在两仓各写一套 CEF 生命周期。
- 不把编译、mock、jsdom 通过当作真实 CEF 通过；不把 ad-hoc 签名当作正式公证。
- Developer ID/公证按 A18 裁决**永久阻塞**，产物是 ad-hoc 候选包，不分发。
- 不自动 bump 产品版本、发布 tag、替换运行中的安装；验证构建用 `DOZER_SKIP_BUMP=1`。
- 证据纪律：验收结果必须带 `git_dirty`、`binaries_newer_than_sources`、commit；脏树/旧二进制不能作为勾选依据。

> **剩余工作以 [2026-12-08 剩余计划](2026-12-08-cef-remaining.md) 为准**；下面的状态表是历史快照。

## 收口状态（2026-12-09）

**G1–G4 通过（限 ad-hoc 候选包，G2、G3 带豁免），Dozer 侧迁移收口。** 终表与豁免见
[验收记录](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)「收口」节。未闭合：A02（Digger 行为基线）、
A09（scope 清理缺口，需 bytehost）。下面的内容是 2026-12-05 的历史快照。

## 历史状态（2026-12-05）

Gate：**G1 通过（2026-12-08，限 ad-hoc 包）；G2、G3、G4 未通过。**

| 任务 | 状态 | 关键缺口 |
|---|---|---|
| T0 基线 | 资源对照已采（12-05，mock keychain）；人工浏览基线未做 | 人工浏览基线；WebKit 空闲 CPU 数据不可信需重测 → P6 |
| T1 探针 | 开发路径通过，G1 未过 | 真实 Keychain 登录保持与退出 flush → P1 |
| T2 契约 | 基本完成 | Digger CEF-free 证据 → P6 |
| T3 Profile | 部分 | 真实 Keychain Cookie 跨重启（11/11 的 Cookie 两项已于 12-04 撤回）、scope 清理、scope 显示、迁移提示 → P1 |
| T4 CEF 面板 | 可用，G2 未过 | IME/Edit/焦点/wry 同窗/保活/退出矩阵、故障重试 UI → P1 |
| T5 自动化 | P2 已落地（真机 103/103，12-05） | 仅剩 OOPIF，被 CEF 阻塞（156.0.30，未发现修复记录） |
| T6 截图/诊断 | B07–B10 各有真机验收 | 真实站点、面板 UI、原生选择器等尾项 → P4 |
| T7 MCP/broker | 大半；条件等待已由 P2 落地 | P3 已合并：已派发回收、GUI lease、合成事件接管 wait/drag 真机 14/14、broker 真机 16/16（检查 1 后台项目路由未测）。剩：真实硬件输入接管清单、权限提示/文件选择器（需 bytehost 改动，→ P4） |
| T8 端到端 | 矩阵已建，G3 未过 | B01–B12 逐行闭合、故障流程、真实站点 → P4 |
| T9 随包发布 | P5 脚本部分完成（bundle 校验 45/0、重定位 11/11、更新流程文档） | 升级/回滚的 profile 版本标记（P5 任务 4）、强制离线、缺 Framework 崩溃缺陷；公证永久阻塞 |
| T10 收口 | 脚本部分完成 | 全量门禁、Digger CEF-free、资源对照、A01–A10 填表均已记录；迁移裁决为「未完成」，等人工项 |

阻塞项（非「没做」）：**OOPIF**（CEF 平台限制）、**Developer ID 公证**（A18）、**IME 等人工项**（需人在桌面前）、**真实 Keychain 复测**（需放行登录钥匙串的环境）。

## 子计划

| # | 计划 | 出口 | 依赖 | 状态 |
|---|---|---|---|---|
| P1 | [G1/G2 人工验收与 Profile 收口](2026-12-05-cef-p1-g1-g2-acceptance-and-profile.md) | G1、G2；A01 GUI 部分、A03、A09 提示/清理 | 无 | 任务 1 脚本、任务 2 清单、任务 3（不可用状态与重试）、任务 4（scope 清理，仅宿主侧）已合并；linked 模式已过（2026-12-07，23/23，`ee901865`）；**待用户执行人工清单，并目视确认不可用页**；任务 5（scope 徽标与迁移说明条）已合并，**需目视**；任务 6（出口回填）待人工验收后做 |
| P2 | [Browser Use 自动化补齐](2026-12-05-cef-p2-browser-use-automation.md) | B02–B06 全部有真机证据；A04 | 无 | **已完成并合并**（103/103，`git_dirty=false`，OOPIF 除外） |
| P3 | [broker 收尾与用户接管](2026-12-05-cef-p3-broker-and-takeover.md) | A06、A07 | P2 的条件等待 | 任务 1–5 已合并；硬件接管清单 2026-12-08 已做（键盘接管与证书页两个缺陷已修复并复测通过，`3c85cb8c`），**A06 部分**（权限提示无任何提示；drag/type 中途打断手工未测）、**A07 未通过**（检查 2–4 绿，检查 1 实测失败：后台项目不可执行） |
| P4 | [B07–B10 尾项与 T8 端到端闭环](2026-12-05-cef-p4-capture-dialog-files-and-e2e.md) | G3；A05 | P1、P2、P3 | 任务 1–4 已合并（popup→tab、对话框挂起快速失败、诊断补全、文件选择器拦截；隐藏 tab 截图改为拒绝）；**权限提示需 bytehost 改动**（需求文档已写）；任务 5（端到端）已合并（核心流程 44/44、故障流程 52/52，另修 3 个缺陷：诊断丢失未读 body 的错误响应、客户端断线占住 in-flight 槽、renderer crash 后挂起）；任务 6（G3 裁决）未做，等人工项 |
| P5 | [随包 Release、升级回滚与资源基线](2026-12-05-cef-p5-release-packaging.md) | G4（按 A18 口径）；A08、A10 对照表 | P1（缺资源时的可读故障 UI） | 任务 1–6 已合并（任务 4 profile 版本标记已落地，回滚需恢复升级前 profile 备份）；G4 未勾 |
| P6 | [收口、Digger CEF-free 与资源对照](2026-12-05-cef-p6-closeout-and-digger-cef-free.md) | A02、A10；迁移整体收口 | P4、P5 | 任务 2–4 已合并（Digger HEAD fbfd07f CEF-free 成立；A10 终表；用户指南 `docs/user_guide/browser-use.md`）；任务 1（全量门禁，`cc44f08b` 起，含 clippy 与迁移前基线对照及告警清理）、任务 5 的填表与裁决（[终表](../reviews/2026-11-16-dozer-cef-browser-use-acceptance.md)）已做；**迁移未完成：G1–G4 全未通过，剩余都是人工项**（P1 人工清单、P3 硬件接管、P4 真实站点、Digger 行为基线） |

后续待办（P6：CEF 156.0.34 补丁升级需先有 bytehost 绑定与 fetch-cef.sh xz 支持；release strip 约省 17.6 MB 安装/2.5 MB 压缩，未启用；Digger 提交的 Cargo.lock 过期；WebKit 模式空闲 CPU 偏高待查。来自 P2/P3/P5 的发现；P3：GUI 启动首次轮询约 1.2s 对 3s 宽限期余量不大，慢机器可能需调大；v2 轮询已改为轮询所有打开项目）：①缺 CEF Framework 的 SIGABRT 已修（a7df80e0）；②P1 任务 5 仍改 `cef.rs`，与后续任务串行；⑤scope 清理缺口：本次运行未打开、无 cookie 的站点 localStorage/IndexedDB 清不到，需 bytehost 提供销毁 scope context 的接口；③WebKit 对照包空闲 CPU 需重测（辅助进程归因不干净）；④CEF 更新评估（156.0.33/158.0.7）按 `docs/cef-update-process.md` 做。

执行顺序：**P1、P2、P5 可并行起步**（P2、P5 不需要人在场）；P3 接在 P2 后；P4 汇合；P6 最后。P3/P4/P6 依赖前面的结论，等前三份落地后再按实际情况细化，不提前写。

## 维护约定

- 子计划内用 checkbox 追踪；本文件只在子计划出口达成时更新上表，不再堆叠状态叙述。
- 新的证据与复核记录写进 `docs/superpowers/reviews/`，本文件只放结论与链接。
- 规格 A01–A10 与 T 编号保持可追踪；子计划的出口条件对应规格 §13 的 A 项。
