# CEF 收口全量门禁记录（P6 任务 1）

- 日期：2026-12-06
- `git_commit`：`5b50f59af534ad799798a0c2ef1e87427e3d4bbf`（main）
- `git_dirty`：false（跑门禁前 `git status` 为空）
- 方式：在当前 checkout 里用独立 `CARGO_TARGET_DIR`（不是仓库的 `target/`）顺序运行。

## 门禁结果

| 门禁 | 命令 | 结果 | 通过/失败 | 归类 |
|---|---|---|---|---|
| fmt | `cargo fmt --check` | 通过 | - | - |
| clippy | `cargo clippy --all-targets` | 通过（退出 0，141 条告警行，归一后 125 条） | - | 相对 CEF 迁移前基线新增 9 条，见下「clippy 告警」 |
| clippy（cef-browser） | `cargo clippy --all-targets -p dozer-app --features cef-browser` | 通过（退出 0，122 条告警） | - | 见下「clippy 告警」 |
| 核心 crate 测试 | `cargo test -p dozer-browser-use -p dozer-core -p dozer-client -p dozer-mcp -p dozer-panel-browser -p dozerd` | 首跑失败，已排除（见下） | 首跑 1115 过 / 5 失败；补跑 `product_isolation` 5/5 通过 | 环境（非产品缺陷） |
| dozer-app 测试 | `cargo test -p dozer-app` | 通过 | 1144 / 0 | - |
| dozer-app 测试（cef-browser） | `cargo test -p dozer-app --features cef-browser` | 通过 | 1209 / 0 | - |
| i18n | `bash scripts/check-i18n.sh` | 通过 | - | - |
| 面板边界 | `python3 scripts/audit/check_panel_boundary.py` | 通过（205 refs / 5 files，基线未放宽） | - | - |
| 共享依赖 | `bash scripts/check-shared-deps.sh --offline` | 通过（0 阻断，0 警告） | - | 有一条 INFO：本地 main 领先 origin/main 158 个提交 |
| 日志来源 | `bash scripts/check-log-scope.sh` | 通过 | - | - |
| CEF 下载脚本 | `python3 -m unittest scripts/tests/test_cef_fetch.py` | 通过 | 8 / 0 | - |

## 失败分类：`dozerd` 的 `product_isolation`

首跑里 5 个用例失败，全部在 `crates/dozerd/tests/product_isolation.rs`：

- `sigterm_and_sigint_reap_sessions_and_release_socket_lock`
- `second_daemon_on_the_same_root_exits_without_touching_data`
- `app_host_is_unavailable_when_the_feature_is_off`
- `isolated_roots_sockets_and_dbs_do_not_overlap`
- `events_do_not_cross_between_two_daemons`

原因：这组测试按固定位置 `<仓库根>/target/{debug,aarch64-apple-darwin/debug}/examples/product_daemon` 找示例二进制；本次用了独立 `CARGO_TARGET_DIR`，那里没有这个二进制，所以 panic「找不到 product_daemon 示例二进制」。这是环境问题，不是代码缺陷。

验证：在同一个独立目录里 `cargo build -p dozerd --example product_daemon`，再用 `CARGO_BIN_EXE_product_daemon` 指向 `target/aarch64-apple-darwin/debug/examples/product_daemon` 重跑 `cargo test -p dozerd --test product_isolation`，5/5 通过。

后续建议（未做）：测试里的二进制查找没有读 `CARGO_TARGET_DIR`，用独立 target 目录的人会反复踩到。是否改，另行决定。

## clippy 告警（与 CEF 迁移前基线对照）

基线：`236c2171`（2026-11-14，`6eb49ffc` 的父提交，即「embed CEF backend」之前）。在临时 worktree 里用独立 target 目录跑 `cargo clippy --offline --all-targets`，退出 0。

对照方法：把每条告警归一成「告警标题 + 所在文件」（去掉行号），分别对基线和当前（`5b50f59a`，默认 feature）取多重集合，求差。基线 116 条，当前 125 条；基线里有、当前没有的为 0 条，当前新增 9 条。

注意：原始 `^warning` 行数（基线 130、当前 141）还含各 crate 的汇总行（`generated N warnings`），所以和归一后的 116/125 不同；原始行数差 11，归一后新增 9，多出的 2 是新增告警所在 crate 的汇总行。以归一后的 9 条为准。

| # | 告警 | 位置（当前） | 说明 |
|---|---|---|---|
| 1 | `large size difference between variants` | `crates/dozer-app/src/app/message.rs:20` | 新增的浏览器消息变体拉大了枚举 |
| 2 | 同上 | `crates/dozer-core/src/protocol.rs:26` | 同上，协议枚举 |
| 3 | 同上 | `crates/dozer-core/src/protocol.rs:610` | 同上，协议枚举 |
| 4 | 同上 | `crates/dozerd/src/browser_v2_commands.rs:55` | v2 命令枚举 |
| 5 | `this let...else may be rewritten with the ? operator` | `crates/dozerd/src/browser_v2_commands.rs:309` | 风格类 |
| 6 | `unused import: AgentState` | `crates/dozer-app/src/extensions/browser.rs:45` | 死导入 |
| 7 | `unused variable: browser_native` | `crates/dozer-app/src/platform/window_events.rs:4183` | 默认 feature 下未用 |
| 8 | `variants BrowserCefPump and BrowserV2ResultReady are never constructed` | `crates/dozer-app/src/app/message.rs:262` | 默认 feature 下未构造 |
| 9 | `method navigate is never used` | `crates/dozer-app/src/browser_native.rs:325` | 默认 feature 下未用 |

归类：9 条全是 CEF 迁移期间引入的新增，不是既有告警。其中 #7、#8、#9 以及 #6 疑似只在默认 feature（没开 `cef-browser`）下才是死代码，需要核对 `cef-browser` 下是否仍告警；`cef-browser` 下的 122 条本次没有单独做基线对照（基线没有该 feature）。

裁决：本次**没有修复也没有放宽**，按计划「新增失败必须修复或明确裁决为已知」留待决定。这些都是 warning，不影响门禁退出码。建议至少处理 #6、#7、#9（死代码/死导入，改动小）；#1–#4 要先量一下变体大小再决定是否装箱，#8 要确认是否应该用 `#[cfg(feature = "cef-browser")]` 限定。

### 死代码告警处理（2026-12-06）

上表 #5 之外的死代码/死导入已处理（#6–#9），另外顺带消掉了 #1 里 `message.rs` 那一条：

- `AgentState` 的重导出加 `#[cfg(feature = "cef-browser")]`（只有 `app/update.rs` 的接管映射用，且该处本来就受 cfg 限定）。
- `window_events.rs` 解构里的 `browser_native` 加 `#[cfg(feature = "cef-browser")]`（只有 CEF 的关闭路径用）。
- `Message::BrowserCefPump`、`Message::BrowserV2ResultReady` 两个变体，以及 `update.rs` 里的匹配分支、`window_events.rs` 里的 `BrowserV2ResultReady` 处理块，都限定在 `cef-browser` 下（构造它们的 `cef.rs` 本来就只在该 feature 下编译）。
- 删除 `BrowserNative::navigate`（`cef-browser` 下也没有调用点，是真死代码）。
- `message.rs` 的「枚举变体大小悬殊」告警随两个变体限定到 CEF 后在默认 feature 下消失。

复测（独立 target 目录）：

| 项 | 结果 |
|---|---|
| `cargo clippy --all-targets` | 退出 0，告警行 141 → 136；逐条比对，消失 5 条（#1 的 `message.rs` 那条、#6–#9），新增 0 条 |
| `cargo clippy --all-targets -p dozer-app --features cef-browser` | 退出 0，122 → 122；原「`navigate`、`cef_next_wake`、`cef_targets`（、`generation`）从未使用」两条各去掉 `navigate`，剩余项一样 |
| `cargo test -p dozer-app` | 1144 / 0 |
| `cargo test -p dozer-app --features cef-browser` | 1209 / 0 |
| `cargo fmt --check`、`check-log-scope.sh` | 通过 |

### 剩余告警处理（2026-12-06，第二轮）

- `dozerd` 的 `Enqueue::Completed` 装箱（内部类型，调用点 2 处）；`browser_v2_commands.rs` 的 `let...else` 改成 `?`。
- `dozer-core/src/protocol.rs` 的 `Request::RunBrowserV2.request`、`Request::ReportBrowserV2Result.result`、`Reply::BrowserV2Result.result` 装箱，去掉原先的 `#[allow(clippy::large_enum_variant)]`。线上 JSON 不变（`Box` 对 serde 透明）；调用点只在 `dozerd/src/server.rs` 和 `dozer-client/src/lib.rs`。装箱前查过外部仓库：digger 钉在不含 `BrowserV2` 的旧 tag `libs-2026-11-04a`，v8agent、bytehost、byteui、bytegit 均不引用这些变体，没有破坏面；digger 以后升级 tag 时若使用这三个变体，需按 `Box` 构造/解引用。
- `cef-browser` 下确认为死代码并删除：`BrowserNative::cef_next_wake`、`cef_targets`，`CefBackend::navigate`、`navigate_first`、`next_wake`、`targets`、`pump`，以及只被它们读写的 `pump` 字段（调度回调现在只发 `BrowserCefPump` 消息，事件环靠 `cef_timed_poll_interval` 和 `poll()` 里的泵，没有读过那个截止时间）和随之未用的 `TargetInfo` 导入。
- `BrowserNative::generation` 只被 `not(cef-browser)` 的两个测试使用，改为 `#[cfg(all(test, not(feature = "cef-browser")))]`。

复测（独立 target 目录，归一后按「标题 + 文件」比较）：

| 项 | 结果 |
|---|---|
| 默认 feature `cargo clippy --all-targets` | 退出 0；125 → 116 条，相对本次初测新增 0 条；**与 CEF 迁移前基线（116 条）数量相同**，逐条比对相对基线的新增已清零 |
| `--features cef-browser` | 退出 0；116 → 110 条（初测 122 行口径），新增 0 条 |
| `cargo test`（核心 6 crate，含 `product_isolation` 用 `CARGO_BIN_EXE_product_daemon` 指到独立 target） | 1136 / 0 |
| `cargo test -p dozer-app` | 1144 / 0 |
| `cargo test -p dozer-app --features cef-browser` | 1209 / 0 |
| `cargo fmt --check`、`check-log-scope.sh`、`check_panel_boundary.py` | 通过 |

### `cef-browser` 下的告警处理（2026-12-06，第三轮）

目标：`cef-browser` 构建里比默认构建多出来的告警（`dozer-app`，按「标题 + 文件」比较）清零。初测时有 16 条，逐项如下：

- **`browser_native.rs` / `automation.rs` 的 `unreachable statement`、`unneeded return`、`unused variable (generation/proxy)`**：根因是用 `#[cfg(cef)] { …; return …; }` 后面再接 wry 代码的写法，CEF 构建里后半截是死代码。改成 `#[cfg(cef)]` 与 `#[cfg(not(cef))]` 两个互斥分支，`sync` 的 wry 部分抽成 `sync_wry`。
- 上一步暴露出 wry 专用的东西在 CEF 构建里是死的，一并加 `#[cfg(not(feature = "cef-browser"))]`：站点 UA（`BAIDU_USER_AGENT`、`site_user_agent`、`configure_site_user_agent`）、宽度适配（`MEASURE_WIDTH`、`WidthMeasured`、`FitRequest`、`fit_scale`、`fit`/`width_measured`/`next_fit` 字段、`measured_scale`、`apply_width`、`Message::BrowserWidthMeasured` 及其两处处理）、`LogicalRect`/`WebNav`/`WebTabSpec`/`HashMap` 导入。对应的 3 个 wry 专用测试里，2 个（Baidu UA、`fit_width_shrinks…`）在 `cef-browser` 下不再编译，所以该 feature 下测试数 1209 → 1207。
- **`Message::BrowserV2ResultReady`**：`cef-browser` 下又冒出「枚举变体大小悬殊」（896 字节），改为 `Box<BrowserResultV2>`，构造点在 `cef.rs`、`cef/timed.rs`，消费点在 `window_events.rs`。
- **`native_ids` 未使用（行为修复，不只是清告警）**：`CefBackend::cancel_pending` 算出了该 tab 上还在等待的 `pending_native`（v2 原生 observe）列表却没遍历，其余各类待处理请求都会在 tab 关闭/崩溃时立刻以 `TargetUnavailable` 结束。现在补上同样的处理，observe 不再挂到超时才报「Observation expired」。**没有新增测试**，只做了编译和既有测试验证。
- 其余：`PendingNativeInput.context_id`（只写不读，已删）、2 处 `unnecessary unsafe`（objc2 已是安全调用，去掉 `unsafe`）、4 处 `let…else` 改 `?`、3 处可折叠的 `if`、2 处多余借用、`if id == "fast" {30.0} else {30.0}`（测试里的两个相同分支）、未用的 `BrowserErrorV2` 导入。

复测（独立 target 目录）：

| 项 | 结果 |
|---|---|
| `cargo clippy --workspace --all-targets`（默认） | 退出 0；116 条，相对 CEF 迁移前基线新增 0 条 |
| `cargo clippy --all-targets -p dozer-app --features cef-browser` | 退出 0；80 条，其中比默认构建多出来的 0 条（剩下的都是默认构建里也有的、与 CEF 无关的既有告警） |
| 核心 6 个 crate 测试 | 1136 / 0 |
| `cargo test -p dozer-app` | 1144 / 0 |
| `cargo test -p dozer-app --features cef-browser` | 1207 / 0 |
| `cargo fmt --check`、`check-log-scope.sh`、`check_panel_boundary.py` | 通过 |

## 依赖闭包检查

`cargo tree -p <crate> -e normal | grep -i -E "cef|bytehost-browser-cef"`：

| crate / 配置 | 结果 |
|---|---|
| `dozer-core` | 无输出（符合预期） |
| `dozerd` | 无输出（符合预期） |
| `dozer-mcp` | 无输出（符合预期） |
| `dozer-browser-use` | 无输出（符合预期） |
| `dozer-client` | 无输出（符合预期） |
| `dozer-panel-browser` | 无输出（符合预期） |
| `dozer-app` 默认 feature | 无输出（符合预期） |
| `dozer-app --features cef-browser` | 出现 `bytehost-browser-cef v0.1.0`（bytehost `v0.4.33`）及 `cef v156.6.0+156.0.30`、`cef-dll-sys`（符合预期：只有该 feature 才引入） |

## 结论

- 全部门禁通过，唯一一次失败（`product_isolation`）已确认是独立 target 目录造成的环境问题，补跑通过。
- clippy 与迁移前基线对照完成：初测新增 9 条 warning，均出自 CEF 迁移；已全部处理（装箱 1 处、`?` 1 处、协议枚举 3 个字段装箱、其余删除或限定 cfg），默认 feature 下告警数回到基线 116 条。
- `cef-browser` feature 下的告警没有基线可比，未做对照。
