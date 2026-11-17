# T4 CEF runtime 审核

日期：2026-11-17  
审核对象：[开发报告](2026-11-17-dozer-cef-runtime-t4.md)、当前 Bytehost runtime 源码与 Dozer 探针。  
结论：**需要修改，不通过本轮平台层验收；T4 / G1 / G2 均不能据此标记完成。**

报告明确说明 GUI 尚未切换、多 target 未完成、没有可消费的发布 tag，这些边界陈述属实，不单独列为缺陷。现有工作可以保留为阶段实现；先修复以下问题，再继续 GUI 接入。

## R1 · P1：关闭超时仍调用 shutdown 并返回成功

位置：`../bytehost/crates/bytehost-browser-cef/src/runtime.rs:917–940`。

等待 5 秒后不检查 `remaining_targets` 就清部分持有对象并调用 `CefShutdown`，随后始终返回 `Ok`。`targets` 中的 Browser 引用此时仍在 shared state 内，不能声称已经按所有 OnBeforeClose 完成后退出。超时也没有独立故障退出路径。

这不是仅靠代码推测：迁移后的 `/private/tmp/dozer-cef-probe.E7OWlV/report.jsonl` 实际记录 `shutdown_complete {drain_ms:5000, remaining_targets:1, shutdown_ms:68}`。因此开发报告“干净 shutdown”结论需要撤回或收窄。

修复要求：正常路径以全部 target / pending creation / 被接纳 popup 完成关闭为前提；超时必须报告明确失败并采用独立的进程故障退出策略，不能照常走成功路径；释放所有 CEF 对象后再卸载 Framework。测试正常关闭与 renderer/关闭回调迟到或不返回两个路径，runner 必须拒绝 remaining_targets 非零。

## R2 · P1：TargetIdentity 只校验 target_id

位置：`../bytehost/crates/bytehost-browser-cef/src/runtime.rs:796–805`、`:955–964`。

`navigate` 和 `with_browser` 接收完整 TargetIdentity，却只用 `target.target` 查表。保持 target_id 不变、篡改 scope/session/generation/provider 后，仍会对当前 browser 执行导航、后退、重载等副作用。target 序号在 runtime 中从 1 开始，重启后的迟到请求也可能命中新的 target-1。

修复要求：统一在副作用前比较完整 identity，错 scope、旧 session、旧 generation、错 provider 均失败且不调用 CEF；补对应负例。只接收 TargetId 的 DevTools/关闭入口应限定为已授权的内部调用，或同样接强身份。

## R3 · P1：navigation_policy 只作用于直接 API 调用

位置：`../bytehost/crates/bytehost-browser-cef/src/runtime.rs:197–207`、`:943–952`。

RuntimeClient 只注册 LifeSpan/Load/Display handler，没有 RequestHandler；策略只由 create_target 和 navigate 调用。页面链接、表单、location 导航等并不会经过这两个入口。配置了仅允许某个站点的 navigation_policy 后，页面仍可自行导航离开该站点；策略目前不是完整导航边界。

修复要求：接 CEF 实际导航取消回调，对网页与宿主发起的导航一致执行策略，并明确 frame、重定向及 popup 的覆盖范围。以允许站点跳转到策略明确拒绝的第二站点作负例，而非只测试 navigate 返回 Forbidden。默认允许 data HTML 与 API 注释不一致也应同步澄清。

## R4 · P1：单 target 限制未强制，第二次创建会造成事件串目标

位置：`../bytehost/crates/bytehost-browser-cef/src/runtime.rs:672–677`、`:252`、`:290–308`。

create_target 只拒绝正在创建中的请求；首个 OnAfterCreated 后 pending_create 清空，即可创建第二个 target。所有 TargetEntry 都设 active=true，而 load/title/address handler 忽略回调 browser，按 HashMap 第一个 active entry 归属事件。因此第二个 target 的 URL、标题、loading/document 可能写到另一个 scope 的 target。

修复要求：要么本阶段明确拒绝任何第二个存活 target，要么在 GUI 开始接 Global + Project 前完成 Browser identifier → target 映射，并让 DevTools 事件带可追溯的目标身份。测试两个 scope 同时导航，验证 URL/title/document 绝不串页。报告承认多 target 未完成，不能替代 API 对当前限制的强制。

## R5 · P2：探针把响应当成功，汇总缺少关键失败断言

位置：`spike/cef-browser-probe/src/main.rs:209–223`、`scripts/run-probe.sh:106–120`。

report_devtools_result 无条件写 success=1；CDP error 响应和 Runtime.evaluate 的 exceptionDetails 也被报成功。runner 只断言一次主文档 load_end，没有断言所需 CDP 方法成功、截图存在、shutdown 成功或 remaining_targets 为 0。大于 8192 字节的响应 body 被丢掉后，AX 结果也无法仅从 success 字段判断。

已将汇总脚本内嵌 Python 原样提取，用“主文档 200 + AX CDP error + remaining_targets=1”的负例运行，退出码仍为 0。负例文件：`/private/tmp/dozer-cef-review-negative-report.jsonl`。

修复要求：解析 CDP error / exceptionDetails，保存结构化状态；按本次验收模式断言必要方法与截图、目标关闭和退出状态。所有 fatal / shutdown_error / 非零 remaining_targets 应使相应验收失败。补正负对照后重新出证据，避免把收到结果当成执行成功。

## 验证范围与限制

- 已阅读平台 runtime、profile、core 身份契约、probe main/helper/runner/profile fixture，以及所钉 SDK 的关闭与导航回调说明。
- 原 Bytehost workspace 测试尝试因需要写其 Cargo.lock 而受当前写权限限制；未修改该仓库。随后将两个 crate 的当前源码复制到 `/private/tmp/dozer-cef-review-workspace` 独立工作区，离线测试 **15/15 通过**：12 项 core 契约、2 项 profile、1 项 seam。该结果不等同于原完整 workspace 测试，且默认 feature 不编译/执行 runtime。
- 已核对迁移后实际日志与截图事件；本轮没有重新启动 GUI、没有重跑真实 Keychain/HTTPS/登录 fixture。
- 没有修改生产代码、Bytehost 源码或开发报告原文，仅新增本审核文档。临时日志不是永久归档，后续修复应保存可复跑的证据。

建议顺序：R1 与 R5 先恢复可信验收，再修 R2–R4；然后重跑 sandbox-on、真实 Keychain、登录跨重启与多 scope 验证。保留开发报告中 GUI 未接入、tag 未发布、G1/G2 未通过的状态。
