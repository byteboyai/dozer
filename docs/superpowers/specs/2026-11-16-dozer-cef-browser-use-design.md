# Dozer 浏览器迁移 CEF 与 Browser Use 设计规格

日期：2026-11-16  
状态：需求与实现设计，尚未执行 CEF 迁移；技术探针与发布验收按配套 plan 完成。  
配套计划：[Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md)

## 1. 已确认的产品目标与裁决

用户已确认：Dozer 浏览器面板使用**随安装包内嵌的 CEF/Chromium**，接受显著的运行时体积增量；Digger 保持现有 WebKit。用户在 Dozer 页面里手动登录后，agent 应能继续操作**同一个页面和登录会话**，重启后在网站允许的范围内保持登录。

| ID | 裁决 |
| --- | --- |
| D1 | Dozer 首页浏览器与项目浏览器都迁移到 CEF；正式包包含所需 Framework、资源和 helper，首次浏览不下载内核、不要求用户安装 Chrome。 |
| D2 | Digger 继续使用 `bytehost-desktop::web_child::WebPool`；在 macOS 上保持 WebKit。共享面板库不依赖 CEF，Digger 的构建和分发产物不得带入 CEF。 |
| D3 | 浏览器地址栏展示的 CEF target 与 MCP 操作的 target 是同一个实例。不得后台另开 Chrome、只同步 URL，或用截图镜像冒充共享会话。 |
| D4 | 浏览器 profile 持久化，与 tab、面板可见性、agent 会话和应用版本解耦。默认首页 Global 与各项目 Project profile 隔离，同一 scope 内标签页共享站点状态。 |
| D5 | Browser Use 采用引擎外的类型化命令和结构化观察；实现使用 CEF API 与进程内 DevTools 消息接口，不以 `HTMLElement.click()`/手写表单事件作为可靠输入的主路径。 |
| D6 | 保持 Rust/iced 宿主；不迁移 Electron，不把 Python `browser-use`、Node 或 Playwright 运行时作为生产依赖。参考其能力与交互语义，不承诺 API 完全兼容。 |
| D7 | macOS Apple Silicon 首发，与当前 README 支持口径一致。Intel macOS、Windows、Linux 不列入本期发布验收，公共接口不写死 AppKit 类型。 |
| D8 | 浏览器以外的 Files/Preview、编辑器、应用内容、Todo/群聊等可信/受控 WebView 保留现有 wry 路径；Dozer 不因本次迁移删除全部 WebKit 依赖。 |
| D9 | CEF 作为 Dozer 正式浏览器后端；失败时显示可重试故障，不静默切回 WebKit。开发期间可以显式选择原型后端用于对照，不能冒充正式能力。 |

“约 300 MB”是讨论中的可接受量级，不是已实测增量或硬上限。发布记录必须分别报告压缩包、安装后 bundle、profile 数据和运行内存，不能混用。

## 2. 与已有设计及本轮原型的关系

既有 [Dozer v2 架构分析 §7.5.1、§18.7.2](../../dozer-v2/dozer-v2架构分析.md) 推荐系统 WebView 加独立自动化 sidecar，并不随 Host 打包 Chromium。本规格依据本次用户明确选择，**替代 Dozer 浏览器的这一选型**；领域与平台隔离、同一会话身份、事件/证据归属等边界继续沿用。Digger 不受这一替代影响。

本轮工作树已有 [WebKit Browser Use 原型](2026-11-16-browser-use-architecture.md)：`dozer-browser-use`、`browser_use` MCP、UDS run/take/report、daemon 命令队列和 GUI DOM 脚本适配。它是迁移输入，**不是已完成的 CEF 后端**。可复用会话到项目解析、请求关联、错误包装和测试经验；必须更换网页生成的 document_id、DOM 输入、只轮询聚焦项目和把隐藏等同销毁等原型限制。

当前真实边界：

- Dozer：`dozer-app/src/browser_native.rs` 持有 `WebPool`；`platform/window_events.rs` 负责几何、原生句柄与调度。
- Digger：`crates/desktop/src/adapters/browser_native.rs` 独立持有 `WebPool`，浏览器面板通过 `libs-2026-11-04a` 消费 Dozer 的共享库。
- `dozer-panel-browser` 只负责标签页、地址栏、收藏夹、视图与纯数据规格，依赖闭包刻意不包含 wry/winit/产品协议。
- `scripts/build-macos-app.sh` 目前组装 Dozer/daemon/hook/MCP 与 WebView 资源，尚无 CEF Framework/helper 装配与专门签名步骤。

## 3. 交付范围与通用 Browser Use 能力

按通用浏览器 agent 的“观察 → 定位 → 操作 → 等待 → 再观察”闭环设计。Playwright 的定位、可操作性检查与 frame 模型作为行为参考；实现不直接套用其运行时。[定位参考](https://playwright.dev/docs/locators)、[操作等待参考](https://playwright.dev/docs/actionability)、[frame 参考](https://playwright.dev/docs/frames)

| ID | 本期正式能力 | 验收语义 |
| --- | --- | --- |
| B01 | 标签页列表、新建、激活、关闭；导航、后退、前进、刷新、停止加载 | 稳定 tab/target 身份；地址、标题、加载态与真实 CEF 事件一致；处理链接新窗口和 popup。 |
| B02 | 页面观察 | URL、标题、加载态、viewport、frame 树；可见正文、可交互元素/AX 语义、稳定快照引用；有截断、分页/范围和缺失原因。 |
| B03 | 定位与上下文 | 首选快照 element_ref；支持 role/name、label、text、CSS；明确 frame；支持普通同源/跨源 iframe 与 open Shadow DOM。 |
| B04 | 点击与指针 | 单/双击、按钮、hover、drag；基于引擎坐标/输入或等价受支持路径；检查目标唯一、可见、可用、稳定且命中可接收输入。 |
| B05 | 表单与键盘 | fill、type、press_key、checkbox/radio、select_option、页面/容器滚动；触发正常编辑行为、兼容受控表单，不依赖写 value 后伪造事件。 |
| B06 | 等待与失败 | 显式元素条件、URL、document ready/load 等等待；SPA 可按目标元素等待；不将固定 sleep 或 network-idle 当作通用完成条件。 |
| B07 | 截图 | viewport、full-page、element；MCP 可返回图片及关联元数据；截图对应实际 target/document/viewport，不截其他应用或错误页面。 |
| B08 | 对话框与 popup | 列举和处理 alert/confirm/prompt、beforeunload；记录 popup/opener；不永久挂死命令队列，不擅自接受导致数据丢失的 beforeunload。 |
| B09 | 上传与下载 | 项目允许路径/用户选择文件上传；下载事件、进度、失败与最终文件；复用宿主路径策略，超限/取消可见，文件不直接进入模型上下文。 |
| B10 | Console 与 Network 诊断 | 有界 console/page-error、失败请求和请求摘要；分页查询、时间/target 过滤；默认不提供 Cookie、Authorization、Set-Cookie 或完整 body。 |
| B11 | 登录与用户接管 | 用户完成密码、扫码、验证码后，agent 在同 target 继续；需要人工验证时显式等待；用户可以接管并中止后续自动输入。 |
| B12 | 持久化与恢复 | 同 scope profile 的 Cookie、LocalStorage、IndexedDB 正常保存；关闭/重开 tab、重启与应用升级后的状态行为可验证。 |

本期不包含：Chrome 扩展商店、完整密码管理/Chrome Sync、导入用户日常 Chrome profile、自动绕过验证码/反爬/站点风控、closed Shadow DOM 的普遍定位、DRM/Widevine 与所有媒体编解码保证、录屏/完整 trace/HAR、云浏览器和独立 LLM agent 循环。后四类扩展可使用同一接口后续增加，不阻塞 B01–B12。

“CEF 可以保存登录”不等于任何网站都接受嵌入式浏览器。部分 OAuth/企业策略可能拒绝 embedded user agent（例如 [Google OAuth 安全浏览器要求](https://developers.google.com/identity/protocols/oauth2/policies#secure-browsers)）；不伪造可用性，不把所有网站登录成功作为承诺。验收必须覆盖自有登录 fixture 和至少一个实际可用站点，真实站点结果记录版本、日期与限制。

## 4. 分层与依赖所有权

```text
agent --MCP--> dozer-mcp --UDS--> dozerd browser broker
                                         ↕ typed command / result / event
                              Dozer browser service adapter
                                         ↕
             shared panel state/UI --> BrowserHost contract
                                         ↕
                           bytehost-browser-cef
                              ↙                ↘
                   CEF child surface      in-process DevTools
                              ↘                ↙
                       同一个 CefBrowser / target

Digger shared panel state/UI --> existing adapter --> WebPool / wry / WebKit
Dozer trusted preview/content --> existing wry builders（继续保留）
```

建议新增的模块名称是实施落点；API 细节在 T1/T2 探针与契约任务冻结，但所有权不可反转：

| 模块/仓库 | 职责与依赖 |
| --- | --- |
| `bytehost/crates/bytehost-browser-core`（新增） | 引擎无关的 session/target/capabilities/event 和 BrowserHost 接口；无 CEF、iced、wry、Dozer 项目类型或 MCP 依赖。 |
| `bytehost/crates/bytehost-browser-cef`（新增） | CEF SDK/FFI、线程与句柄生命周期、消息泵、子视图、DevTools 消息、request context、基础定位/输入机制。只由选择 CEF 的产品显式依赖。 |
| `dozer-browser-use`（已有原型，改造） | MCP 动作 schema、观察/结果/错误、参数预算；依赖中立类型或做明确映射。固定 DOM 脚本移出通用契约，不能下沉 Dozer 产品逻辑到 bytehost。 |
| `dozer-core` / `dozer-client` | 产品 UDS wire、session/project 关联及类型化客户端；不链接 CEF。 |
| `dozerd` | 校验 agent 所属项目、命令关联/期限/幂等记录、GUI 服务注册与命令路由；不创建 CEF、不持浏览器句柄。 |
| `dozer-app/src/browser_native` | Dozer 几何/布局/项目策略、CEF provider 适配和事件翻译；上层不再按 wry 句柄实现业务命令。 |
| Dozer CEF helper | 承接 CEF renderer/GPU 等 subprocess；与 SDK 匹配的 helper app，不能走完整 Dozer GUI/daemon 初始化。 |
| `dozer-panel-browser` | 继续共享 UI/状态；只增必要的引擎无关状态/接口。不得 import CEF、DevTools、原生平台句柄或产品 UDS。 |
| Digger adapter / `bytehost-desktop::web_child` | 保持当前 WebKit 路径；本期不强迫重写为新 BrowserHost，也不开启 CEF feature。 |

CEF 不放入 `dozer-panel-browser`、`dozer-core`、`dozerd`、bytehost 既有公共 crate 的默认依赖。新增 CEF crate 不意味着 `cargo build -p digger-desktop` 会构建它；CI 必须验证依赖图与真实产物。只检查源码中有没有字符串 `cef` 不足以验收。

Bytehost/Digger 是独立仓库；实施要在各自工作区修改、验证并记录 tag 链路。本规格不授权顺带改动它们的其他产品行为。共享库发布只做必要增量，Digger 当前 pinned tag 在无需接口升级时不重钉；若必须升级则单独验证兼容。

## 5. CEF 运行时、嵌入与调度

### 5.1 单一进程宿主

Dozer GUI 是 CEF browser process，CEF 自己管理其 renderer/GPU 等子进程。`dozerd` 与 Digger 不初始化 CEF。GUI 最早期完成 CEF 进程分流/Framework 装载，helper 只走 subprocess 入口。CEF 初始化、回调注册、browser close 和 shutdown 的线程归属必须显式封装；禁止把 CEF 句柄送进 Tokio 任意工作线程。

macOS 首选原生 child view 嵌到现有浏览器矩形，继续使用 iced 地址栏/tab/收藏夹。T1 必须在**真实 winit/iced 事件环**中证明 NSApplication、CEF 消息泵、wry 可信子视图与 CEF 子视图可共存。CEF 文档说明 macOS 不支持 `multi_threaded_message_loop`；外部消息泵需与宿主调度配合，不能照抄 Windows 配置。[CEF Settings](https://cef-builds.spotifycdn.com/docs/145.0/structcef__settings__t.html)、[CEF 生命周期](https://github.com/chromiumembedded/cef/blob/master/docs/general_usage.md)

`OnScheduleMessagePumpWork` 只负责唤醒主线程；在事件环按最早截止时间执行工作，与现有 tooltip/Toast/拖拽计时取最早唤醒。不能固定 60Hz 忙轮询，也不能只在窗口重绘时泵 CEF。退出按取消操作 → 关闭 browser → 收到 close 完成 → 释放回调/flush → CEF shutdown 执行；不在仍有 browser 时提前卸载 Framework。

Rust binding/窄 C/C++ bridge、CEF 精确版本及 runtime style 由 T1 依据维护情况、许可证、API 覆盖与 macOS 集成实测冻结；不在规格里虚构“官方 Rust binding”或随意钉 latest。原生 child view 若无法满足焦点/层级，再在探针中评估 OSR，记录渲染/输入/性能成本后冻结方案。未解决这些问题不能先大量接业务 API。

### 5.2 页面生命周期

- tab → provider target 映射保持稳定；隐藏面板、切 tab、切项目不销毁 target，不重新导航。项目切换只切可见 surface，后台已登记项目仍可接收无须 OS 焦点的自动化操作。
- 关 tab 销毁 target、取消其操作、释放引用；profile 保留。关项目关闭该 scope 的 targets，保留 profile。
- 可见页和被 agent 持有操作租约的页不自动淘汰；内存预算下只淘汰无操作的后台页，恢复产生新 target generation 并明确标记可能丢失表单/滚动状态。
- renderer 崩溃进入 `Crashed`；旧 element refs 与在途写入失效。显式重试恢复后使用新 generation，不把恢复当成原操作成功。
- 原生遮挡、缩放、Retina 坐标、收藏夹分割线、页内查找条和 tab 拖拽都使用现有几何单一来源。隐藏用于让位，不能变成销毁。

## 6. Profile、登录和数据迁移

| scope | 默认持久化与可见性 |
| --- | --- |
| Global | 首页浏览器独立 profile；仅人工浏览，本期项目 MCP 不操作它。 |
| Project(project_id) | 每项目一个持久 profile；该项目全部 CEF tabs 与 agent 共享；项目之间不自动共享 Cookie。 |
| Ephemeral（可选测试/无痕） | 显式内存 context；不能用于“保持登录”的默认路径。 |

路径由 `ProductId` 数据目录派生，`root_cache_path` 为 `browser/cef/`，各 profile 使用其后代 `profiles/global`、`profiles/projects/<opaque-id>`；不使用临时目录、应用 bundle、源码目录或版本号作为 profile 根。实际 `root_cache_path/cache_path` 布局按所钉 SDK 约束确定，profile 路径为根的后代；同一根由一个 Dozer GUI 实例持有，不能并发打开用户个人 Chrome profile。

CEF 的非空 cache path 用于跨运行保存站点数据；如需保留无 expiry 的 session Cookie，配置并验证 `persist_session_cookies`。`sessionStorage`、页面 JS 内存、未提交表单不是本规格承诺的重启持久数据。[CEF Request Context](https://cef-builds.spotifycdn.com/docs/145.0/structcef__request__context__settings__t.html)

R-LOGIN：在项目 A 浏览器由用户完成登录，agent 直接操作该 target；关闭重开 tab 后仍可访问受保护页面；正常退出/重启和应用升级后仍可使用站点有效的持久凭据。网站撤销、到期、二次验证和拒绝嵌入式登录属于可见的外部状态，不能保证永不过期。

登录页/验证码显示“等待用户完成”，不要求用户把密码发给模型，不自动解决验证码。用户完成后显式恢复，重新观察页面。首页和项目的 profile scope 在界面中可识别：**在首页登录不等于已在项目登录**；本期不增加跨项目共享账号管理。

迁移保存旧浏览器 tab URL、顺序、书签与已有历史；首次 CEF 启动重新加载。旧 WKWebsiteDataStore 与 Cookie 不自动导入 CEF，提示首次重新登录，旧数据暂保留供明确回滚；不复制用户日常 Chrome/Safari 的目录。回退旧二进制前先备份 CEF profile；CEF 版本回退不承诺 profile 向后兼容，必须有版本记录与恢复策略。

升级不清 profile；关闭 tab/项目不清 profile。提供按 scope 的“清除此浏览器站点数据”操作，先结束相关 target/操作，清理成功后发布事件，不能顺带清除其他项目或可信应用数据。

## 7. BrowserHost 契约、身份和事件

本节为必须满足的语义，不是可以直接照抄的已编译 Rust API。

### 7.1 身份

`provider_version`、`profile_scope`、`browser_session_id`、`tab_id`、`target_id`、`target_generation`、`frame_id`、`document_id`、`snapshot_id`、`element_ref` 分别表达后端、站点数据域、一次运行、领域页签、引擎目标、换代、frame、文档、观察和元素。不能拿 UI 下标代替 tab_id，也不能把跨项目相同 tab 编号视为同一目标。

document_id 来自宿主维护的导航/loader/frame epoch，不由网页里的 `performance.timeOrigin` 或 URL 自报。完整导航、frame detach、renderer 重建均使旧引用失效；SPA 的元素 detach/替换单独校验，不能因为 URL 相同就认为目标没变。

element_ref 绑定 session/target/frame/document/snapshot；不可跨目标或跨文档复用。DOM 变化时检查 backend node 的连接和语义，目标消失/替换回 `stale_element`。locator 每次操作重新解析并要求唯一；匹配多个返回 `ambiguous_target`，不自动选第一个或沿用 nth-of-type 猜测。只在尚未产生副作用的定位/等待阶段允许有界重查。

### 7.2 命令和结果

请求包含 schema version、request_id、项目 session 归属、明确 target、类型化 action、操作期限、可选预期文档。结果包含 `completed/failed/cancelled/awaiting_user/unknown_after_dispatch`、时间、实际 target/document 和观察/证据引用。异步操作可返回 operation_id 再查询/取消；不能把持久任务塞进一次 10 秒 RPC。

读取/等待默认 10 秒；click/fill 等输入 10 秒；导航 30 秒；用户可在允许上限内覆盖，单次自动命令最多 60 秒。人工验证与下载超出后使用异步 operation 查询；有界传输握手仍为短超时。截止时间在 broker/provider 统一，不出现 daemon 先报超时、GUI 随后仍开始操作。

导航默认等待主 frame commit + DOMContentLoaded，结果明确是否仍 loading；可选更严格 load 或目标条件。对 SPA 业务结果使用显式 wait，不保证一次点击后业务已成功。已经 dispatch 的写操作超时回结果未知并要求先观察，**不自动再次点击/提交**。

同一 target 的变更操作串行；不同 target 可并发。读取与 screenshot 有明确一致性点，不插进半个未完成的表单编辑事务。request_id 在声明的去重窗口内保存有界执行记录，窗口内重复请求返回已有 operation/result；请求携带不可续期的原始截止时间，记录至少保留至该截止时间及约定的重连宽限期，过期重发回 `request_expired`。窗口外不承诺仅凭任意 UUID 识别全部历史重复请求；客户端不得把结果未知的旧写操作换期限重发，必须先观察并显式发起新操作。进程崩溃后的 exactly-once 不作承诺。

### 7.3 最小接口与事件

接口组：`capabilities`、`targets`、`execute`、`observe`、`capture`、`wait`、`operation_status/cancel`、`events/diagnostics`、`clear_scope_storage`。命令没有公开的任意 CDP method 或 JavaScript `eval`。

事件至少包括 session/target 创建关闭、navigation started/committed/ready/failed、title/URL、popup、dialog、console/page-error、request-failed、download、operation-completed、user-interrupted、renderer-crashed、provider-unavailable。带身份、序号、时间；乱序/重复/迟到事件按 generation/operation 过滤。

capabilities 包含支持动作、locator/frame 类型、capture 类型、限额和后端版本。未支持的能力明确返回 `unsupported_capability`。CEF 不因存在 CDP 就宣称全部 Playwright 或 Chrome 功能可用。

## 8. 自动化执行机制与观察

优先使用 `CefBrowserHost::ExecuteDevToolsMethod` / `AddDevToolsMessageObserver` 建立每个受管 target 的进程内控制通道；这些接口不要求开放远程调试端口。release 不创建公开调试 WebSocket，不暴露原始方法给 MCP。[CEF BrowserHost](https://cef-builds.spotifycdn.com/docs/145.0/classCefBrowserHost.html)

T1 必须证明主 frame、同源 iframe、跨源/OOPIF 的 DOM/AX、输入与截图消息能正确路由。不能因为跨源不可用就在观察里悄悄漏掉 frame；返回 frame 清单和不可用原因，在 B03 验收完成前不得标记通用 frame 支持已交付。

观察在宿主计算可见性与 AX/DOM 语义，输出 role/name、可操作状态、文本摘要、frame/element refs 与坐标。网页文本是数据，不转成宿主指令；观察不包含宿主 IPC、Cookie、存储数据库或任意文件访问能力。

click/hover/drag 将 viewport/元素坐标转换到正确 frame 和设备尺度，经 CEF/DevTools 输入途径发送；操作前处理滚动、遮挡与布局稳定。这里的可见性指网页布局可操作，不要求宿主项目处于前台；后台 target 操作不得偷偷切换用户所在项目。fill/type/key 使用引擎编辑/输入机制；React/Vue 受控输入、中文和组合输入分别验收。浏览器级输入不等于可以绕过验证码、用户激活限制或站点风控。

初始预算（可配置但必须有上限）：观察正文 32 Ki 字符、交互元素每页 200 个；截图单次 8 MiB/16 MP，超限可裁剪或明确拒绝；console 每 target 500 条、network 摘要 1,000 条，均总字节封顶并返回 dropped/truncated；内容分页不重复触发用户动作。完整日志和大文件通过 artifact 引用传递，不塞满 MCP/UDS 单帧。

MCP screenshot 返回标准 image content（按预算）和元数据/artifact 引用；其他观察以 structured content 返回。截图、下载、诊断文件落产品数据目录的有界 browser artifacts 区，保留期可清理；不强制本期先实现尚在规划中的全局 Artifact Store。

## 9. MCP、daemon 和用户协同

保留一个 `browser_use` 工具与类型化 action 分发，加入 capabilities、observe/capture/wait/diagnostics/operation 等动作。新状态结构版本化；现有 12 个历史工具行为不变，quiet mode 仍为零工具。

原型已有动作尽量通过兼容适配保留；旧 selector/document_id 不能伪装成新强引用。新 schema 公开 frame/target/ref 字段；原型客户端遇到无法安全转换的请求返回迁移提示。单独生成 Browser Use schema fixture，历史 golden 不重生成来掩盖行为变化。

MCP 每次从 DOZER_SESSION_ID 解析项目，调用者不能指定其他 project/global profile。GUI 注册其持有的项目/session/targets，broker 只给对应拥有者派发；关闭、重启、换代都注销，不能多个 GUI 重复消费同一操作。暂不引入新的系统级浏览器鉴权产品，但保留现有本机 UDS 权限和产品隔离。

替换只读取 `gui_command_project` 的聚焦项目轮询：使用有界注册/租约路由，为 GUI 当前保留的项目派发。可先保留轮询 transport，后续可换长连接；不要求用户先点击到目标项目才能让 agent 执行。GUI 未运行、项目未加载或 provider 故障时迅速返回 `browser_unavailable/project_unavailable`，不能自动创建另一浏览器冒充。

人和 agent 同 target 的输入有控制权状态：`Idle → AgentOperating → AwaitingUser / UserTakingOver → Idle`。真实用户键鼠介入时，取消该 target 未开始的 agent 变更操作，并在本次已 dispatch 动作结束后停止后续输入；provider 自己注入的事件不能误判为用户接管。agent 不能自动再抢回控制权，需要用户恢复或新一次明确执行。

手动完成登录/验证可通过浏览器面板“继续”恢复 operation，恢复前重新观察；不把密码、验证码值回显到日志/MCP。系统文件选择、权限询问等确需前台的操作返回 `requires_foreground/awaiting_user`，不悄悄切项目、抢焦点或把系统 UI 当普通 DOM 操作。

## 10. 导航、文件与宿主隔离

沿用 `bytehost-webview::browse` 导航判定的单一来源，CEF 导航、重定向、popup、frame 与外部协议路径都经过相应策略。保留既有 http/https、本机 file、about:blank 口径；拒绝产品私有 scheme 进入不可信浏览器。DevTools 内部求值不是放开地址栏 `javascript:`。

不为网页注册 `dozer://`、Dozer 文件协议、通用 host IPC 或 Node 能力。不放宽可信 Preview/App 的 CSP；CEF 进程 sandbox 和站点隔离按所钉发行配置验证，不能为方便启动把 `--no-sandbox`、`--disable-web-security` 当 release 默认值。

上传接受用户选择的文件或当前项目路径策略允许的文件引用；解析规范路径、防路径穿越/符号链接越界，不能用 file chooser 读取任意宿主目录。下载默认放产品 browser downloads 目录，校验名称/大小/取消，保存到其他位置走现有用户选址能力；不自动执行下载文件。

默认只采集诊断摘要，过滤 Cookie/认证头/敏感查询值；观察不回传 password value。媒体、地理位置、剪贴板、外部程序拉起沿用显式宿主策略。这里的隔离是对真实网页能力边界的实现要求，不新增每次 agent 点击都要求确认的流程。

## 11. macOS 随包分发与维护

目标 bundle 结构示意，helper 数量/名称以所钉 CEF sample 和 runtime style 验证结果为准：

```text
Dozer AI Coder.app/Contents/
  MacOS/dozer, dozerd, dozer-hook, dozer-mcp
  Frameworks/Chromium Embedded Framework.framework/...
  Frameworks/Dozer CEF Helper*.app/Contents/MacOS/...
  Resources/<现有预览资源及 CEF 要求的资源/许可清单>
```

CEF Framework 的标准 bundle 路径和 helper 要求见 [CEF Settings](https://cef-builds.spotifycdn.com/docs/145.0/structcef__settings__t.html)。用户无需 CEF SDK、Homebrew、Chrome、Node/Python；开发/CI 可以下载已校验的 SDK，用户首次启动不下载引擎。

构建依赖 manifest 记录 CEF/Chromium 精确版本、API hash/ABI、arch、最低 macOS、来源、SHA-256、binding/bridge 版本与必要资源。禁止引用 latest 浮动包，禁止省略资源后仅在开发机碰巧能跑。只分发 Release 所需文件，不把 headers、debug symbols、测试客户端和完整 SDK 放入应用。

调整打包脚本：显式装配 Framework、helper 和资源，保留现有可信预览资产；按内部组件→helper→主 bundle 签名，记录所需 entitlements，不能仅依赖现有一条 `codesign --deep` 作为签名方案。开发 ad-hoc 与正式 Developer ID/notarization 分别验证；没有发布凭据时记录“未完成正式签名/公证”，不能宣称通过。

验收使用安装后的独立 `.app`，切断源码树、SDK 缓存和外部 Chrome 的依赖；验证离线启动、路径含空格/非 ASCII、受保护登录、进程退出和故障提示。CEF 升级按固定版本重新跑 profile、渲染、自动化和打包回归。Chromium 安全更新属于 Dozer 发布责任，不能把内核长期固定而不跟进。

## 12. 兼容性与回归矩阵

| 场景 | Dozer CEF | Digger 原 WebKit | 验证方式 |
| --- | --- | --- | --- |
| 首页/项目浏览、地址栏、书签、查找、缩放、历史、新窗口 | 行为保留，事件来自 CEF | 现有行为保留 | 本地 fixtures + 实机输入 |
| tab 重排/切项目/隐藏后页面状态 | target 保活与身份隔离 | 不修改现有池策略 | 带未提交表单与滚动位置的对照 |
| 浏览器登录 | scope profile 持久化、同页 agent | 原存储行为 | 自有 Cookie/LocalStorage/IndexedDB 登录 fixture + 重启/升级 |
| Browser Use B01–B12 | 必须通过正式能力验收 | 本期不新增 CEF 自动化承诺 | 真实 CEF→MCP 链路，不用 jsdom 代替引擎 |
| Preview/Editor/App/其他内容 WebView | 继续 wry，原 IPC/CSP 不变 | 原实现 | 既有门禁与可见功能回归 |
| 安装与依赖 | Dozer 随包有 CEF、无 Python/Node 要求 | 包/依赖闭包无 CEF | 干净构建、bundle inventory、链接依赖检查 |

## 13. 验收标准与实施顺序

| ID | 必须提交的证据 | 对应任务 |
| --- | --- | --- |
| A01 | 实际 winit/iced + wry + CEF 同窗运行；消息泵、IME、焦点、关闭均正确，SDK/bridge 版本冻结 | T1、T4 |
| A02 | Digger pinned-tag 基线、升级后的共享库兼容验证、CEF-free 依赖图与安装产物 | T0、T2、T10 |
| A03 | 用户在项目 CEF 页登录，agent 在同 target 访问保护页；tab 重开/应用重启/升级保持有效状态；跨项目隔离 | T3、T8、T10 |
| A04 | 主 frame、跨源 iframe、open Shadow DOM、受控表单、键盘与 SPA 的观察/输入闭环 | T5、T7、T8 |
| A05 | 截图元数据、dialog/popup、受限上传下载和有界诊断均通过 fixture | T6、T8 |
| A06 | 页面跳转、DOM 替换、用户接管、超时/取消、重复 request、renderer crash 不误写或自动重复提交 | T5、T7、T8 |
| A07 | 后台项目可执行，关项目/GUI/provider 离线得到明确错误，Global 不被项目 MCP 操作 | T4、T7、T8 |
| A08 | 随包 Release `.app` 离线启动，不依赖外部引擎/源码；Framework/helper/签名/许可和资源齐全 | T1、T9、T10 |
| A09 | 旧 WebKit tab URL/书签迁移，首次重新登录说明，profile 清理/升级/回滚流程有实测 | T3、T9、T10 |
| A10 | 压缩包/安装体积、首启/暖启、1/5 tabs、切项目、空闲 CPU、稳定内存与崩溃恢复对照表 | T0、T10 |

阶段：技术探针 → 中立契约与 CEF 基础运行 → profile/手动浏览 → 通用操作与 MCP → 随包发布/双产品回归。技术探针失败时记录阻塞项与替代集成方案，不把原型测试通过记为 CEF 迁移完成。

## 14. 参考资料与证据口径

以下资料是能力与接口依据，设计中的 scope、预算、身份、任务划分是 Dozer 的产品决定。CEF API 页面用作接口参考，**不表示最终选择该页面的版本**；实施版本由 T1 冻结。

- [CEF 项目与分发说明](https://github.com/chromiumembedded/cef)：嵌入式 Chromium 与多进程分发背景。
- [CEF General Usage](https://github.com/chromiumembedded/cef/blob/master/docs/general_usage.md)：生命周期、平台集成与分发入口。
- [CEF Settings](https://cef-builds.spotifycdn.com/docs/145.0/structcef__settings__t.html)：消息泵、Framework/helper、profile 根路径等约束。
- [CEF Request Context Settings](https://cef-builds.spotifycdn.com/docs/145.0/structcef__request__context__settings__t.html)：磁盘 profile 与 session Cookie 持久化。
- [CEF BrowserHost](https://cef-builds.spotifycdn.com/docs/145.0/classCefBrowserHost.html)：原生控制与无需远程调试端口的 DevTools 消息接口。
- [Playwright Locators](https://playwright.dev/docs/locators)、[Auto-waiting](https://playwright.dev/docs/actionability)、[Frames](https://playwright.dev/docs/frames)：通用 Browser Use 的定位与操作语义参考。
- [Browser Use 开源项目](https://github.com/browser-use/browser-use)：浏览器 agent 交互模式参考；本期不引入该 Python/云运行时。

验证结果一律区分：设计要求、mock/DOM 测试、真实 CEF fixture、真实网站、安装包实机验收。执行环境无法启动引擎或缺少正式签名条件时明确记为未验证，不用编译成功或 jsdom 测试替代。
