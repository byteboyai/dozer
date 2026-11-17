# T4/G2 GUI 接入审核

日期：2026-11-17  
审核对象：[T4/G2 开发报告](2026-11-17-dozer-cef-t4-g2.md)、Dozer CEF adapter、宿主消息路由，以及 Bytehost v0.4.25 runtime。

结论：**需要修改，G2 不通过，T4 不能标记完成。** 启用 `cef-browser` 的 Dozer 浏览器面板现在确实接到了 CEF；默认关与发布切换留到 T9 是报告明确说明的阶段状态，不单独列为缺陷。报告主动保留 G2 未通过是准确的。以下是需要修复的实现问题，不只是尚缺人工验收。

## R1 · P1：关闭浏览器 tab 会走关闭整个宿主窗口的路径

位置：`crates/dozer-app/src/browser_native/cef.rs:187–193`；Bytehost `crates/bytehost-browser-cef/src/runtime.rs:934–948`、`:372–374`；宿主 `crates/dozer-app/src/platform/window_events.rs:5009–5035`。

tab 从 specs 消失后调用 runtime.close_target，后者调用 CloseBrowser(1)。当前 windowed CEF child 直接挂在 Dozer 主窗口 NSView 下，而 LifeSpanHandler::DoClose 返回 0。所钉 SDK 的 `include/cef_life_span_handler.h` 明确说明：windowed 模式中返回 false 会向顶层父窗口发送标准关闭通知（macOS 为 performClose:）。Dozer 的主窗口 CloseRequested 则直接进入退出流程。

因此该实现没有把“关闭一个 browser target”和“退出 Dozer”分开；根据 SDK 关闭语义，关 tab 可能触发整个 Dozer 退出。报告的截图与 SIGTERM 清零不覆盖此路径，本轮未用 GUI 实测它。

修复要求：提供逐 surface 的 native child 销毁/关闭协议，在 DoClose 中处理单 target 生命周期，避免把 tab close 冒泡为主窗口退出；等待该 target 的 OnBeforeClose 后移除双向映射和相关请求。测试：两个 browser tabs 中关一个，另一个及 Dozer 窗口仍存活；关最后一个也不能退出应用。不要只把 DoClose 改成 true 而不完成 view 销毁。

## R2 · P1：隐藏浏览器面板被当作删除全部 tab

位置：`crates/dozer-app/src/app/app.rs:4555–4561`、`crates/dozer-app/src/platform/window_events.rs:1237–1245`、`crates/dozer-app/src/browser_native/cef.rs:179–194`。

当左右栏均不显示 Web 面板时，browser_desired 返回空 Vec，但 context 仍是当前项目。CefBackend::sync 用这个“可见期望清单”推导完整 live tab 集合，于是把该项目所有 targets 当 stale 并关闭。再次打开浏览器面板会重建并导航，未提交表单、滚动和页面运行状态丢失；还会进入 R1 的主窗口关闭路径。

修复要求：单独传入权威 tab 存活清单和当前可见 surface 清单；面板不可见只 hide/park，真正关闭 tab/项目才销毁。复测：页面输入未提交表单并滚动，切到 Files 等面板再回来，target/generation、表单、滚动都保持。不能以 profile Cookie 保留代替页面保活。

## R3 · P1：每次 sync 都强制把焦点交给 CEF

位置：`crates/dozer-app/src/browser_native/cef.rs:212–214`。

只要 spec.visible 为 true，每次 sync 都调用 set_focus(true)。sync_previews 在宿主消息和窗口事件后执行，因此用户点地址栏、find、终端或同窗预览时，下一次同步就会重新要求 CEF 成为焦点。它绕过宿主既有的 FocusIntent 流程，可能使地址栏输入、中文组合输入、快捷键和复制粘贴落到网页。

修复要求：把可见性同步与焦点意图分开；仅在用户明确激活网页或消费 Browser 焦点意图时请求 CEF focus，隐藏/让出焦点时正确释放。测试地址栏和 find 连续输入、中文 IME、终端与 wry 预览焦点保持；不能用“页面可输入”代替其他控件不被抢焦点的验证。

## R4 · P1：跨项目保留 target，却丢弃后台事件和异步消息身份

位置：`crates/dozer-app/src/browser_native/cef.rs:379–389`、`:401–436`；`crates/dozer-app/src/app/message.rs:253`；`crates/dozer-app/src/app/update.rs:872`、`:901–921`。

runtime.drain_events 会取走所有 target 事件，route_event 遇到非当前 context 直接丢弃。项目 A 页在切到 B 后完成导航，A 的 URL/title 因此不更新；回到 A 可能显示与实际网页不一致的地址和标题。

即使事件生成时属于前台，也会被压成只带 tab_id 的 BrowserTitle/BrowserNavigated 再经 EventLoopProxy 排队。消息消费时按当前首页/项目路由，没有 context/session/target generation 校验。用户在入队与处理间切项目时，各项目重复的 tab_id 可以使 A 的消息写到 B。生成时检查一次当前 context 不能保护异步消费阶段。

修复要求：CEF 宿主事件保留完整拥有者/目标身份直到消费，在拥有它的 workspace 更新状态，后台也更新；若项目/target 已关闭或换代则丢弃。对 TargetClosed 做真实清理，不无限保留 tab_by_target/last_url/pending 请求。测试 A、B 同号 tab：A 在后台导航完成后切回地址正确；切换期间迟到事件绝不改写 B。

## R5 · P2：正常退出的 shutdown 失败被静默忽略，SIGTERM 不是关闭验收

位置：`crates/dozer-app/src/browser_native/cef.rs:739–744`；开发报告 §3 的 SIGTERM 验证。

CefBackend::drop 使用 `let _ = runtime.shutdown()` 丢弃结果。runtime 在关闭超时后会返回带 requires_process_exit 的 Timeout，并有意保持 CEF loaded；GUI adapter 没有记录结果、remaining_targets 或 drain/shutdown 耗时，也没有独立失败结果。即使发生了本轮刚要求不可误报成功的超时，产品日志也不能证明退出是否干净。

报告使用 SIGTERM 后进程清零，没有证明执行了 normal close → OnBeforeClose → profile flush → CefShutdown；本轮所查 GUI 入口未见将 SIGTERM 转换为该关闭序列的处理。

修复要求：在明确的宿主退出阶段执行并记录关闭结果，失败进入可诊断的故障退出路径，Drop 仅为兜底。以关闭主窗口/菜单退出验证所有 target 关闭与 shutdown_complete（remaining_targets=0），同时测试超时的错误路径，再做真实 profile 重启检查；将 SIGTERM 只记录为进程回收对照。

## R6 · P2：尾斜杠比较把语义不同的 URL 合并

位置：`crates/dozer-app/src/browser_native/cef.rs:168–176`、`:653–662`。

urls_equivalent 对整个 URL 调 trim_end_matches('/')。它除了合并 `https://example.test` 与根路径 `/`，还把 `/docs` 与 `/docs/`、`?q=a` 与 `?q=a/` 当作相等。地址栏改成后一地址时，sync 会跳过 navigate，却记录 last_url 已更新，实际页面与用户所输入的 URL 不一致。

已从当前源码提取该函数并编译运行，以上三组均返回 true；后两组不应被通用地视为等价。复核程序位于 `/private/tmp/dozer-g2-url-check.rs`。

修复要求：用 URL parser 仅规范 scheme/host/缺省根路径等可证明等价的组成，不删除 path、query、fragment 中有意义的字符。补根地址等价与 path/query/fragment 不等价的回归用例。

## 已核对与验证限制

- 已核对 feature、tag 依赖、helper 和 Framework 打包路径、CEF adapter、browser_desired、宿主窗口/消息处理、所钉 SDK 的关闭回调说明。
- `git show v0.4.25:crates/bytehost-browser-cef/src/runtime.rs` 与本地 runtime 文件 SHA-256 相同（`2e43c45d95f7950ab385cdb41e26bdc3fabd2bc6aa9fa7df4f64bac1d9a45012`），上述平台关闭路径不是仅存在于未发布本地 patch 的差异。
- Bytehost 原仓库 core/cef 默认测试 **18/18 通过**（`--locked --offline`，从 `/private/tmp` 启动）。这些契约/路径/前置条件测试没有验证 GUI 焦点、关闭、隐藏与消息路由；CefBackend 当前没有对应测试。
- 本轮运行了实际 URL 比较函数的最小程序，没有重新启动 GUI，也未独立复核报告截图、登录保持或整窗人工操作。R1 按所钉 SDK 关闭语义评估，其他 GUI 问题按明确代码路径分析，不能宣称已经全部现场复现。
- 未修改产品源码，仅新增本审核文档。G1/G2 保持未通过；不要据此启用 release 默认 CEF。

建议先修 R1/R2，避免关 tab/隐藏面板引起整个应用退出；再修焦点与带身份的后台事件路由，最后补退出和 URL 回归。完成这些后，再执行原报告列出的完整人工 G2 矩阵。


## 修复跟进

六项源码问题已按本审核直接修复并构建验证，见 [T4/G2 修复记录](2026-11-17-dozer-cef-t4-g2-fixes.md)。上文保留审核时的代码行与行为作为历史问题记录；当前源码已变更。人工 G2 尚未通过，不将回归测试和签名检查扩大为交互验收通过。
