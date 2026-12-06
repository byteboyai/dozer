# Dozer CEF 随包 Release 验证（P5）

日期：2026-12-05。计划：`docs/superpowers/plans/2026-12-05-cef-p5-release-packaging.md`（Task 1、2、3、5、6；**Task 4 未做**）。更新流程：`docs/cef-update-process.md`。

## 口径与环境

- 构建 commit：`9a470d8d`（两份包同一 HEAD，构建时工作树干净；之后只新增脚本/文档，不影响二进制）。版本 0.5.382。
- CEF 包：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 CEF_DIR=… CARGO_TARGET_DIR=/private/tmp/dozer-p5-cef-target scripts/build-macos-app.sh release`，耗时 382 s。
- WebKit 对照包：同一命令、不设 `DOZER_CEF`，`CARGO_TARGET_DIR=/private/tmp/dozer-p5-webkit-target`，耗时 323 s。两包 `Info.plist` 版本均为 0.5.382；CEF 包含 `Frameworks/` 与 `CEF target created` 字符串，WebKit 包没有。
- 机器：macOS（Darwin 27.2，arm64，16 核），测量时同机还运行着用户自己的已安装 Dozer 与其他应用（见下方 WebKit 一侧的归因限制）。
- 所有真机运行：隔离 `DOZER_STATE_DIR` + 临时 `HOME`，loopback fixture，全机 GUI 锁，AppKit 优雅退出。
- **Keychain 口径：CEF 一侧的 GUI 以 `--use-mock-keychain`（mock password store）启动**（`DOZER_MEASURE_APP_ARGS` 可覆盖，结果 JSON 记录 `app_args`/`keychain`）。资源数据（体积、内存、CPU、启动耗时）不受影响，但**本报告任何与 Cookie/登录持久化有关的结论都不是真实 Keychain 验证**；WebKit 一侧不带该参数（WebKit 不识别 Chromium 开关）。
- 第一轮（`run-*-1`）采集时 JSON 尚不记录 `app_args`，因用户机器上出现过钥匙串弹窗，按协调者要求整轮丢弃，不进入下表；表中数据是之后带 `app_args` 记录的 3 轮（run 2–4）的中位数。本报告无法确认弹窗的具体来源（第一轮脚本同样带了 `--use-mock-keychain`）。
- 原始 JSON 在 `/private/tmp/dozer-p5-evidence/`（`run-{cef,webkit}-N.json`、`agg-*.json`、`verify-bundle.log`、`reloc-*.json`），不提交。

## Task 1：fetch-cef 失败路径（通过）

`python3 -m unittest scripts/tests/test_cef_fetch.py -v`：8/8 通过（sha256 不符、缓存损坏重下、半下载被拒、缺远端归档、错误平台 manifest、缺 arm64 归档项、api hash 不符、正常路径）。`fetch-cef.sh` 新增 `CEF_MANIFEST/CEF_CACHE_DIR/CEF_BASE_URL/CEF_FETCH_ATTEMPTS/CEF_CURL_RETRY` 覆盖、平台检查、api hash 对照 `include/cef_api_versions.h`、被拒归档挪走。对真实缓存跑 `fetch-cef.sh` 仍通过。说明：测试与实现同一提交写成，未单独演示「先红」；第一个提交里有一个漏空格的笔误（`--retry` 参数），由紧随的修复提交纠正。commits：`1139901e`、`d446f482`。

## Task 2：bundle 内容与签名（真实包通过，含 self-test）

`scripts/cef/verify-bundle.sh "<CEF 包>"`：45 项 ok，0 失败，退出码 0。`--self-test` 对注入的缺陷（SDK headers 目录、主二进制里的 SDK 缓存路径、重复 Framework、缺 GPU helper）逐项抓到，干净包通过。

发现与取舍：
- 原始字节扫描（`strings -` 与 `grep -a`）显示 `dozer` 里有开发机绝对路径，全部归为非运行时：cargo registry/rustc 的 panic 位置串、`<workspace>/crates/*/{src,assets}`（dev 源码树资源回退与 panic 位置）、build 脚本 `OUT_DIR`、以及链接器调试映射（N_OSO）残留的 `<target>/release/{deps,build}/` 路径。白名单与理由写在脚本里。**SDK 缓存布局（`Library/Caches/dozer/cef-sdk`、`cef-sdk/<ver>`、`~/.local/share/cef`、`~/.cache/cef`）零命中。**
- 建议（未实施，涉及 cargo profile）：release 构建对二进制 strip，可去掉符号表里的构建目录路径（脚本打印 info 行提示）。
- 许可：`Contents/Resources/CEF-CREDITS.html` 已随包，非空且含 Chromium，无需补装配。
- helper 的 entitlements 与角色相符：GPU/Renderer 有 `allow-jit`，Generic/Alerts/Plugin 无（与 `build-macos-app.sh` 实际规则一致；计划里「Plugin 用 jit」与脚本不符，以脚本为准）。

签名状态（`codesign -dv --verbose=4` 逐字）：

```
Identifier=com.byteboy.dozer
Format=app bundle with Mach-O thin (arm64)
CodeDirectory v=20400 size=89898 flags=0x2(adhoc) hashes=2803+3 location=embedded
Signature=adhoc
Info.plist entries=12
TeamIdentifier=not set
Sealed Resources version=2 rules=13 files=381
```

结论：**ad-hoc，无 Team ID，无时间戳，不可公证（A18 裁决：Developer ID/公证永久阻塞）**；脚本末尾打印 `NOT NOTARIZABLE`。commit：`bae4c507`。

## Task 3：重定位与离线启动（A08）

`scripts/cef/run-relocation-check.sh`，包被 `ditto` 到 `/private/tmp/dozer 重定位测试/Dozer AI Coder.app`（空格 + 中文），`CEF_PATH/CEF_DIR` 置空，临时 `HOME`。

正常包（`--mode sample`）：11/11 通过——CEF target 创建；fixture 页导航并读回；`browser_v2_targets` 返回 target；helper 进程均来自重定位后的包；整个运行期 lsof 1 Hz 采样无非 loopback 连接；无任何进程打开 SDK 缓存路径下的文件；优雅退出；退出后无 GUI/helper 残留（会话 daemon 按设计仍在，由 harness 清理）。

**离线方式（如实说明）：降级为 lsof 采样，不是被强制的断网。** 先尝试了计划的首选方案 `sandbox-exec`：profile 对普通进程有效（对照实验通过：直连外网被拒、经本机 loopback HTTP 代理 `127.0.0.1:7897` 的外网也被拒——本机外网走该代理，所以 profile 只放行 fixture 端口而不是整个 loopback；SDK 缓存目录读取被拒；fixture 端口可达），但在其下启动 CEF 失败：helper 进程不出现（多次尝试：多数没有任何 helper 进程；有一次探测看到过 helper 进程，但 MCP 始终无法就绪），`browser_v2` 报 `provider_unavailable`。判断为 CEF helper 自带 seatbelt 与外层 sandbox-exec 冲突，但**根因未隔离证实**。脚本自动探测并降级，报告模式写入 JSON。结果不能说成强隔离。

「不依赖 SDK/外部 Chrome/Node/Python」的证据：临时 HOME 下无 SDK 缓存；`CEF_PATH/CEF_DIR` 为空；无进程打开 SDK 缓存文件；`verify-bundle.sh` 的 SDK 缓存路径零命中；运行期使用包内 Framework 与 helper。外部 Chrome/Node 未被调用的证据是间接的（运行成功且仅有包内 helper 进程），未做 syscall 级追踪。

缺 Framework（`--break-framework`）：**FAIL（缺陷）**。删掉 Framework 后 GUI 进程以 SIGABRT 崩溃（rc=-6）。日志里的 panic 来自 `cef-156.6.0/src/library_loader.rs:20`（`LibraryLoader::new` 对不存在的路径 `canonicalize().unwrap()`），不是面板里的可读「不可用」状态。P1 Task 3 的不可用 UI 尚未落地，计划只要求不崩溃——目前崩溃。修复需改 Rust：调用 `LibraryLoader::new` 前先判断 Framework 路径存在并返回 `ProviderUnavailable`（调用点在 bytehost-browser-cef/`cef.rs` 一侧，我没有改）。commit：`25c92e56`、`e9cdd672`。

## Task 5：资源对照（A10 / T0）

方法见 `scripts/cef/measure-resources.py` 头注释。`--self-check` 8/8 通过。每包 3 轮取中位数（min–max 见 JSON）。1 tab 与 5 tab 各：稳定 30 s 后窗口 15 s，CPU 为累计 CPU 秒差分。

| 项 | CEF | WebKit（同 HEAD） | 差 |
|---|---|---|---|
| 安装体积（.app） | 447.6 MB | 98.8 MB | +348.8 MB（4.5×） |
| 压缩体积（`ditto -c -k`） | 186.8 MB | 38.3 MB | +148.5 MB（4.9×） |
| 其中 CEF（Frameworks 目录） | 342.6 MB（占包 76.5%） | 0 | |
| 冷启动到首页内容（含 MCP 就绪） | 1919 ms | 2029 ms | 相当 |
| 暖启动（同状态立即二次） | 867 ms | 1037 ms | 相当 |
| 1 tab：GUI+引擎进程数 / RSS 合计 | 6 / 711.6 MB | 4 / 229.9 MB | +482 MB |
| 5 tab：进程数 / RSS 合计 | 10 / 1210.1 MB | 8 / 485.4 MB | +725 MB |
| 空闲 CPU（1 tab / 5 tab） | 1.4% / 2.6% | **见下，WebKit 侧不可靠** | |
| 退出耗时（AppKit terminate→进程消失） | 387 ms | 250 ms | |
| 退出后残留（GUI/helper） | 无 | 无 | |
| 登录后状态目录增量（隔离 state） | 0.29 → 14.4 MB | 0.29 → 0.29 MB（WebKit 数据不在隔离 HOME 内，未捕获） | |
| 打包耗时（release） | 382 s | 323 s | +59 s |
| daemon（dozerd+PTY）RSS | 21.4 MB | 21.2 MB | 相当 |

要点与限制：
- 规格里「约 300 MB」量级：实测 Framework 342.6 MB、安装体积净增约 349 MB，压缩后净增约 149 MB——比 300 MB 稍大，压缩后约一半。
- RSS 是各进程 RSS 简单相加，会重复计入共享页，偏高；CEF 与 WebKit 同口径，比值可参考，绝对值不要当真实占用。
- 冷启动是新状态目录，但 OS 文件缓存无法清空（无 root），所以不是真冷盘；启动耗时含 MCP 会话建立（两边相同）。
- **WebKit 侧归因不可靠**：WebKit 的 XPC 服务既不是子进程，macOS 的 responsible pid 也指向用户已在运行的同 bundle id 的 Dozer，所以改用「启动后新出现的 `com.apple.WebKit.*` 进程」启发式，会混入同机其他应用同期新建的 WebKit 进程。WebKit 的 RSS/进程数因此是估计值。其空闲 CPU 数值（1 tab 约 75%，5 tab 约 265%，逐进程看 Networking 进程最高 128%、GUI 进程 28–74%）异常偏高，既可能是启发式混入噪声，也可能是该 WebKit 构建在自动化会话下的真实空转，**本轮无法区分，不作为结论**，需要在无其他应用干扰的机器上用 `engine_top` 逐进程再核。CEF 侧归因是精确的（子进程），空闲 CPU 稳定在 1–3%，没有失控。
- CEF 一侧使用了 mock keychain，对资源数据无影响。
- 没有崩溃恢复、切项目、真实站点的数据（A10 要求项里仍缺这几项，见未测项）。

commit：见 Task 5 提交。

## Task 3/4/6 门禁

- `cargo fmt --check`：通过。`bash scripts/check-log-scope.sh`：ok。`bash scripts/check-host-deps.sh`：ok。`python3 -m unittest scripts/tests/test_cef_fetch.py`：8/8。
- `cargo test -p dozer-app --features cef-browser`（独立 target 目录）：1158 passed，0 failed，2 ignored。

## A09：profile 升级/回滚（Task 4 未做）

**待 Task 4**：profile 格式版本标记、新包读旧 profile、旧包不得写新 profile、旧包→新包登录保持（需 `1e016580` 旧包）均未做，不编造结果。`docs/cef-update-process.md` §7 如实写了「回滚靠升级前备份」与待办。

## G4 判定

G4 要求「离线启动 + 不依赖 SDK/Chrome/Node/Python + 签名状态准确」三项都有证据：
- 签名状态准确：有（ad-hoc 逐字记录）。
- 离线启动：**部分**。重定位启动、无 SDK 缓存依赖有证据；离线是 lsof 采样而非强制断网（sandbox-exec 与 CEF 冲突）；缺 Framework 时进程崩溃（缺陷）。
- 不依赖外部 Chrome/Node/Python：间接证据，无 syscall 级追踪。

**不勾选 G4**；公证项保持「永久阻塞（A18）」。总览计划按指示未修改。

## 未测项

- Task 4 全部（A09 升级/回滚实测）。
- 真实 Keychain 下的登录保持（本轮全是 mock password store）。
- 强制断网下的 CEF 启动（sandbox-exec 不可用；可行方案：断开网络接口/在无网络的机器或虚拟机里运行 `run-relocation-check.sh --mode sample`，并观察 lsof 输出）。
- 崩溃恢复、切项目、真实站点、1/5 tab 下含重页面的内存；WebKit 侧干净的 CPU/内存归因（需无其他应用干扰的机器）。
- 缺 Framework 的可读不可用 UI（依赖 P1 Task 3 + 上述崩溃修复）。
- 公证（A18，永久阻塞）。

## 发现的缺陷

1. 缺 Framework 时 GUI 直接 panic/SIGABRT（`cef` crate `LibraryLoader::new` 的 `canonicalize().unwrap()`），需 Rust 修复，未改。
2. release 二进制未 strip，符号表带构建目录路径（低风险，建议）。
3. WebKit 对照侧空闲 CPU 异常高（待核，可能是测量噪声）。

- 缺陷 1（缺 Framework 时 SIGABRT）已修复于 ca5fead2：dozer 侧在调用 loader 前预检查（`framework_path_check`）。`relocation_check.py --break-framework` 修复前 rc=-6（11/12），修复后 12/12，日志为可读的「CEF framework is missing at …」；构建自 clean 树 ca5fead2，隔离 HOME/DOZER_STATE_DIR、`--use-mock-keychain`。

## 2026-12-05 dev agent D：缺 Framework / 不可用状态 / profile 标记 / 按 scope 清理

证据均来自 clean 树构建的 bundle（`git_dirty=false`、`binaries_newer_than_sources=true`），隔离 `DOZER_STATE_DIR` 与临时 HOME，`--use-mock-keychain`。原始 JSON 在 `/private/tmp/dozer-d-evidence/`。

- D1 `ca5fead2`：`framework_path_check` 在 `CefRuntime::initialize` 前预检查，缺 Framework 不再 SIGABRT；`relocation_check.py --break-framework` 修复前 11/12（rc=-6），修复后 12/12。
- D2 `1fce6e2d`/`7de7cfcf`：面板不可用页 + 「重试」，`scripts/cef/run-engine-unavailable-acceptance.py` 13/13（缺 Framework → 不可用；仍缺时重试再失败一次；补回 Framework 重试恢复；健康时重试为 no-op；`browser_v2_targets` 恢复后可见 target）。**面板实际绘制未测**（脚本只断言日志/MCP，合成点击进不了 iced）。用户可执行：用缺 Framework 的包启动，在 Web 面板确认出现「浏览器引擎不可用」+原因+「重试」；补回 Framework 后点「重试」，页面恢复。
- D3 `ceed318d`/`cfd6bee8`：`profiles/.dozer-profile.json`（format/cef_version/written_by）。B12 23/23，`profiles/project-p1` 仍生成、日志无 `Cannot create profile at path`；`run-profile-upgrade-acceptance.py` 17/17（旧包 1e016580 登录 → 新包仍登录；新→旧旧包无保护，已知限制；format 99 被拒且标记不被改写）。旧包在独立 worktree + 独立 CARGO_TARGET_DIR 构建（旧脚本不识别 `DOZER_SKIP_BUMP`，产物 Info.plist 为 0.5.375，仅版本号差异），并用 `strings` 校验旧包无标记代码、新包有。
  - **回滚流程：** 旧包无法识别标记，因此回滚只能「退出 Dozer → 用升级前的 profile 备份（`browser/cef/profiles/` 整个目录）覆盖 → 再启动旧版本」；不要直接用旧版本打开已被新版本写过的 profile。标记旧版本备份在 `.dozer-profile.json.bak`。
- D4 `b95ce340`/`0e070aa6`（修复后复测）：`CefBackend::clear_scope_storage`（仅宿主，不经 MCP，面板入口属 P1 Task 5）；`run-clear-scope-acceptance.py` 19/19。已知缺口：无 cookie、本次运行未访问、且当前未打开的站点的 localStorage/IndexedDB 找不到（`Storage.clearDataForOrigin` 无通配）；彻底解需要 bytehost 提供「释放某 scope 的 request context 并删目录」API。函数在 UI 线程阻塞最多约 15 秒（实测 5.1 秒）。

## 2026-12-06：A10 终版对照与 CEF 更新评估（P6 Task 3）

计划：`docs/superpowers/plans/2026-12-05-cef-p6-closeout-and-digger-cef-free.md` Task 3。只测量与评估，没有改产品代码、没有升级 CEF。

### 口径

- **被测二进制**：从 `a726046b` 的代码构建（`DOZER_SKIP_BUMP=1`，版本 0.5.382），CEF 包 `DOZER_CEF=1 CEF_DIR=… CARGO_TARGET_DIR=/private/tmp/dozer-i-target`（9 m 02 s），WebKit 对照包 `CARGO_TARGET_DIR=/private/tmp/dozer-i-webkit-target`；两包同一 HEAD、各自独立 target。测量脚本运行时仓库 HEAD 是 `b43c7e24`（a726046b 之后只多了一个文档提交），**`git_dirty=false`，`binaries_newer_than_sources=true`**（CEF 包主二进制 mtime 晚于所有被跟踪源文件）。`verify-bundle.sh` 对 CEF 包 0 失败。
- **与 P5 相同的限制**：隔离 `DOZER_STATE_DIR` + 临时 HOME、loopback fixture、GUI 全机锁、AppKit 优雅退出、CEF 一侧 `--use-mock-keychain`。每包 3 轮、CEF/WebKit 交替（cef1 wk1 cef2 wk2 cef3 wk3），取中位数；每轮 JSON 在 `/private/tmp/dozer-i-evidence/`（`a10-{cef,wk}-N.json`、`agg-*.json`、`a10-crash.json`、`diag/`），不提交。
- **机器当时很忙**：`uptime` 负载 8.1 / 12.9 / 17.1（开始）与 9.2 / 9.5 / 12.2（结束），后台有 Chrome、Doubao、虚拟机、用户自己的 Dozer（pid 75889，约 14% CPU）。CPU 数据按 pid 差分，不受他人进程 CPU 直接影响，但**启动/退出耗时是墙钟，会受争用影响**，只当量级参考。
- **WebKit 归因方法（本轮新增，解决 P5 的污染问题）**：WebKit 的 XPC 服务不是子进程；macOS 的 responsible-pid 即使把对照包的 `CFBundleIdentifier` 改成唯一值并重签名，仍指向用户已在运行的已安装 Dozer（实测 `responsibility_get_pid_responsible_for_pid` = 75889），所以 P5 的「启动后新出现的 WebKit 服务」启发式会混入别的应用。改用 **`launchctl print pid/<N>`：XPC 服务继承启动它的应用的 launchd 环境，`HOME => …/<本轮临时目录>/run/home`**，只计这一轮临时 HOME 对应的服务（`DOZER_MEASURE_WEBKIT_ATTRIBUTION=environment`，见 `scripts/cef/measure-resources.py` 头注释）。每轮 JSON 的 `engine_all` 逐进程列出被计入的进程，可目视审计：WebKit 1 tab = GUI + GPU + WebContent + Networking = 4 个，5 tab = 8 个（+4 个 WebContent）。残余风险：这依赖 launchd 环境继承的行为，并非 Apple 文档承诺的归因接口；如果其他应用恰好也用同一个临时 HOME 就会混入，本轮没有这种情况。用户的日常 Dozer 不在被计入的集合里（它的 HOME 是真实 HOME）。

### A10 终表（3 轮中位数；括号为 min–max）

| 项 | CEF | WebKit（同 HEAD） | 差 |
|---|---|---|---|
| 安装体积（.app，文件字节和） | 447.97 MB | 99.01 MB | +348.96 MB（4.5×） |
| 压缩体积（`ditto -c -k`） | 186.92 MB | 38.33 MB | +148.58 MB（4.9×） |
| 其中 Frameworks | 342.56 MB（76.5%） | 0 | |
| 冷启动到首页内容 | 1623 ms（1608–1883） | 2051 ms（2036–2443） | 相当/略快 |
| 暖启动 | 888 ms（867–909） | 1446 ms（1038–1455） | 相当/略快 |
| **1 tab**：进程数 / RSS 合计 | 6 / 714.2 MB（711.3–715.1） | 4 / 236.0 MB（229.8–236.4） | +478 MB |
| **5 tab**：进程数 / RSS 合计 | 10 / 1202.8 MB（1200.0–1203.1） | 8 / 493.3 MB（492.0–515.7） | +710 MB |
| 空闲 CPU 1 tab（30 s 稳定后 15 s 窗口） | 1.53%（1.53–1.66） | 74.5%（72.9–76.4） | |
| 空闲 CPU 5 tab | 2.32%（2.32–2.72） | 270.8%（261.0–288.5） | |
| CEF 子进程数量 | 1 tab：5 个 helper；5 tab：9 个（多 4 个 renderer） | — | |
| daemon（dozerd+PTY）RSS / CPU | 21.4 MB / 0.3% | 21.3 MB / 3.0%（5 tab 7.1%） | 相当 |
| 退出耗时 | 356 ms（326–571） | 234 ms（200–446） | |
| 退出后残留（GUI/helper） | 无（3/3 轮） | 无（3/3 轮） | |
| 登录后状态目录 | 14.4 MB | 0.29 MB（WebKit 数据在系统目录，未捕获） | |
| 稳定内存 | 两个窗口前后 RSS 差 < 2 MB（1 tab 711–715，5 tab 1200–1203） | 229.8–236.4 / 492–516 | |

与 P5（commit 9a470d8d）的数据一致：RSS 712/1210 vs 714/1203，WebKit 230/485 vs 236/493，WebKit 空闲 CPU 约 75% / 265% vs 74.5% / 271%。

**WebKit 空闲 CPU 是否可信：数值可信为「这个 Dozer WebKit 构建在这类自动化会话里的实测」，但原因没有隔离，不能当作 WebKit 引擎本身的结论。** 依据：归因现在是逐进程精确的（上面的方法，`engine_all` 可审）；3 轮非常一致（72.9–76.4% / 261–288.5%），与 P5 一致，而同一时间窗口里的 CEF 是 1.5%，所以不是整机噪声；负载均值虽高，但按 pid 差分。逐进程看：1 tab 时 GUI 约 29%、Networking 约 31%、WebContent 约 13%；5 tab 时 Networking 最高约 147%、GUI 约 78%。一次诊断 `sample`（`diag/`，1 tab、稳定 20 s 后）显示 GUI 主线程大部分时间落在 wgpu `CAMetalLayer nextDrawable`（渲染循环在跑），Networking 进程在处理页面 IPC（`updateActivePages`）；这提示 WebKit 构建里 GUI 有持续重绘与跨进程更新，但我没有定位触发源，也没有区分「窗口未前台/被遮挡」的影响。**结论用法：可以说「CEF 构建空闲 CPU 低（1.5–2.7%）」；不要据此写「WebKit 空闲吃满」，这需要单独调查，不在 A10。**

### 补测维度

| 维度 | 结果 |
|---|---|
| 1 tab / 5 tab RSS 与进程数 | 见上表 |
| 稳定内存 | 见上表（30 s 稳定期后窗口） |
| 隐藏面板 / 切项目后的 CPU 与内存 | **未测**：harness 无法自动切项目或隐藏整个面板（合成点击进不了 iced，无切项目钩子）。5 tab 行里有 4 个后台 tab（已 park），可当作 tab 级隐藏的参考，不等同面板级 |
| 浏览器崩溃恢复（`scripts/cef/measure-crash-recovery.py`，3 轮，对本轮 GUI 的 renderer pid SIGKILL，每轮杀 2 个 renderer） | GUI 全程存活；`browser_v2_observe` 在 255–379 ms 内以 `target_unavailable` 失败；同 tab 经 `browser_use reload` 恢复到 marker 页：**377–527 ms**（含 reload 与轮询）；每轮 CEF 自动起了新 renderer。这是 reload 后恢复，不是「自动恢复」——页面崩溃后需要 agent/用户 reload（与 `run-e2e-fault-flows.py` 的口径一致） |
| 退出后残留（`scripts/cef/check-exit-residue.sh`，`DOZER_RESIDUE_PATTERN` 限定为本包路径，避免把用户日常 Dozer 报成残留） | 优雅退出后只剩会话 daemon `dozerd`（设计如此，不是 GUI/helper）→ 脚本 rc=1 只报 dozerd；harness 清理 daemon 后 rc=0「no Dozer/CEF residue」。测量脚本 3 轮 `residue=[]`（不含 daemon） |

### 「约 300 MB」

规格口径「约 300 MB」偏低：实际 CEF Frameworks 342.6 MB，安装体积净增约 349 MB，压缩后净增约 149 MB（P5 与本轮一致）。不改规格。

### strip 收益（只测算）

在 `ditto` 出的包副本上对 Rust 二进制（`dozer`、`dozerd`、`dozer-mcp`、`dozer-hook` 与五个 helper 可执行）执行 `strip -x`（不动 CEF Framework、不改构建脚本；会使签名失效，因此只测大小）：CEF 包 447.97 → 430.38 MB（**−17.6 MB，−3.9%**），压缩 186.87 → 184.38 MB（**−2.5 MB，−1.3%**）；WebKit 包 99.01 → 82.26 MB（−16.7 MB），压缩 38.31 → 36.00 MB（−2.3 MB）。收益主要是安装体积，对下载体积很小；另一个好处是去掉符号表里的构建目录路径（见 Task 2 的 verify-bundle 提示）。未验证 strip 后崩溃堆栈/日志的可读性与签名流程是否需要调整，由用户决定是否改 profile（`[profile.release] strip`）。

### CEF 更新评估（156.0.33 与 158.0.7；不升级）

来源：`https://cef-builds.spotifycdn.com/index.json`（`macosarm64`，`stable`，`minimal`）、crates.io `cef` 版本表、对两份归档的 `include/cef_api_versions.h` 的本地核对（下载到 `/private/tmp/cef-eval/`，sha1 与 index 一致：156.0.33 `44ded326…`，158.0.7 `065a3f6e…`）。

| 候选 | CEF → Chromium | 归档 | macOS API hash | 可用 cef-rs 绑定 |
|---|---|---|---|---|
| 当前钉住 | 156.0.30 → 156.0.8078.96 | tar.bz2 134.9 MB | 15600：`e01e9208…` | `cef 156.6.0+156.0.30`（bytehost v0.4.33 使用） |
| 156.0.33 | → 156.0.8078.114 | tar.bz2 135.0 MB | 15600：`e01e9208…`（**与 manifest 相同**） | **crates.io 没有** `+156.0.33`（最新 156 系列是 `156.7.0+156.0.31`） |
| 156.0.34（补充：156 线当前最新） | → 156.0.8078.129 | **tar.xz** 105.6 MB | 未下载核对 | 没有 |
| 158.0.7 | → 158.0.8127.108 | tar.bz2 140.9 MB | 含 15600（同上）与**新的 15800：`ef54ab81…`** | 只有 `158.0.0+158.0.6`（2026-11-27） |

- **安全面（来源为公开新闻/Chrome Releases 摘要，我没读到 156.0.8078.114 单独条目）**：2026-12-01 的桌面稳定版更新把 Chrome 158 推到 158.0.8127.107/.108（报道称 229 个安全修复），同日 Extended Stable 把 156 线推到 156.0.8078.129（即 CEF 156.0.34）。156.0.8078.96 → .129 之间跨了多个 156 补丁版。具体 CVE 列表与严重程度**未逐条核对**，评估不依赖它。
- **兼容性**：156.0.33 的 API hash 与 manifest 一致，说明 CEF API 层（15600）没变，补丁线升级在 ABI 上是预期兼容的；但 `cef`/`cef-dll-sys` 的版本串与 SDK 版本耦合（见 `cef-update-process.md` §3），且 crates.io 上没有为 156.0.32 以后的 SDK 发布过绑定，所以要么等/自己发 cef-rs 绑定（在 bytehost 仓库升级并发版），要么用 156.6.0 绑定去编新 SDK（API hash 相同故理论可行，**我没有试，未验证**）。158.0.7 引入新 API 版本 15800（manifest `api_version` 必须改），属于跨主版本迁移，且没有 158.0.7 的绑定。
- **流程缺口（暴露）**：① `scripts/cef/fetch-cef.sh` 只会 `tar -xjf` bz2，而 156.0.34 的 minimal 归档是 `.tar.xz`——升到 156.0.34 前必须先改脚本（并补 `test_cef_fetch.py` 的 xz 用例）；② `build-macos-app.sh` 的 `CEF_DIR` 回退写死 `156.0.30`（已在流程文档 §2 记录）；③ 流程文档 §7 里「profile 标记待 Task 4」已过期（标记已在 `ceed318d` 落地），已更正。
- **OOPIF 复查**：检索 CEF/Chromium 资料没有找到「CEF flat session 的 OOPIF detach」已被修复的记录；也没有在新 SDK 上重跑 B03 的 OOPIF 探针（没有构建新 SDK 的包）。**OOPIF 保持「仍被阻塞」，不得改写为已解除。**
- **回归清单（若升级）**：`cef-update-process.md` §4 全部；另加 B03 OOPIF 探针、B12 Cookie 加密（mock 与真实钥匙串各一次）、profile 标记里 `cef_version` 在同主线补丁升级时的行为（预期只更新标记，不触发 `profile_newer`）、`verify-bundle.sh` 与 `run-relocation-check.sh`、`cargo test -p dozer-app --features cef-browser`。
- **结论**：
  - **158.0.7：暂不升。** 跨主版本（API 15800、需新绑定、全套 §4 回归并加 OOPIF 复查），且没有 158.0.7 的绑定；等有绑定、有人工验收窗口再作为迁移单独立项。
  - **156.0.33：不建议作为目标。** 它已被 156.0.34 取代；且当前没有它的绑定。
  - **建议的补丁升级目标是 156 线的最新版（目前 156.0.34）**，前提是先有绑定（bytehost 发版）并修好 `fetch-cef.sh` 的 xz 支持。在 CEF 随包分发期间，Chromium 安全补丁是真实需求（本机的 Chrome 已是 157 线），所以补丁升级应当排期，但不应在人工验收（A01 / G1 / G2）完成前插入。
