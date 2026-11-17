# T1 可行性探针：Dozer 内嵌 CEF（macOS arm64）

日期：2026-11-16  
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md)  
对应计划：[Dozer 内嵌 CEF 与 Browser Use Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md) T1  
探针代码：`spike/cef-browser-probe/`（独立 workspace，不在默认构建内）

## 最新复核（先读）

2026-11-17 普通桌面终端复测成功：在 ad-hoc 开发签名、CEF sandbox 开启、mock Keychain 条件下，HTTP 主文档与跨源 iframe 均完成 200 加载，进程内 DevTools 求值/AX/截图成功，且完成 shutdown。证据与限制见 §10。真实 Keychain、HTTPS 和完整 G1 验收仍未完成。

初轮的 HTTP crash、`-67030` 和 sandbox `exit_code=5` 是有效观测，但“全部源于无 Developer ID”的归因未被证实。当前 Chromium 源码存在 ad-hoc/无 Team ID 的处理分支，不能把一条错误日志扩大成普遍结论。以下初轮记录保留为历史证据；最新修复、当前复测限制和解除路径见 §7–§10。

## 初轮结论（历史记录）

**Gate G1 未通过，T4 起不得按“已选定后端”开工。** 真实 CEF 已经在 winit/NSApplication
里同窗初始化、挂原生 NSView child、按 `OnScheduleMessagePumpWork` 调度消息泵，并能通过进程内
DevTools 求值/取 frame 树/取 AX/截图；独立 profile 的 LocalStorage 跨进程保持。但：

1. **HTTP(S) 导航不成功**：请求发出、TCP 建连、服务器返回 200 后，renderer target 在
   **跨进程导航**时立即崩溃/重建，页面不 commit。系统日志给出
   `base/mac/process_requirement.cc:159 Unable to derive validation category ... -67030`。
   这与 Chromium 在 macOS 26+ 用 **Mach port rendezvous 校验子进程代码签名**的行为一致：
   ad-hoc 签名的 CEF helper 无法满足 ProcessRequirement，renderer 拿不到 IPC ports。
   没有 Developer ID/有效签名身份时，不能用 `file:`/`data:` 页面代替真实站点验收。
2. **CEF sandbox 不可用**：本机 ad-hoc + entitlements 下 GPU/network helper 以
   `exit_code=5` 反复退出；只能在 `--no-sandbox` 下做其余探针。按计划这是 release blocker。
3. 退出路径还有两个实现级坑（可修）：不传 `--use-mock-keychain` 时 `CefShutdown` 会触发
   teardown watchdog（机器级 keychain ACL）；`OnBeforeClose` 到进程退出约 4.8s，T4 的关闭
   顺序与用户可感知时延要按此设计。

因此本文件记录**已验证 / 失败 / 未测**，不把同窗显示、DevTools 可用或截图成功包装成
“CEF 迁移可用”。

## 1. SDK 冻结与 binding 决议

| 项 | 值 |
| --- | --- |
| CEF | `156.0.30+g6028375+chromium-156.0.8078.96`（stable，2026-11-13） |
| Chromium | `156.0.8078.96` |
| API version / hash | `15600` / `e01e9208f887490aa249d57f56761ab9c0c3f7ac`（macosarm64） |
| 最低 macOS | 13.0（framework `LC_BUILD_VERSION minos`） |
| 分发 | `cef_binary_..._macosarm64_minimal.tar.bz2`，134,874,408 B |
| SHA-1 | `6393d8a838d3b29f6b6939b970b5931dde2082aa`（与官方 index 一致） |
| SHA-256 | `731b599e78c71bf33530d65bfa18963f7d1d59902c1f381f5452188e5116b855` |
| 解压后 Framework | 340 MB（Resources 84 MB，含全部 locale） |
| binding | `cef` / `cef-dll-sys` `156.6.0+156.0.30`（[tauri-apps/cef-rs](https://github.com/tauri-apps/cef-rs)，MIT OR Apache-2.0） |
| 构建依赖 | CMake + Ninja + Xcode CLT；`cef-dll-sys` 自动下载/校验并编译上游 `libcef_dll_wrapper` |

机器可读版本锁：`scripts/cef/runtime-manifest.json`；获取/校验脚本：`scripts/cef/fetch-cef.sh`。

**binding 选择理由**：`cef-rs` 当前仍在发布（crate 版本与 CEF 版本同日对齐），暴露
`BrowserHost`、frame、request context、download、DevTools observer 等 T1/T5 需要的接口，
且使用上游 C++ wrapper 而不是自行猜测 ABI；比手写窄 C bridge 的维护成本低。探针没有发现
binding 覆盖不足——失败点是 macOS 签名/rendezvous 与容器环境，不是 API 缺口。CEF 154.0.34
（`cef 154.5.0`）也构建并跑到同一失败点，说明不是 156 的单独回归。

## 2. 已验证（可复跑）

复跑入口：

```bash
CEF_DIR="$(scripts/cef/fetch-cef.sh)"
CEF_DIR="$CEF_DIR" spike/cef-browser-probe/scripts/build-app.sh
spike/cef-browser-probe/scripts/run-probe.sh --no-sandbox
```

| 项 | 证据 | 结果 |
| --- | --- | --- |
| 真实 winit/NSApplication 内初始化 CEF | `initialize {ok:1, api_version:15600, external_message_pump:1}` | 通过 |
| 同窗原生 child view | 宿主 NSView 指针 `parent_view=…`，`BrowserHost::GetWindowHandle()` 返回另一个 NSView 指针；`RuntimeStyle(CEF_RUNTIME_STYLE_ALLOY)`；截图显示 CEF 渲染的页面（`Plain CEF page`、输入框、按钮） | 通过（仅 CEF 子视图；尚未与 iced GPU chrome/wry 同窗） |
| 消息泵 | `OnScheduleMessagePumpWork` → winit proxy → `CefDoMessageLoopWork`；空闲 12s 时浏览器进程 `%CPU 0.2`，5 个 helper 各 `0.0–0.2` | 通过；**不是固定 60Hz 忙轮询** |
| 进程内 DevTools | `Runtime.evaluate` 返回页面 title/URL/正文；`Page.getFrameTree` 返回 frameId/loaderId/securityOrigin；`Target.getTargets` 返回 page target；`Accessibility.getFullAXTree` 返回 role/name/backendDOMNodeId；`Page.captureScreenshot` 落 PNG | 通过（单 frame、about:blank/data:/file: 页面） |
| 独立磁盘 profile | 同一 profile 连续两次运行 `file://…/storage.html`，`localStorage.probe_runs` 从 `runs=1` 变 `runs=2` | 通过（仅 LocalStorage；Cookie/登录未验证） |
| 最小 `.app` 布局 | `Contents/MacOS/cef-browser-probe` + `Frameworks/Chromium Embedded Framework.framework` + `Frameworks/CEF Browser Probe Helper.app`；helper 由 CEF 以 `--type=gpu-process/utility/renderer` 启动 | 通过 |
| 可重定位 | 把 `.app` 复制到 `/tmp/CEF 探针 目录/`，并把 `.cef-sdk` 移走（运行时不再有 SDK 缓存），仍能初始化 CEF、加载 `file:` 并正常退出 | 通过（路径含空格/中文） |
| 子进程回收 | 正常退出后 `pgrep "CEF Browser Probe"` 为 0 | 通过（关闭约 4.8s 后清空） |
| 干净退出 | `--use-mock-keychain` 时退出码 0、无 teardown watchdog | 通过（但 mock keychain 不能作为生产默认） |

### 关键实测数字

- 探针 `.app`：339 MB（未压缩，含 340 MB Framework；没有裁剪 locale/许可）。
- 浏览器进程常驻 RSS ≈ 180 MB；GPU ≈ 100 MB、network ≈ 85 MB、storage ≈ 74 MB、两个 renderer
  ≈ 96/121 MB（1 个 `file:` 页面时的实测，非发布口径）。
- 空闲 CPU（12s 窗口）：主进程 0.2%，helper 0.0–0.2%。
- `OnBeforeClose` 到进程退出 ≈ 4.8s（CEF 自身 teardown）。

## 3. 失败（不通过 Gate G1 的原因）

### 3.1 HTTP(S) 导航 renderer crash（阻断 A01/A03/A04…）

复现：`PROBE_URL=http://127.0.0.1:8123/plain.html`，`--no-sandbox --use-mock-keychain`。
Network 域记录到：

1. `Page.frameStartedNavigating` → `Network.requestWillBeSent`；
2. TCP 连接成功（`TCP_CONNECT local 127.0.0.1 → 127.0.0.1:8123`）；
3. 服务器 200、`Network.responseReceived`；
4. 同一时刻 `Inspector.targetCrashed` → `Inspector.targetReloadedAfterCrash` →
   `Network.loadingFailed ERR_ABORTED`；browser 主 frame URL 一直为空、`is_loading=1`；
5. 主进程日志：`base/mac/process_requirement.cc:159 Unable to derive validation category for
   current process. Signature validation ... -67030 (errSecCSReqFailed)`。

同样的现象在 CEF **154.0.34** 上重现；`file:`、`data:`、`about:blank` 页面正常（单进程导航），
说明不是网络栈、代理或 URL 策略问题，而是**新 renderer 进程的启动/签名校验**。Chromium 在
macOS 26+ 的 Mach port rendezvous 会先用 `ProcessRequirement` 校验子进程签名再交付 IPC ports；
ad-hoc 签名无法派生有效 requirement（本机 `security find-identity -v -p codesigning` 为
0 个有效身份）。已知同类问题与处置见
[AgentMux 的 macOS 26 CEF 记录](https://github.com/agentmuxai/agentmux/blob/main/docs/cef-patches/README.md)
（其中也明确：运行时 `--disable-features=MachPortRendezvous*` 不够，因为策略在 FeatureList
之前读取；要么用有效签名，要么改 CEF 源码）。本机没有可用的 Developer ID，无法在本轮验证
“正确签名后通过”。

**这不是可以静默绕过的失败**：规格 D9 禁止回退 WebKit/外部 Chrome；用 `file:` fixture 冒充
真实站点也不成立。

### 3.2 Sandbox

`no_sandbox=0` 时 GPU/network helper 反复 `exit_code=5`（CEF 日志
`GPU process isn't usable. Goodbye.`），即便已给主 app/helper 加
`com.apple.security.cs.allow-jit / allow-unsigned-executable-memory / disable-library-validation`
并用 `--options runtime` 签名。按计划记为 **release blocker**；T9 必须用正式签名/公证环境重验。

### 3.3 退出与 keychain

不带 `--use-mock-keychain` 时，`CefShutdown` 卡住并出现
`Teardown watchdog expired; recording dump and terminating.`（退出码 2）。与
[CEF 149/macOS 26 的 OSCrypt keychain ACL 问题](https://github.com/IvanMurzak/Context-Engine/issues/437)
一致：机器级 keychain item 的 ACL 不匹配重建的二进制。**生产不能依赖 mock keychain**（会改变
Cookie/密码存储语义），需要在正式签名后验证真实 keychain 路径。

## 4. 未测 / 下一轮必须补

- iced GPU chrome + 可信 wry preview + CEF 子视图三者同窗、遮挡、焦点、tab drag、分栏、Retina
  与全局缩放（T1 只验证了 winit 窗口 + CEF）。
- 中文 IME、组合输入、系统 Edit 菜单、复制粘贴、真实键鼠注入与来源区分。
- 同源/跨源 iframe、OOPIF、open Shadow DOM、SPA。
- Cookie/登录保护页、跨进程重启、session cookie、IndexedDB；本轮只有 `file:` LocalStorage。
- HTTP(S) 真实站点与内嵌登录可用性。
- 多 tab/target 保活、popup、dialog、下载/上传、截图 full-page/element。
- 正式 Developer ID/notarization/staple 与随包资源裁剪（本轮是 ad-hoc + 完整 Framework）。

## 5. 初轮建议（历史记录；以 §7、§8 复核为准）

1. **拿到有效签名身份（Developer ID Application）**，用同一探针重跑 sandbox + HTTP + 沙箱
   helper；确认 `process_requirement` 消失、renderer 不再 crash。若有效签名仍失败，
   再评估“per-type helper app”布局或 CEF 源码补丁；后者是安全边界变更，必须由用户显式裁决，
   不能悄悄发布。
2. 在签名问题解决前，不同步推进 T4（CEF 手动浏览替换）和 T5（自动化）的生产代码；可以并行做
   T2 的**纯契约/fixture**工作，但不得把 CEF 能力写进默认依赖或对外宣告。
3. T9 提前把 `--use-mock-keychain`、sandbox、helper 布局、teardown 顺序列为发布前必测项；
   本轮已经证明 ad-hoc 签名不足以代表正式包。

## 6. 探针文件与坑位记录

- `spike/cef-browser-probe/src/main.rs`：winit + CEF 同窗、外部消息泵、DevTools、profile 路径。
- `spike/cef-browser-probe/scripts/{build-app.sh,run-probe.sh}`：最小 `.app`、ad-hoc/自定义身份签名、
  回环 fixture 起停与 JSONL 汇总。
- `spike/cef-browser-probe/fixtures/`：主站、跨源 frame、LocalStorage。
- 实现坑（已在代码注释写明）：CEF 初始化前必须先从原始 argv 判断 `--type=` 再装 framework；
  `CreateBrowser` 后必须由宿主保活 `Client`；**绝不能在持有状态锁时调用
  `ExecuteDevToolsMethod`**（结果回调可能同步重入导致自锁）；CEF 的 `cache_path` 必须是
  `root_cache_path` 的字符串后代（`/tmp` 需 canonicalize）；`OnScheduleMessagePumpWork`
  必须转成事件环唤醒，并在心跳/退出等状态更新后**重算最早截止时间**（否则 `WaitUntil`
  停在旧时间点，表现为 CEF 任务延迟数秒才执行）。


## 7. 阻塞解除复核与下一轮执行路径

### 7.1 已落地的修复

1. `src/main.rs`：原始 argv → helper `Sandbox::initialize` → 加载 CEF Framework → `CefExecuteProcess`。按 [CEF sandbox setup](https://chromiumembedded.github.io/cef/sandbox_setup) 与[上游 helper 入口](https://github.com/chromiumembedded/cef/blob/master/tests/cefsimple/process_helper_mac.cc) 的顺序执行，context 保活至 helper 退出。传给 CEF 的空 `windows_sandbox_info` 不是 macOS sandbox 初始化的替代品。
2. Framework 装载失败立即退出；移除只为判断 helper 而创建的 CEF CommandLine 引用，避免把不必要的 CEF 引用持有到 Framework 卸载之后。helper 显式先卸载 Framework，再释放 sandbox context。
3. `build-app.sh`：先签内部 dylib，再签 Framework/helper/app，并执行静态完整性校验。真实身份签名时不再混入未重签的 linker ad-hoc dylib。
4. `run-probe.sh`：mock Keychain 改为显式选项；每次生成独立输出，不删除旧日志；校验 HTTP 主文档加载，不再以进程退出 0 当导航通过；恢复进程失败退出码，检查 fixture 服务是否成功占用端口。
5. `check-signing.sh`：只读列出当前执行上下文的可用身份、bundle 校验和各 Mach-O 签名；不创建证书、导入私钥、改变信任或 Keychain ACL。
6. 新增 `shutdown_drain_start / shutdown_start / shutdown_complete` 时间点，把原先约 4.8 秒总时延拆成 drain 与 CefShutdown，未实测前不把总耗时全部算作 CEF 内部 teardown。

### 7.2 本次实际验证结果

- 本地已校验 SDK 156.0.30 与 cef-rs 156.6.0，修复后的独立探针构建成功；bundle 约 339 MB。
- `codesign --verify --deep --strict` 对修复后 bundle 通过；这是磁盘签名完整性，不是 ProcessRequirement 运行时验收。
- runner 的 HTTP 判定逻辑已用 initialize-only/主文档 load_end 两种输入验证；前者失败，后者通过。
- 当前工具执行上下文的 `security find-identity` 返回 0 个有效身份，不能据此推断用户其他签名环境也没有证书。
- 开启 sandbox、显式 mock Keychain 的 HTTP 复测，在 `_RegisterApplication → NSMenuBarPresentationInstance` 的 AppKit 应用注册阶段 SIGABRT，**尚未进入 CEF initialize，也未创建 report.jsonl**。本次无法验证 helper 修复是否解除原 HTTP/sandbox 故障，不能把它记作原 renderer crash-loop 再次复现。
- 该次证据：`/private/tmp/dozer-cef-unblock-sandbox-http.console.log`，输出目录 `/private/tmp/dozer-cef-unblock-sandbox-http`；对应 crash report `cef-browser-probe-2026-11-16-170951.ips`。临时证据路径不是跨机器长期产物。

因此 Gate G1 **仍未通过**，但“sandbox 只是缺付费开发者账户”的初轮推断需要撤回，先修 helper bootstrap，再隔离签名环境复测。

### 7.3 正常桌面终端的最小复测矩阵

从 Dozer 仓库根执行（不改系统设置）：

```bash
# A：修复后的 helper，sandbox 开启，mock Keychain 只隔离启动/HTTP 问题。
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain

# B：仅在 A 失败时做 sandbox 关闭对照，不能计作正式通过。
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --no-sandbox --mock-keychain

# C：启动/导航稳定后检查真实 Keychain；不用 mock，不清已有 Keychain 项。
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh
```

每项记录主文档 URL/状态、renderer/GPU/network 生命周期、helper 预初始化日志、签名身份、shutdown 三个时间点。A/B 对照才能区分 sandbox 初始化残留与 HTTP 导航问题；A/C 对照用于判断真实 Keychain 的影响。只有 HTTP 200 而没有主文档 commit/load_end 仍然失败。

若修复后仍有 ProcessRequirement 相关失败，先收集崩溃栈、完整签名验证与 helper layout，再用**同一构建、同一机器、同一 fixture**的有效 Apple 签名身份做对照。开发可试已具备的 Apple Development，正式分发用 Developer ID Application；当前尚未证明某一种身份一定解决故障。不为跑探针创建不受信证书、改系统信任或关闭 rendezvous/site isolation。

Keychain 先使用稳定 bundle ID/签名身份验证真实加密路径；必要时在独立 macOS 测试用户中复现，区分旧 Keychain ACL 与退出生命周期。不能删除用户既有 Safe Storage 项、把 mock/basic 存储作为生产默认，或把清空 profile 当作 Keychain 修复。

参考：[CEF Code Signing](https://chromiumembedded.github.io/cef/code_signing.html)、[Chromium ProcessRequirement 源码](https://github.com/chromium/chromium/blob/main/base/mac/process_requirement.cc)。主分支源码用于说明存在开发签名分支，具体异常仍应核对所钉 Chromium revision 与 crash stack。

### 7.4 解除 G1 的条件

修复后真实 HTTP(S) 完成导航、sandbox 开启且 helper 正常、真实 Keychain 路径可用并有界退出；随后补齐本报告 §4 的 iced/wry/CEF 同窗、IME 与跨源 frame 验收。仅换签名、加开关或重测 file/data 成功都不能直接宣布 G1 通过。


## 8. 2026-11-17：独立 helper 与完整角色布局

继续复核已确认：初轮只有一个通用 Helper.app，并复制整个 winit GUI 二进制作为 helper；这与所钉 SDK `cmake/cef_variables.cmake` 的 `CEF_HELPER_APP_SUFFIXES` 及 [CEF 示例构建](https://github.com/chromiumembedded/cef/blob/master/tests/cefsimple/CMakeLists.txt.in) 不一致。上游示例生成 Generic、Alerts、GPU、Plugin、Renderer 五类 sibling bundles。它是需要修复的集成差异，**尚不能证明它就是初轮 HTTP crash 的唯一原因**。

### 本轮修复

- 新增 `src/helper.rs` 与独立 bin `cef-browser-probe-helper`：只执行 sandbox → Framework → API hash → ExecuteProcess → 卸载；没有 winit/GUI 初始化，错误 subprocess 返回值不会被伪装成 0。
- 构建全部五类 helper，每类有匹配的 CFBundleExecutable/名称及唯一 bundle ID，保留基础 helper 供 browser_subprocess_path 使用。
- helper entitlements 按角色区分：Renderer/GPU 只开 allow-jit；Generic/Alerts/Plugin 为空。不再给所有 helper 无差别加 App Sandbox inherit、unsigned-executable-memory 或 disable-library-validation。[CEF 签名参考](https://chromiumembedded.github.io/cef/code_signing.html)
- 主 app/helper 的最低 macOS 调整为 SDK 实测的 13.0，避免 Info.plist 宣称 12.0。
- 新增 `scripts/check-bundle.py`，构建后和运行前验证实际文件/角色/签名/权限，并用 nm 检查 helper 未链接 winit。
- runner 增加显式 `--launch-services`，将独立输出目录、URL、profile、退出时间等通过 `open --env` 传给应用，保存进程 stdout/stderr；没有通过其他终端发送命令、修改系统信任或创建签名身份。

### 已通过与仍未通过

- 两个二进制编译成功；五类 helper 布局、独立入口、角色 entitlements、最低系统版本、nested signatures 验证通过。
- 独立 helper 无 --type 启动返回 64，明确拒绝把 helper 当 GUI 入口，没有触发 GUI 初始化。
- 用临时布局移除 GPU helper，bundle preflight 正确失败，不会继续启动并错误宣告通过。
- 在当前受限执行上下文使用 LaunchServices 启动返回 `-10827 / kLSNoExecutableErr`；磁盘检查确认主 executable 存在、X_OK 为 true，签名检查通过。未产生 CEF report。不能把这个 launcher 错误当作修复后的 renderer/sandbox 失败，具体环境原因尚未证明。
- Computer Use 查询 `com.byteboy.dozer.cef-probe` 返回 app_not_found，确认没有可供 UI 验证的探针进程；没有把不存在的窗口记作验证成功。
- 证据：`/private/tmp/dozer-cef-roles-build.log`、`/private/tmp/dozer-cef-roles-launch-services.console.log` 和目录 `/private/tmp/dozer-cef-roles-launch-services`。这些是当前机器临时路径。

### 下一步（唯一需要的新运行证据）

在正常 macOS 桌面 Terminal、Dozer 仓库根运行已构建的新探针：

```bash
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain
```

该命令保持 CEF sandbox 开启；mock Keychain 只隔离启动/HTTP 因素，不能计为登录持久化或完整 G1 通过。若普通 Terminal 也出现启动注册问题，可独立对照 `--launch-services` 并保留各自目录。观察 helper bootstrap 日志、真实主文档 load_end、renderer crash 与三个 shutdown 时间点。

确认修复后 HTTP/sandbox 的实际结果后，再决定是否做有效 Apple Development/Developer ID 同构建签名对照，以及真实 Keychain 测试。**G1 仍未通过；Digger 和 Dozer 正式浏览器后端均未被替换。**


## 9. 2026-11-17：普通 Terminal 复测定位到 Library Validation

### 新证据与已确认的失败点

用户执行修复后的 sandbox-on + mock Keychain 命令，输出目录为 `/private/tmp/dozer-cef-probe.yHWNkc`。这次运行已经进入 CEF initialize，报告 `sandbox=true` 并创建 browser，但主文档没有完成加载。helper stderr 明确显示：

```text
sandbox.rs: Sandbox::new / dlopen(libcef_sandbox.dylib)
code signature ... not valid for use in process:
mapping process and mapped file (non-platform) have different Team IDs
```

helper 在 sandbox 动态库加载时就 panic，尚未执行 sandbox initialize；GPU/network 重启后主进程报 `GPU process isn't usable`，导航 `ERR_ABORTED`。因此这一轮首先应修复 **ad-hoc + Hardened Runtime 的库校验配置不兼容**，而不是用末尾 HTTP 通用错误或更晚的 `process_requirement -67030` 替代早期失败原因。

先前构建器在无 Apple 身份的 ad-hoc 模式下仍对 helper 加 `--options runtime`，去掉泛化的 disable-library-validation entitlement 后暴露了这个配置遗漏。静态 `codesign --verify` 可通过，不能证明运行时 dylib 映射一定通过。

### 修复与对照

- `build-app.sh` 区分两种签名：`adhoc-development` 明确使用 `--options 0`；`signed-hardened` 在有效身份下保留 Hardened Runtime，要求全部进程/Framework/dylib 的 Team ID 一致。
- 未关闭 CEF sandbox、站点隔离或 Mach-port 校验，也未给 helper 加回 disable-library-validation。开发模式不作为正式签名/公证或完整 G1 的替代。
- 主程序探针 entitlement 收窄为空；GPU/Renderer 仍仅 allow-jit，其他 helpers 为空。
- `check-bundle.py` 新增签名模式、runtime flags 与 Team ID 一致性检查，阻止再次产出 ad-hoc + runtime 混合的 helper。
- helper 增加 `--probe-load-sandbox-library`，只做 dyld 加载，不启动 CEF 或初始化 sandbox/GUI。新增 `scripts/test-library-loading.py` 复现同一动态库/二进制下的正负对照。

**实际通过的对照：**新开发签名 helper 加载 bundled `libcef_sandbox.dylib` 返回 0；仅把临时副本重新签为 ad-hoc + Hardened Runtime 后，复现 `different Team IDs` 并失败。该对照没有改证书、系统信任、Keychain ACL 或正式 bundle。证据汇总 `/private/tmp/dozer-cef-library-validation-control.json`，构建日志 `/private/tmp/dozer-cef-teamid-fix-build.log`。

重新构建的 bundle 已通过签名模式/角色/Team ID/静态签名检查。完整 HTTP 运行在当前工具上下文仍于 CEF report 创建前退出 134（目录 `/private/tmp/dozer-cef-teamid-fix-http`），因此 **HTTP 导航成功、实际 sandbox initialize、真实 Keychain 和 G1 仍待普通 Terminal 复测**。

新 bundle 已在原 `dist/CEF Browser Probe.app` 路径就位；普通 Terminal 重跑原命令即可：

```bash
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain
```

可独立复跑库加载对照（不需要 GUI）：

```bash
python3 spike/cef-browser-probe/scripts/test-library-loading.py \
  "spike/cef-browser-probe/dist/CEF Browser Probe.app"
```

官方机制参考：[Apple Library Validation](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.disable-library-validation)。它要求非系统库满足签名身份条件；本轮因果判断来自真实 dyld 错误与同二进制正负对照，不只是依据文档推测。


## 9.5 Dozer 应用内复测（2026-11-17，后续补充）

在真实 Dozer（iced/winit 宿主）中启用 `--features cef-browser` 后，首页 CEF 浏览器加载了真实
站点 `https://byteboy.ai` 与本地 fixture，标题/正文/DevTools 截图、面板几何、sandbox helper 与
SIGTERM 退出均通过；详情与仍未人工验收的项见
[T4/G2 记录](2026-11-17-dozer-cef-t4-g2.md)。**G1 仍缺 wry 同窗、IME/焦点人工回归与登录持久化**。

## 10. HTTP 与 sandbox 开启复测成功（2026-11-17）

用户在普通桌面终端重跑 `PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain` 后提供了可见页面截图；同时核对本机输出 `/private/tmp/dozer-cef-probe.dA1h4X/`：

- `initialize` 记录 `sandbox: true`；stderr 记录 utility、GPU、renderer 均在 Framework 加载前完成 sandbox 初始化。
- 主文档 `http://127.0.0.1:8123/main.html` 与跨源 iframe `http://127.0.0.1:8124/cross.html` 均有 `load_end`，HTTP 状态均为 200。
- `Runtime.evaluate`、`Page.getFrameTree`、`Target.getTargets`、`Accessibility.getFullAXTree`、`Page.captureScreenshot` 均收到成功结果；截图文件存在。
- 本轮无 `render_process_terminated` 事件，无 `different Team IDs`，无 watchdog；存在 `shutdown_complete`。shutdown drain 到调用 shutdown 为 4176 ms；调用 shutdown 到完成为 49 ms；`before_close` 到完成为 35 ms。退出的大部分等待发生在预先 drain 阶段，不能全部归因于 `CefShutdown`。
- stderr 仍出现一次 `process_requirement.cc -67030`，但本轮页面完整加载并持续存活至定时退出。该日志本身不再作为导航失败的判据。

**结论：**本开发签名构建的 HTTP 导航与 sandbox helper 启动阻塞已解除，无需先获得付费开发者身份才能跑通这条开发路径。该轮使用 mock Keychain，且仅验证 localhost HTTP；不能代替真实 Keychain/登录跨重启保持、外网 HTTPS、有效身份 Hardened Runtime 发布验证，也不能把跨源 iframe 渲染当成跨源/OOPIF 操作验收。iced/wry/CEF 同窗与 IME 等原有 G1 项仍待完成，G1 保持未通过。

下一轮先使用默认真实 Keychain，保留独立日志：

```bash
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh
```

本轮证据存于临时目录，尚未归档为持久 CI/发布产物。Dozer 正式浏览器与 Digger 后端均未切换。


## 11. 真实 Keychain 轮次的关闭原因复核（2026-11-17）

用户按上一轮默认真实 Keychain 命令运行，报告“提交初始值时崩溃”。核对最新输出 `/private/tmp/dozer-cef-probe.8yoUWb/`，本轮存在 `exit.reason=PROBE_EXIT_AFTER_MS`，随后 `shutdown_complete`；没有对应时段新 CEF 崩溃报告，也没有 renderer 终止事件或 watchdog。主文档在启动约 5.5 秒后加载完成，8 秒截止只留约 2.5 秒交互时间。因此现有证据支持定时退出，尚无证据支持表单提交触发崩溃。

该轮 sandbox 开启，主文档与跨源 iframe 均完成 HTTP 200 加载。退出 drain 为 4190 ms，shutdown 为 50 ms；真实 Keychain 路径在本轮没有复现初轮 teardown watchdog，但尚未验证登录状态跨重启保持。

运行器新增 `--manual`，显式覆盖自动退出变量为空（现有二进制将其解析为无截止时间），无需重新构建；启动时明确打印手动或定时模式。人工提交/输入验收改用：

```bash
bash spike/cef-browser-probe/scripts/run-probe.sh --manual
```

窗口由用户关闭后再汇总报告。若手动模式仍异常关闭，以该轮退出码、新 report 与 crash report 继续定位；不把定时关闭当作已验证的交互成功，也不把本轮退出成功扩大成持久登录通过。


### 11.1 手动交互复测确认

用户改用上述手动模式后确认“没问题了”。据此记录：真实 Keychain、sandbox 开启的手动模式下，用户反馈输入/提交交互正常，未再出现此前所述关闭现象。该结果与上一轮日志所示的定时退出一致。本项为用户人工确认，尚不代表登录状态跨重启保持、HTTPS、跨源/OOPIF 操作或完整 G1 通过。
