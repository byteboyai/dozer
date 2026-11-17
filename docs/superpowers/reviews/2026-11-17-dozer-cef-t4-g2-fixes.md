# T4/G2 审核修复记录

日期：2026-11-17  
对应：[G2 审核](2026-11-17-dozer-cef-t4-g2-review.md)。

状态：六项源码修复已直接落在 Dozer 工作树，已编译、测试并重建 CEF 开发 bundle。没有修改相邻 Bytehost/Digger，也不需要再次应用平台补丁。**真实整窗人工验收尚未完成，G2/T4 不标记通过。**

## 修复

### R1：单 tab 关闭与主窗口退出分离

CEF adapter 不再调用 `runtime.close_target` 关闭挂在 Dozer 主窗口下的 child。宿主只拆除对应的原生 `CefBrowserHostView` 子视图；由 CEF 自己在该 view 销毁时调用 WindowDestroyed 和 OnBeforeClose，不经 DoClose → 主窗口 performClose 的路径。

依据已核对到所钉 SDK 提交的[官方实现](https://github.com/chromiumembedded/cef/blob/6028375/libcef/browser/native/browser_platform_delegate_native_mac.mm)：该 wrapper view 的 dealloc 通知 browser，默认 CloseHostWindow 则通知顶层 NSWindow。这里采用宿主子视图层级销毁路径，不手工调用 CEF 私有 WindowDestroyed API，也不复制平台 runtime。

等待关闭期间保留目标绑定；pending create 完成后若已被关闭，则立即拆除它。每个 target 的 native handle 最多拆除一次，避免 OnBeforeClose 迟到时再次使用已销毁指针。收到 TargetClosed 后清理双向映射、URL、可见/关闭状态及关联 legacy 请求。

### R2：完整存活清单与可见清单分离

`App::cef_browser_inventory` 提供首页和全部已打开项目的 tab 清单，与当前显示哪个面板无关。宿主每次同步先对这份权威清单做 reconcile，再对 visible specs 做几何/隐藏同步。切换到 Files、隐藏浏览器面板或切项目不再使 target 退出；真正删除 tab/关闭项目才拆除对应 surface。

### R3：可见性同步不再抢焦点

移除 sync 中对所有可见网页反复调用 set_focus(true) 的逻辑。网页获焦仍通过宿主既有的一次性 FocusIntent / BrowserNative::focus 路径。页面隐藏时释放焦点；可见性本身不再触发强制获焦。几何同步同时修正旧 last_scale 提前赋值造成的比较问题，并计入窗口高度变化。

### R4：后台事件和队列保留完整身份

新增 `BrowserCefEvent`，携带 owner Context、tab、完整 TargetIdentity 和页面更新内容。后台 target 的事件不再被取走后丢弃；消费时由 native adapter 校验当前绑定、session/generation 和 closing 状态，再按消息自带 project id 投递到对应 workspace，首页单独投递，均不依赖当前聚焦项目。

URL 缓存在消息消费时与面板状态一起确认，避免“引擎已跳转但排队中的面板尚未更新”被误判成再次导航旧 URL。target 关闭会取消相关待处理 observe；迟到 CDP 结果不会再被当作 autotest 内容打印。

### R5：明确的退出结果

主窗口 CloseRequested 在退出 event loop 前显式执行 CEF shutdown；Drop 只作同一流程的兜底。先拆除并等待全部 child（包括 pending creation）最多 5 秒，再调用 runtime.shutdown。若目标未关闭，不调用仍可能向父窗口发关闭通知的正常 runtime shutdown，记录失败并退出 70；成功记录 `CEF shutdown_complete: remaining_targets=0 drain_ms=… shutdown_ms=…`。runtime shutdown 本身报错也记录并进入故障退出，不能静默忽略。

SIGTERM 进程清零仍只作为进程回收对照，不代替此正常退出路径及 profile flush 的验收。

### R6：URL 组成保持语义

使用已有 `url::Url` parser 比较规范化 URL，只让 parser 处理 host、默认端口和缺省根路径等组成。不再删除整个 URL 末尾的斜杠，`/docs` 与 `/docs/`、query/fragment 值尾部斜杠差异均会保留并触发导航。

## 验证结果

- `cargo test -p dozer-app --bin dozer --features cef-browser browser_native:: --offline`：**13/13**。包含新增 URL path/query/fragment 差异、完整 owner/session/generation 的迟到事件、隐藏与后台项目的存活清单三项回归。
- `cargo test -p dozer-app --bin dozer browser_native:: --offline`：**12/12**，覆盖原 WebKit/原型兼容路径。两个直接构造 WebPool 的旧测试仅在对应默认后端编译；CEF 的绑定测试独立运行，不创建 GUI event loop。
- 以 `DOZER_CEF=1` 完成实际 Dozer debug 构建与打包；五类 helper 的 plist/可执行文件检查通过，helper 未链接 winit/build_app 入口；`codesign --verify --deep --strict` 通过。
- `git diff --check`、打包脚本 shell 语法检查通过。
- 当前工具上下文无法完成此前已确认受限的桌面启动，因此本轮没有把任何真实 GUI 交互记作通过，也没有修改用户的日常 profile 或退出其现有应用。

打包脚本另修正了当前上下文中 LaunchServices 缓存刷新返回 -10822 导致的误失败：缓存刷新是可选步骤，失败记录 note；已构建、签名的 bundle 仍正常返回。该调整不将不可启动或签名失败计为成功。

证据日志：`/private/tmp/dozer-g2-cef-regression.log`、`/private/tmp/dozer-g2-webkit-regression.log`、`/private/tmp/dozer-g2-fixed-app-build.log`、`/private/tmp/dozer-g2-fixed-app-signature.log`。临时日志不代替发布归档。

本轮新产物：

```text
/private/tmp/dozer-cef-unblock-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app
```

## 剩余人工复测

退出旧开发版后，使用新 bundle，保留当前用户真实 Keychain 路径：

1. 两个浏览器 tab 中关闭一个：Dozer 和另一页保持存活；按产品规则处理最后一个 tab，不能因此退出 Dozer。
2. 页面填未提交表单并滚动，切 Files 后返回，再切项目后返回：内容、滚动和 target/generation 保持。
3. 地址栏/find 连续输入，中文 IME 组合、复制粘贴，切终端或 wry 可信预览输入：网页不抢回焦点。
4. 项目 A 后台完成导航，切回 A 后地址/标题正确；与 B 同号 tab 的迟到事件不改写 B。
5. 测 `/docs` 与 `/docs/`、query/fragment 尾斜杠；关闭主窗口或正常菜单退出后检查零残留 target 的 shutdown_complete，再重启检查自有登录 fixture。

这些通过后才能更新人工 G2 矩阵；真实登录保持、wry 同窗、IME、正式签名和发布默认 CEF 仍遵守原计划各 gate。
