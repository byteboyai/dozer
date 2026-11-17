# CEF Browser Probe（T1 一次性技术探针）

证明 Dozer 依赖的几条硬约束在真实 CEF 上成立或明确失败：

- winit 事件环 + NSApplication 里同窗挂 CEF 原生 NSView child；
- `ExternalMessagePump`：CEF 只通过 `OnScheduleMessagePumpWork` 唤醒，winit 按最早截止时间
  调 `CefDoMessageLoopWork`，不忙轮询；
- 独立磁盘 profile（`cache_path`/`root_cache_path`/`persist_session_cookies`）；
- 进程内 DevTools（`ExecuteDevToolsMethod` + `AddDevToolsMessageObserver`），不开放远程端口；
- `.app` 的 Framework、五类 typed helpers、独立 subprocess 入口与分角色签名。

它**不是**生产实现：没有 tab/target 生命周期、没有 BrowserHost 契约、没有 MCP 接线。

## 构建与运行

当前 bundle 已包含 helper sandbox 初始化修复；需要在普通 macOS 桌面终端验证。SDK 获取、构建依赖和签名身份按本机环境设置，构建工具需要 CMake/Ninja。

```bash
# 从 Dozer 仓库根执行；CEF_DIR 为本地已校验的 SDK 目录。
CEF_DIR="$PWD/.cef-sdk/cef/156.0.30/cef_macos_aarch64" \
  spike/cef-browser-probe/scripts/build-app.sh

# 只读检查签名，不创建/导入证书、不改变 Keychain ACL。
bash spike/cef-browser-probe/scripts/check-signing.sh

# 1. sandbox 开启，mock Keychain：先隔离启动/HTTP 导航问题。
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --mock-keychain

# 2. 仅作对照：关闭 sandbox，仍用 mock Keychain，不能计作 G1 通过。
PROBE_EXIT_AFTER_MS=8000 bash spike/cef-browser-probe/scripts/run-probe.sh --no-sandbox --mock-keychain

# 3. 手动交互使用真实 Keychain；关闭窗口后才结束并汇总报告。
bash spike/cef-browser-probe/scripts/run-probe.sh --manual
```

`--manual` 禁用自动退出，即使 shell 中已有 `PROBE_EXIT_AFTER_MS` 也会覆盖。用于输入、提交、IME 等人工验收。默认模式在窗口创建后 15 秒自动退出；显式 8000 为 8 秒，包含页面加载时间，不能把窗口自动关闭判定为提交崩溃。

可选 `--launch-services` 通过 `open` 启动，并为应用显式设置探针环境；直接启动和 LaunchServices 的失败应分别记录，不能互相当作引擎结果。

运行器自动创建不重复的输出目录，不删除旧报告；打印 JSONL、CEF 日志与 fixture server 日志位置。它会检查目标 HTTP 主文档的 `load_end`，CEF 初始化或进程退出成功不等于导航成功。8123/8124 必须空闲，CEF 额外开关通过 `-- <CEF args...>` 传入。

签名模式明确区分：默认 `CODESIGN_IDENTITY=-` 为 `adhoc-development`，不启用 macOS Hardened Runtime；CEF sandbox 仍保持开启。提供有效 Apple 签名身份时为 `signed-hardened`，保留 Hardened Runtime，并校验所有代码的 Team ID 一致。本地开发模式不能代替 release 验收。

可单独验证 dyld，不启动 GUI/CEF：

```bash
python3 spike/cef-browser-probe/scripts/test-library-loading.py \
  "spike/cef-browser-probe/dist/CEF Browser Probe.app"
```

该测试正向验证当前 helper 可加载 sandbox dylib，再对临时副本构造 ad-hoc + runtime 的负向对照；不能把它当成 sandbox/HTTP 已通过。

需要使用固定 profile 复测时设置 `PROBE_PROFILE_DIR`，每次输出目录仍保持独立。签名对照使用 `build-app.sh` 已支持的 `CODESIGN_IDENTITY`（可选 `CODESIGN_KEYCHAIN`）；同一身份签主程序、helper、Framework 和其内部 dylib。可用 Apple Development 身份用于开发对照，正式分发验证用 Developer ID Application；自签证书不等同于 Apple 身份，不保证通过 Chromium 验证。

## 初轮运行结果（2026-11-16；helper 初始化修复前）

- `about:blank` / `data:` / `file:`：initialize、原生 child view、外部消息泵、DevTools
  （Runtime.evaluate / Page.getFrameTree / Target.getTargets / Accessibility.getFullAXTree /
  Page.captureScreenshot）、LocalStorage 跨进程保持、可重定位 `.app` 均通过。
- **HTTP(S)：renderer 在跨进程导航时 crash-loop，页面不 commit**。系统日志
  `process_requirement.cc -67030`；ad-hoc 签名无法通过 macOS 26+ 的 Mach-port rendezvous
  校验的关联推断尚未完成签名对照；不能仅凭该日志认定所有 ad-hoc 签名均不可用。Gate G1 未通过，详见
  `docs/superpowers/reviews/2026-11-16-dozer-cef-feasibility.md`。
- `--no-sandbox` 是本机跑通其余探针的前提；sandbox 下 GPU/network helper
  `exit_code=5`，记 release blocker。
- 初轮使用 `--use-mock-keychain` 可避免观察到的退出 watchdog；Keychain ACL 因果仍需对照。修复后的运行器默认不加此开关，显式 `--mock-keychain` 仅用于诊断。

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `PROBE_URL` | 首个导航地址 |
| `PROBE_PROFILE_DIR`（运行器）/ `PROBE_PROFILE`（二进制） | 磁盘 profile 根（测试用临时目录，不指向用户 Chrome） |
| `PROBE_REPORT` | JSONL 事件/DevTools 结果 |
| `PROBE_SCREENSHOT_DIR` | `Page.captureScreenshot` 的 PNG 落点 |
| `PROBE_EXIT_AFTER_MS` | 从窗口创建计时的自动退出毫秒数；运行器默认 15000，`--manual` 禁用 |
| `PROBE_JS` | `Runtime.evaluate` 表达式（默认输出 title/URL/Cookie/LocalStorage/正文摘要） |
| `PROBE_HELPER_PATH` | 显式 helper 可执行路径（避免依赖 bundle 命名推导） |
| `PROBE_NO_SANDBOX` | 置位时 `no_sandbox=1` |
| `PROBE_LOG_FILE` | CEF 自身日志 |

## 已知边界

- 只做 macOS arm64；Intel/Windows/Linux 不在本期。
- 只有一个 browser/target；tab 切换、popup、下载、dialog、输入法、真实键鼠与渲染栈共存
  属于 T4/T5 的验收，不在这里冒充。
- helper 已使用独立 `cef-browser-probe-helper` 二进制，不链接 winit；打包为 Generic/Alerts/GPU/Plugin/Renderer 五个 sibling bundles。
- `check-bundle.py` 检查实际 helper 布局、最小 macOS、无 winit 符号、分角色 entitlements 与签名；它不证明 HTTP 或 sandbox 已运行通过。
- 主程序仍是一次性 winit 探针，不是 Dozer 生产 CEF 适配器。


## T4 审核修复（2026-11-17）

探针现使用 `scripts/validate-report.py` 做完整验收：要求初始化、主文档 HTTP 加载、7 个 CDP 方法成功、截图文件及 `remaining_targets=0` 的正常退出。CDP error、脚本异常、fatal、关闭失败或进程非零均使验收失败。原先仅“HTTP 200 + 进程退出”的报告不再足够。回归测试：

```bash
python3 spike/cef-browser-probe/scripts/test-validate-report.py
```

探针会在等待 CEF 关闭前释放 winit 窗口层级；平台关闭超时需要宿主记录错误并退出进程。Bytehost runtime 的配套修复位于 `scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch`。当前会话不能写相邻 Bytehost，因此该仓库尚未被直接修改；补丁已在独立源码副本应用、编译和测试，不是产品 path patch 或第二份生产 runtime。

在有权写入 Bytehost 的终端，从 Dozer 根目录应用：

```bash
git -C ../bytehost apply --check "$PWD/scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch"
git -C ../bytehost apply "$PWD/scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch"
```

补丁包含完整 TargetIdentity 校验、单 target 强制限制、按 Browser identifier 归属事件、所有 frame 导航/重定向的策略回调、阻止未受管 popup，以及关闭超时失败路径。多 target 与 popup 功能仍待后续实现；当前明确拒绝而非错误归属。

应用后重新构建探针，再在普通桌面 Terminal 运行 `bash spike/cef-browser-probe/scripts/run-probe.sh --manual`。本次工具上下文的窗口启动仍在 AppKit `_RegisterApplication` 阶段中止，未进入 CEF，不能据此宣告真实引擎复测成功或 G1 通过。
