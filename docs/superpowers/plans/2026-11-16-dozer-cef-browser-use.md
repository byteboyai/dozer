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

## 当前状态（2026-12-05）

Gate：**G1、G2、G3、G4 均未通过。**

| 任务 | 状态 | 关键缺口 |
|---|---|---|
| T0 基线 | 部分 | 人工浏览基线与同口径资源数据 → P5 |
| T1 探针 | 开发路径通过，G1 未过 | 真实 Keychain 登录保持与退出 flush → P1 |
| T2 契约 | 基本完成 | Digger CEF-free 证据 → P6 |
| T3 Profile | 部分 | 真实 Keychain Cookie 跨重启（11/11 的 Cookie 两项已于 12-04 撤回）、scope 清理、scope 显示、迁移提示 → P1 |
| T4 CEF 面板 | 可用，G2 未过 | IME/Edit/焦点/wry 同窗/保活/退出矩阵、故障重试 UI → P1 |
| T5 自动化 | 大半（真机 48/48） | drag、条件等待、frame 内 ref、depth>1 输入 → P2；OOPIF 被 CEF 阻塞 |
| T6 截图/诊断 | B07–B10 各有真机验收 | 真实站点、面板 UI、原生选择器等尾项 → P4 |
| T7 MCP/broker | 大半 | 条件等待 → P2；已派发请求回收、GUI lease、接管硬件输入验证 → P3 |
| T8 端到端 | 矩阵已建，G3 未过 | B01–B12 逐行闭合、故障流程、真实站点 → P4 |
| T9 随包发布 | 仅 manifest 与开发包 | 离线安装、升级回滚、体积、更新流程 → P5；公证永久阻塞 |
| T10 收口 | 未做 | 全量门禁、Digger CEF-free、资源对照、A01–A10 填表 → P6 |

阻塞项（非「没做」）：**OOPIF**（CEF 平台限制）、**Developer ID 公证**（A18）、**IME 等人工项**（需人在桌面前）、**真实 Keychain 复测**（需放行登录钥匙串的环境）。

## 子计划

| # | 计划 | 出口 | 依赖 | 状态 |
|---|---|---|---|---|
| P1 | [G1/G2 人工验收与 Profile 收口](2026-12-05-cef-p1-g1-g2-acceptance-and-profile.md) | G1、G2；A01 GUI 部分、A03、A09 提示/清理 | 无 | 已写，未开始 |
| P2 | [Browser Use 自动化补齐](2026-12-05-cef-p2-browser-use-automation.md) | B02–B06 全部有真机证据；A04 | 无 | 已写，未开始 |
| P3 | T7 broker 与接管收尾 | A06、A07 | P2 的条件等待 | **未写**（任务正文见归档 T7） |
| P4 | B07–B10 尾项与 T8 闭环 | G3；A05 | P1、P2、P3 | **未写**（见归档 T6/T8） |
| P5 | [随包 Release、升级回滚与资源基线](2026-12-05-cef-p5-release-packaging.md) | G4（按 A18 口径）；A08、A10 对照表 | P1（缺资源时的可读故障 UI） | 已写，未开始 |
| P6 | T10 收口与 Digger CEF-free | A02、A10；迁移整体收口 | P4、P5 | **未写**（见归档 T10） |

执行顺序：**P1、P2、P5 可并行起步**（P2、P5 不需要人在场）；P3 接在 P2 后；P4 汇合；P6 最后。P3/P4/P6 依赖前面的结论，等前三份落地后再按实际情况细化，不提前写。

## 维护约定

- 子计划内用 checkbox 追踪；本文件只在子计划出口达成时更新上表，不再堆叠状态叙述。
- 新的证据与复核记录写进 `docs/superpowers/reviews/`，本文件只放结论与链接。
- 规格 A01–A10 与 T 编号保持可追踪；子计划的出口条件对应规格 §13 的 A 项。
