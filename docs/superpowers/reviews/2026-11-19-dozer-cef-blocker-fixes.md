# CEF 阻塞修复候选与验收边界

日期：2026-11-19
对应：[开发审核](2026-11-19-dozer-cef-development-review.md)、[计划](../plans/2026-11-16-dozer-cef-browser-use.md)。

状态：**2026-11-20 用户桌面复跑四阶段严格通过，多 target 与真实 Keychain 探针阻塞已验证解除；v0.4.28 已发布并验证远端消费，Dozer App/MCP 复测仍待完成，G1/G2 不因此整体通过。**
不将编译、mock 报告或删除 guard 视为多 target/真实 Keychain 验收成功。

## Bytehost 候选

独立 checkout：`/tmp/dozer-cef-blockers-bytehost`。
提交：`8294f4463a75f2d00c1f023479f024c7dc8896db`；本地 annotated tag `v0.4.28`，**未推送**。
未修改相邻 Bytehost 工作树。补丁交付在
[scripts/cef/patches/2026-11-19-bytehost-multitarget-and-observe.patch](../../../scripts/cef/patches/2026-11-19-bytehost-multitarget-and-observe.patch)，
已对相邻 v0.4.27 同提交源码验证 `git apply --check`。

- 去除整个 runtime 的单 live target 限制，仍只允许一个 asynchronous creation pending；busy
  返回可重试的 ProviderUnavailable，不取消既有页面。
- observer 注册前先发布 browser→target 身份并释放 RefCell borrow；多页面可见性调用也在释放
  borrow 后执行 CEF 方法，避免同步回调重入。
- navigate 在调用 CEF 前设置 loading，供读取判断未就绪；页面 load/error 回调更新状态。
- 新增 cancel_devtools 只清除过期读取的关联，不终止网页脚本；迟到回复不再完成新请求。

Dozer 和探针清单/锁文件均准备消费该候选 tag。干净临时 checkout 的解析结果是
`git+https://github.com/byteboyai/bytehost?tag=v0.4.28#8294f4463a75f2d00c1f023479f024c7dc8896db`，
但该解析使用本地候选 tag 对象，尚不能声称远端依赖可获取。

## Dozer 宿主与读取生命周期

- 每帧最多发起一次 create；创建失败仍执行既有 surface 的 hidden/focus/geometry 收敛。
- 永久错误保留到 URL 改变或用户 Reload；瞬时失败退避 500ms。同一错误不重复记录/弹 toast，
  MCP 返回 target_creation_failed。中英文提示已入资源表。
- 导航/创建中 observe 快速返回 page_not_ready；已发出的 evaluate 有 CEF 1 秒执行预算和宿主
  2 秒期限。关闭、截止或迟到结果会清理关联；页面变动或身份失效不返回已过期观察。
- 分类预算：控制 5s、观察/输入 10s、导航派发 30s；客户端传输预算比 daemon 多 1s。
  导航派发返回不代表加载结束；不能将预算变化称为完整 wait/operation 实现。
- broker 区分未派发/读取超时与已派发写操作结果未知，后者返回 unknown_after_dispatch，
  不自动重放。完整 operation 查询/取消、幂等记录、后台路由和用户接管仍留 T7。

## 真实引擎验收包

探针新增 opt-in `PROBE_MULTI_TARGET`，运行四个 targets（project p1 两页、project p2 一页、
Global 一页），保留串行创建；验证同 scope LocalStorage 共享、跨 scope 隔离、隐藏/返回后
表单保持、拆除一个 child 后另外三页仍可读，以及最后 shutdown 零残留。
这是 fixture 内部 CDP 设置测试数据，不作为产品引擎输入能力宣传。

验收器要求四个唯一 target、五个检查、multi_complete、无 crash/fatal 与零残留 shutdown。
新增 mock/system Keychain 元数据和校验，不能把 mock 轮次作为真实 Keychain 成功。
脚本修正 macOS Bash 3.2 的空数组 + nounset 问题，默认仍为 system Keychain，不弱化 sandbox。

已构建的候选探针：`/tmp/dozer-cef-blockers-probe/dist/CEF Browser Probe.app`。
候选 Dozer 开发包：
`/tmp/dozer-cef-unblock-target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app`。
未替换用户安装，未 bump 产品版本；该包仍使用现有 0.5.336 元数据，只是候选测试包。

普通桌面 Terminal 中从 Dozer 仓库运行：

```bash
python3 scripts/cef/run-blocker-acceptance.py --probe-dir /tmp/dozer-cef-blockers-probe
```

该 driver 顺序运行 multi-mock、multi-system、login-mock、login-system，使用隔离 profile，
登录 fixture 端口动态选择，每阶段 150s 有界退出并清理自己的进程组。输出目录与 summary.json
会打印出来；Keychain 授权提示由用户处理，脚本不会自动接受或更改 Keychain 设置。
多 target fixture 的主/跨源服务器仍使用原探针的 8123/8124，端口冲突会明确失败。

## 本轮实际验证

- Bytehost core/cef：18 项通过。
- Dozer browser_native：17 项通过（新增失败创建退避/URL 改变测试）。
- Browser Use：3 项单元与 10 项契约通过；客户端 71 项单元及相关集成测试通过。
- daemon browser_commands：2 项通过，覆盖 queued/dispatched 区分与迟到回报拒绝。
- profile validator 7 项回归通过；multi validator 正负控制通过，拒绝缺 target/检查/完成记录、
  crash 及错误 Keychain 模式。这些是证据校验器测试，不是 CEF 成功证据。
- i18n（含 27 项 checker 回归）、panel boundary、Rust 格式与差异检查通过。
- 候选 App 与探针构建/开发签名检查通过。

环境阻断：直接启动隔离探针退出 134，缺 successful initialize；LaunchServices 报 -10827，
没有进入 CEF。系统 Terminal 控制又被自动授权检查以安全原因为由拒绝，没有继续控制 Terminal。
本轮失败发生在之前的真实 Keychain 故障之前，不能据此诊断或宣布原 Keychain 问题已修复。

临时日志：`/tmp/dozer-blockers-{native,bytehost,contracts,broker,i18n,app-build,probe-build}.log`，
`/tmp/dozer-blockers-multi-{mock,ls}.log`。临时路径不代替长期归档。

## 继续完成的条件

1. 在正常桌面终端运行候选探针，检查 driver 的 summary.json 和各轮原始证据；若任何一轮失败，
   按实际日志继续修复，不调整断言伪造通过。
2. 使用候选 Dozer 包复测多 tab、跨项目保活与慢导航 observe；driver 的平台测试不能替代 G2。
3. 真实 Keychain 如仍失败，结合新 mode 标记与 load/shutdown 日志做受控归因；不可默认切 mock。
4. 通过必要真实引擎验证后，按用户确认流程发布 Bytehost v0.4.28，重新验证远端获取与无 patch
   构建，再更新计划状态。当前不发布未经真实引擎验证的候选。


## 2026-11-20：首次用户桌面复跑与探针时序修复

用户已执行验收 driver。证据根：
`/var/folders/9q/8pyxcmxn3_l8r62v4w_gzsnh0000gn/T/dozer-cef-blocker-acceptance.2as4k_vn`。
四个阶段 summary 为 multi-mock=false、multi-system=false、login-mock=true、login-system=false；
不得把整个 suite 标成成功。

原始记录同时证明：mock/system 两轮都创建了四个唯一 target，五个 multi_assert 全为 true，
单页关闭后其余页面仍可读，最终 shutdown remaining_targets=0。这些是有效的多 target 核心
行为证据，但两轮均缺 Page.captureScreenshot 回调/PNG，所以严格报告验证器正确判为失败。

两项探针缺陷已定位并修正：

1. 多 target 流程在通用截图回调尚未完成时就移除了 target 0，而且多个原生 child 会互相遮挡。
   现在等待全部通用 CDP 检查与 PNG 落盘；期间保持 target 0 可见、隐藏其他 child，再继续
   逐页检查与单页关闭。没有删除截图要求或将缺图认作成功。
2. multi-system 的首次主文档 load_end 距 initialize **8.777 秒**；login-system/run1 却在
   **5.896 秒**触发固定退出，因此该次登录失败是测试窗口过短，不能据此归因 Keychain ACL。
   现在登录与多 target fixture 使用 PROBE_FINISH_ON_READY：检查完成后退出，30s 仅作总期限。
   driver 对每阶段的保护时间改为 150s，以覆盖四轮登录的总期限。未改 mock 为默认模式，
   未改变 sandbox 或系统 Keychain 权限。

探针还只在初始 target 的主文档 ready 后发送通用检查，避免其他 target 的 ready 事件提前
触发初始页面求值；write_screenshot 只有实际写文件成功才满足完成条件。

修复验证：Rust 探针 3/3（含缺截图、缺任一方法、缺多 target 完成不能提前退出的回归）；
原有报告验证器 12/12；multi/profile 校验器回归通过。已重建同一临时路径的 probe bundle。
需要用户在正常桌面终端以原命令复跑，确认严格 suite 四阶段均通过；当前不把修正后的源码
当作截图和真实 Keychain 重启登录已通过，也不发布 v0.4.28。


## 2026-11-20：第二次桌面复跑严格 4/4 通过

新证据根：
`/var/folders/9q/8pyxcmxn3_l8r62v4w_gzsnh0000gn/T/dozer-cef-blocker-acceptance.sajtvo34`。
摘要归档：[2026-11-20-cef-blocker-acceptance.json](2026-11-20-cef-blocker-acceptance.json)。

- multi-mock、multi-system、login-mock、login-system 全部 exit=0、无 driver 超时。
- 两轮多 target 均重新执行通用严格报告校验与 multi 校验：四个独立 target、五个断言、PNG
  文件、checks_complete 主动退出、零残留 shutdown 全通过。真实模式 PNG 已视觉检查，确为
  fixture 页面及跨源 iframe，非空白图；两轮 PNG 均 80138 字节。
- mock/system 两组登录均重新执行登录校验，并对每个 run1–run4 执行通用报告严格校验。
  所有轮次 sandbox=true、mode 与期望一致，通过登录前拒绝、登录、同 profile 重启后保护页
  可访问、新 profile 再次拒绝。
- system fixture Cookie 只读元数据：persistent=1、encrypted_value 67 字节、明文 value 0 字节；
  不读取或保存 Cookie 值。结合保护页重启测试，证据不再只是“磁盘文件存在”。
- 本轮无需更改 Keychain ACL、弱化 sandbox 或把 mock 当真实模式。首次失败的固定 6 秒
  截断与截图前关闭/遮挡已由保留原断言的第二轮复跑覆盖。

这关闭了平台单 live target 与当前探针真实 Keychain 两项技术阻塞；它不自动关闭 Dozer
App 内慢导航 observe、新页面错误状态、IME/wry/项目切换的产品验收。
Bytehost v0.4.28 尚未发布，共享依赖一致性检查通过；byteui 远端最新版检查因网络失败被脚本跳过，不能声称该子项已验证。待用户确认发布后，需从远端新缓存
验证消费，再在候选 App 执行相应 MCP/G2 回归。不要把本地候选已成功当成远端已交付。


## 2026-11-20：v0.4.28 已发布并完成远端接入

用户确认后，仅向 Bytehost origin 推送 annotated tag `v0.4.28`，没有更新 main 或发布/安装
新的 Dozer 产品版本。远端 tag 对象为 `f912ae7c41fca2ade95d3e8a91a6e56f17f14f36`，
解引用为 `8294f4463a75f2d00c1f023479f024c7dc8896db`，与实际验收的候选提交一致。
上文“候选未发布”的内容保留为当时的准备阶段记录，当前已完成发布。

新缓存 `/tmp/dozer-remote-0428-cargo` 中，先移除全部 Bytehost Git db/checkouts，再从 GitHub
获取；无项目 path patch 的 `/tmp/dozer-cef-blockers-check` 执行带
`dozer-app/cef-browser` 的 `cargo metadata --locked` 成功。两个浏览器 crate 的 source 均为：

```text
git+https://github.com/byteboyai/bytehost?tag=v0.4.28#8294f4463a75f2d00c1f023479f024c7dc8896db
```

日志与解析：`/tmp/dozer-blockers-remote-0428-metadata.{log,json}`。该验证没有使用本地候选
Git URL 重定向或 Bytehost path patch。根和探针清单/锁文件已消费发布 tag；工作区忽略文件
`.cargo/config.toml` 只移除了 browser-core/browser-cef 的过时 path 覆盖，其他本地联调保留。

平台阻塞修复已远端可用；App/MCP 慢导航、错误状态与完整 G2 人工矩阵仍需用候选开发包
复测，不将 tag 发布等同于当前已安装 App 自动升级。

## 2026-11-20 App‑MCP 回归（0.5.337 从 v0.4.28 构建）

构建 `0.5.337` 使用发布的 v0.4.28（浏览器 crate 无 path patch），安装后由用户打开一次
浏览器面板，然后用本机 `dozer-mcp serve`（`browser_use`）在项目 1 / `profiles/project-p1`
实测：

- **多 tab**：`open_tab` 后第二个 target（`target-2`）创建并完成导航；
  `observe` 两个 tab 都返回 `WELCOME SESSION VALID`（同一 profile Cookie），后台 tab 也可读；
  `close_tab` 后剩一个 tab、App 存活，日志没有单 target 错误刷屏。
- **慢导航 observe**：`navigate /slow?s=10` 后立即 observe 在 **0.35s / 0.40s** 返回
  `page_not_ready`（不再卡到 5s timeout）；页面稳定后 **0.49s** 返回 `SLOW PAGE READY`。
- **导航中关闭**：`open_tab /slow?s=8` → 0.2s 后 `close_tab` → App 存活、无 ERROR，
  剩余 tab 仍可 observe。
- **真实 Keychain 登录 + 重启**：登录 `/login` → `/protected` 为 `WELCOME SESSION VALID`；
  AppleScript/Cmd+Q 退出得到
  `CEF shutdown_complete: remaining_targets=0 drain_ms=0 shutdown_ms=56`，Cookies DB 行
  `127.0.0.1 / dozer_session / persistent / encrypted 67B`；重启后 `/protected` 仍为
  `WELCOME SESSION VALID`。

期间一度把多 tab 和页面加载失败误判为产品回归，实际是**登录 fixture 服务器**用单线程
`socketserver.TCPServer`：Chromium 的预连接 socket 不发请求，把服务器堵死，后续请求全部挂起。
改为 `ThreadingTCPServer`（并打开访问日志）后复测通过。这是探针 fixture 缺陷，不是产品缺陷；
记录以免后续重复误诊。

仍未验：IME/wry 同窗/切项目/表单保活、创建失败注入、`unknown_after_dispatch` 的真实触发；
G2 整体仍未通过。
