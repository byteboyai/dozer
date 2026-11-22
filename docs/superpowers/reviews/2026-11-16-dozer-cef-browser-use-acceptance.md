# Dozer CEF Browser Use — T8 分层验收（2026-11-22）

> 状态：**未完成 Gate G3**。本文件只汇总可复核的证据，并明确标出未验项；它不代表
> B01–B12 全部通过，也不代表 G2 人工矩阵通过。
>
> 构建：`0.5.362`（target bundle 已构建，用户运行中的旧 daemon 未替换）。隔离验收使用
> `DOZER_STATE_DIR` 启动独立 `dozerd` + GUI + MCP，不触碰用户日常实例。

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

## B01–B12 矩阵

| 编号 | 结论 | 已证内容 | 未验/缺口 |
| --- | --- | --- | --- |
| B01 | ◐ 部分 | 多 tab 创建/后台读取/关闭（`MCP`，0.5.337）；v2 TabList 新 target 身份；导航、慢导航 `page_not_ready`；GUI 重启后新 target 前缀（`MCP` §15） | 后退/前进/刷新/停止最近未复测；链接新窗口/popup 与 opener 未验；tab 拖拽/激活切换的 v2 语义未验 |
| B02 | ◐ 部分 | v2 observe：URL/title/loading/viewport/frame 树/正文/elements/refs/AX/截断字段（`CEF`+`MCP`，§7、§10）；同源 iframe 元素 | 嵌套 iframe、跨源/OOPIF、每 frame AX、元素截图未验；分页/范围只验字段存在 |
| B03 | ◐ 部分 | 页面 locator 支持 ref/role+name/label/text/CSS 与 open Shadow DOM（`CEF` T5 8/8）；宿主 target/generation/document/snapshot 校验；进程实例前缀（§15） | MCP v2 动作只暴露 CSS；ref 动作仍走 legacy 工具；跨源 frame/嵌套 locator 未验 |
| B04 | ◐ 部分 | 单次左键 click（`CEF`+`MCP`，#box 计数）；禁用目标 `not_interactable`；用户真实输入检测 | 双击/右键/hover/drag 未接；遮挡/滚动后重新定位未验 |
| B05 | ◐ 部分 | fill `replace=true`（`CEF`+`MCP`，fill+submit）；legacy click/fill/scroll 真实 CDP 输入；登录页等待用户 | checkbox/radio/select_option/press_key 未验；`replace=false` 未接；IME/受控表单只做了基础 |
| B06 | ◐ 部分 | 导航中 `page_not_ready`（0.35s 慢导航）；请求 deadline；GUI 离线/项目关闭即时失败（§14–§16） | 显式元素/URL/ready 条件等待、SPA 条件、长 operation/进度未做；固定 sleep 仍出现在测试侧 |
| B07 | ⏳ 未验 | 探针/自动测试用 `Page.captureScreenshot` 存在 | 无 MCP 图片返回；viewport/full-page/element 截图与 target/document 关联未做；G3 需要 |
| B08 | ⏳ 未验 | 无 | alert/confirm/prompt、beforeunload、popup/opener 处理未实现；命令队列挂死风险未测 |
| B09 | ⏳ 未验 | wry 路径下载一律拒绝的既有策略 | CEF 上传文件选择、下载事件/进度/最终文件、宿主路径策略未验 |
| B10 | ⏳ 未验 | 无 | console/page-error、失败请求摘要、分页/时间过滤、敏感信息默认排除未做 |
| B11 | ◐ 部分 | `AwaitingUser` 密码/CAPTCHA 只读探测；登录页 observe 不解锁；`UserTakingOver` + AppKit 真实输入监视 + 写命令取消/`user_interrupted`；面板 chip/交还按钮（视图级） | 真实人工输入密码/扫码/验证码后 agent 继续未验；系统 UI/文件选择器；面板按钮点击无 e2e；CAPTCHA 为启发式 |
| B12 | ◐ 部分 | 真实 Keychain 登录 + Cmd+Q flush + 重启保持（`MCP`，0.5.337）；GUI 重启 target 身份不串 | 关闭/重开 tab 后的表单/滚动状态；LocalStorage/IndexedDB；升级包路径；scope 清理/登出/过期未复测 |

## 已明确失败/不可自动化的项

1. **G2 人工矩阵**：IME、wry 同窗、切项目、表单保活、系统对话框仍未人工验收；本环境没有
   Screen Recording/Accessibility 权限，`screencapture` 与 `cliclick` 不可用，面板 chip/按钮
   只有视图构建与状态机证据。
2. **多项目后台成功路径**：需要项目 B 在本进程先访问过（retained target）；本环境无法自动
   切项目，故只有“未知/关闭/离线”的失败分类和单项目并发证据。
3. **App-MCP 端到端仍基于 file://**：隔离第二个 GUI 实例的 HTTP 导航不启动；真实站点/登录
   只在已安装主实例上做过有限验证。

## 结论

- 可重复的自动化证据集中在 v2 observe/输入、operation、并发/幂等、GUI 生命周期与接管/等待
  用户；**B01–B06、B11、B12 为部分通过，B07–B10 未验**。
- Gate G3 要求的“B01–B12 与 A03–A07 证据齐全”**未达到**；T8 未完成。
- 下一步优先级：B07 截图 MCP、B08 对话框、B03 跨源/OOPIF、B12 关闭重开/升级；随后再用
  可用权限的环境补人工 G2 矩阵。
