# bytehost 需求：权限提示默认拒绝（含文件选择器的归属结论）

日期：2026-12-05。来源：CEF P4 Task 4（B09 原生文件选择器与权限提示）。bytehost 当前钉在 `v0.4.33`。
本文只写需求，**dozer 没有 patch bytehost、没有改 Cargo 依赖指向、没有发 tag**。

## 归属结论

| 项 | 能否在 dozer 侧经 CDP 完成 | 结论 |
| --- | --- | --- |
| 原生文件选择器（`<input type=file>`） | 能：页面会话接受 `Page.setInterceptFileChooserDialog {enabled, cancel:true}`，页面得到 `cancel` 事件，原生窗口不弹 | **dozer 已完成**，不需要 bytehost 改动 |
| 权限提示（geolocation / notifications 等） | **不能** | **需要 bytehost** |

文件选择器的做法（dozer 侧）：仅在 agent 动作进行中（加 1.5 s 宽限）开启拦截，人接管时立即关闭，
所以人在面板里自己点“选择文件”仍然得到真正的原生选择器；agent 要传文件走 `browser_v2_upload`
（项目根限制）。bytehost 不需要为此做任何事。

## 权限提示为什么 dozer 做不了

真机实测（CEF 156.0.30，bytehost v0.4.33，隔离 GUI，loopback 页面，agent 经 CDP 点击触发）：

- 基线：`navigator.geolocation.getCurrentPosition(...)` 与 `Notification.requestPermission()` 的页面回调
  **5 s 内都不触发**——提示一直挂着，没有任何 UI 能回答它，页面永远等下去。
  `getUserMedia({video:true})` 则立即 `NotAllowedError`（CEF 对媒体默认拒绝），已经是对的。
- CDP 页面会话里 `Browser.setPermission` 能被接受，但不带 `browserContextId` 时只作用在默认 context，
  不是我们按 scope 建的 request context，对页面无效；带上 `Target.getTargetInfo` 给出的
  `browserContextId`（如 `1AEF1D69312CAF342ADB7D478A7AFA04`）则每一条都返回
  `{"code":-32602,"message":"Failed to find browser context for id …"}`——CDP 的 browser-context 查找
  不认识 CEF 的 per-scope RequestContext。所以没有 dozer 侧的 CDP 路径可走。
- 页面脚本侧覆盖 `navigator.permissions`/`geolocation` 属于伪造，不接受。

因此“默认拒绝并让页面回调得到 denied”必须在 CEF 的权限 handler 里做，那是 bytehost 的
`RuntimeClient`。当前 `RuntimeClient` 只提供 life_span / load / display / request / jsdialog /
download 六个 handler，没有 permission handler。

## 需要的 API 形状

1. `RuntimeClient::permission_handler()` 返回一个新的 `RuntimePermissionHandler`：
   - `on_show_permission_prompt(browser, prompt_id, requesting_origin, requested_permissions, callback)`：
     默认策略 **Deny**——立即 `callback.cont(DENY)` 并返回 true（已处理），页面的 Promise/回调随即得到
     `denied`/错误；不弹任何 UI。
   - `on_request_media_access_permission`：保持拒绝（与现状一致，但显式化）。
   - `on_dismiss_permission_prompt`：清理对应记录。
2. 策略类型：`PermissionPolicy::{Deny}`（默认且当前唯一）。预留 `Ask` 但本期不实现；**不提供“全部允许”**。
   放在 `CefRuntimeConfig`（运行期固定），不开 per-origin 白名单（那是后续产品决策）。
3. 事件：`BrowserEvent::PermissionDenied { origin: String, permissions: Vec<String> }`（`permissions` 用
   `geolocation`/`notifications`/`camera`/`microphone`/`clipboard-read`/… 这类稳定名字，不透传位掩码），
   带 opener 同样的 `TargetIdentity`。dozer 收到后写一条该 target 的诊断（和文件选择器的 host note 同类）。
   事件不得携带页面可控的长文本，origin 只给 scheme+host+port。
4. 线上/依赖形状：只追加（新 handler、新事件变体、新配置字段带默认值），不改既有类型。

## 测试点

- 单测：权限位掩码 → 稳定名字映射（含未知位的兜底）；默认策略为 Deny；没有任何返回 GRANT 的路径
  （用穷举测试断言 `Deny` 之外的结果不可构造）。
- `tests/seam.rs`（真实 CEF）：页面请求 geolocation → 1 s 内页面回调得到 denied，且发出
  `PermissionDenied{permissions:["geolocation"]}`；`Notification.requestPermission()` 得到 `"denied"`；
  `getUserMedia` 行为不变；同一页连续请求不堆积（`on_dismiss_permission_prompt` 清理）；
  target 关闭后无残留记录。
- 不回归：下载/对话框/popup 既有 handler 不受影响（seam 全套）。

## 发版后 dozer 侧要做的事（不在本次）

- 把 `Cargo.toml` 的 bytehost tag 一次升到新版本（所有 bytehost crate 同 tag）。
- 消费 `PermissionDenied` 写诊断，并把
  `scripts/cef/run-b09-chooser-acceptance.py` 里 geolocation / notifications 两项从“未测（需要 bytehost）”
  改为真断言。
- 验收文档 B09 行里“权限提示”从缺口移除。
