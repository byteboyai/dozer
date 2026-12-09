# Digger CEF-free 核验（只读）

日期：2026-12-06。计划：`docs/superpowers/plans/2026-12-05-cef-p6-closeout-and-digger-cef-free.md` Task 2。

**结论：CEF-free 成立（在 Digger 当前 HEAD 钉住的依赖上）。** 行为基线（Step 5）未做，见末节。

## 方法与口径

- Digger HEAD：`fbfd07f2481aa4b1465137446a6628767bb0612c`（`fix(todo): scale panel header padding with icon size`，Digger 0.1.7）。`git -C ../digger worktree add --detach /private/tmp/digger-verify <HEAD>`，核验结束后移除；Digger 原仓库工作区没有被修改、没有留下文件。
- 钉住的依赖（`Cargo.toml`）：bytehost `v0.4.23`、byteui `v0.5.2`、bytegit `v0.9.2`、Dozer 库 `libs-2026-11-04a`。
- **没有本地 patch**：Digger 的 `.cargo/config.toml`（被其 `.gitignore` 忽略）在原仓库里存在，内含指向 `/Users/…/dozer/crates/*` 的 `[patch."https://github.com/byteboyai/dozer"]`；worktree 取的是已提交树，不含该文件（`ls .cargo` 不存在），所以核验用的是已发布 tag，不受 Dozer 本地改动影响。原仓库里该文件与它未提交的 `Cargo.lock` 改动属于 Digger 的 agent，我没有碰。
- 独立 `CARGO_TARGET_DIR=/private/tmp/digger-verify-target`，没有 `--locked`（见「发现」）。
- 原始输出在 `/private/tmp/dozer-i-evidence/`（`digger-cargo-tree-workspace.txt`、`digger-otool.txt`、`digger-bundle-list.txt`），不提交。

## Step 2 依赖图

`cargo tree --workspace -e all`（含 dev/build 依赖）与逐包 `cargo tree -p <pkg> -e all`：

| 包 | 行数 | `cef\|chromium`（忽略大小写）命中 |
|---|---|---|
| digger-desktop | 11538 | 0 |
| digger-app-host | 482 | 0 |
| digger-mcp | 1421 | 0 |
| diggerd | 1084 | 0 |
| digger-hook | 86 | 0 |
| digger-editor / digger-store / digger-paths | 65 / 381 / 118 | 0 / 0 / 0 |
| 整个 workspace | — | 0 |

- `Cargo.lock` 里匹配 `cef` 的 12 处全是 checksum 十六进制子串，没有任何包名含 cef。
- `cargo tree -p digger-desktop -i bytehost-browser-core` 报「package ID specification did not match any packages」：**钉住的 bytehost v0.4.23 里根本没有 `bytehost-browser-*` 包**（计划的「若存在」分支）。Digger 的 `bytehost-*` 依赖清单：apps、chrome、client、core、desktop、git-accounts、panel、settings、settings-ui、webview。

**前向检查（Digger 将来重钉到 CEF 迁移后的版本时）：**
- Dozer 本 worktree（a726046b）上，Digger 消费的 Dozer 库（dozer-model/services/panel-usage/todo/conversations/browser/group-chat/project/files/preview/host/term/agent、dozer-core、dozerd、dozer-hook、dozer-client、dozer-mcp，另加 dozer-browser-use）`cargo tree -e normal` 的 `cef|bytehost-browser-cef` 命中全是 0（`dozer-git-runtime`/`dozer-store-project`/`dozer-file-io` 未单独测）。
- 只读检查 `../bytehost`（最新 tag v0.4.33，HEAD 1be4883）：没有任何 crate 的 Cargo.toml 依赖 `bytehost-browser-cef`（只有它自己的清单出现该名字），Digger 使用的 bytehost 包都不拉 CEF。**这是对未来重钉的预期，不是对当前已钉版本的结论。**

## Step 3 构建与测试

`cargo test -p digger-desktop`：**825 通过，0 失败，1 忽略**（lib 818 + 1 ignored，conversations_fixtures 2，preview_assets_smoke 1，todo_mcp_visible_in_panel 1，todo_panel_daemon 3，digger bin/probe 0，doc-tests 0）。无失败可归类。

## Step 4 产物核验

`scripts/package-macos.sh release`（release，2m31s；打包到 target 目录下，没有替换任何已安装的 App）→ `Digger AI Creator.app`，ad-hoc 签名、`Identifier=ai.byteboy.digger`。

- Bundle 共 364 个文件，`Contents/` 只有 `_CodeSignature`、`Info.plist`、`MacOS`、`Resources`——**没有 `Frameworks/` 目录**。`MacOS/` 只有 `digger`（49,954,448 B）、`diggerd`、`digger-hook`、`digger-mcp`。体积 96,280 KB（`du -sk`）。
- `find . -iname '*cef*' -o -iname '*chromium*' -o -iname '*helper*'`：0 项（没有 CEF Helper app、没有 libcef、没有 Chromium Embedded Framework）。
- 对整个 bundle `grep -a -i -l "Chromium Embedded"`：无文件命中；四个二进制 `strings | grep 'Chromium Embedded|libcef|cef_sdk|CEF Helper'` 均为 0。
- `otool -L` 四个二进制的完整链接清单：`digger` 链接 AppKit、ApplicationServices、Carbon、CloudKit、ColorSync、CoreData、CoreFoundation、CoreGraphics、CoreImage、CoreServices、CoreText、CoreVideo、Foundation、Metal、QuartzCore、Security、**WebKit**（`/System/Library/Frameworks/WebKit.framework/Versions/A/WebKit`，仍是 WebKit）、libobjc、libz、libiconv、libSystem；其余三个只有 CoreFoundation/CoreServices/Security/Foundation 与 libSystem/libiconv/libz/libobjc。清单中 cef/chromium 命中 0。
- 没有 SDK 下载痕迹（无 `cef-sdk` 缓存路径字符串）。

## 发现（交用户决定，我没有动）

1. Digger **已提交的 `Cargo.lock` 过期**：`digger-desktop` 的依赖里缺 `block2 0.6.2`，在 HEAD 上构建时 cargo 自动补了一行（只发生在我的 worktree 副本里）。`--locked` 构建会失败。与 CEF 无关，但发版前应该由 Digger 的 agent 提交 lock。
2. 原仓库工作区有未提交的 `Cargo.lock` 改动（11 增 37 删：去掉了 git `source` 行，是本地 `[patch]` 联调的副产物）和被忽略的本地 `[patch]` 配置，指向 Dozer 主工作树。这是 Digger 联调状态；用它构建出的产物不能当作「已发布依赖」证据——这也是本核验用 HEAD 的干净 worktree 的原因。
3. Digger 钉的是 CEF 迁移**之前**的 bytehost/Dozer 库版本，因此「CEF-free」目前是「没有迁移进来」而非「迁移后验证」。下次 Digger 重钉 bytehost/Dozer 库 tag 时需要重跑本核验（命令见上）。

## Step 5 行为基线（人工，2026-12-09）

被测：Digger 升级到 Dozer `libs-2026-12-09a` + bytehost `v0.4.34` 后的包（`d3c3a74`，干净克隆、无本地 patch、
ad-hoc 签名，用用户的真实数据运行）。之后的修复包见下。用户逐项回报，没回报的记「未测」。

| # | 步骤 | 期望 | 结果 |
|---|---|---|---|
| 1 | 打开 Digger 浏览器面板，输入一个 https 页面 | 页面渲染，标题更新 | 通过。另提体验需求：打不开页面的提示现在在页签栏上方的红字条里，用户希望显示在网页内容区（Digger 原有设计，非退化，未做） |
| 2 | 打开本地 `localhost` 页面 | 渲染正常 | 未测（只试了没有服务的 `https://localhost`，得到预期的失败提示） |
| 3 | 登录一个站点，关闭并重开 tab | 登录保持 | 未测 |
| 4 | 退出并重启 Digger | 登录保持 | **通过**。起初记为失败：登录后约 30 秒内退出，WebKit 的 cookie 来不及写盘。复核：GitHub 持久 cookie（`user_session`，到期 12-23）写入 `WebsiteDataStore/bytehost-browser`，跨两次重启仍在，重启后打开 GitHub 仍登录 |
| 5 | 新建多个 tab、前进后退刷新 | 正常 | 未测 |
| 6 | 活动监视器查看进程 | 只有 Digger 与 `com.apple.WebKit.*`，无 CEF Helper | 通过：Digger 名下只有它自己、`diggerd`、4 个 WebKit 服务；无 CEF 进程 |
| 7 | 书签（全局/项目）增删 | 正常 | **失败，已修**：星标增删写库正常，但书签侧栏一片空白。原因见下 |

### 发现与处理

1. **共享面板 `view` 的第三个参数从「侧栏占比」改成「侧栏像素宽度」，类型同为 `f32`，编译不报错。**
   Digger 仍传 0.72，侧栏被画成 0.72 像素宽。Digger 的网页几何改为像素宽度，视图与原生摆位共用
   `sidebar_width`（`6c7df1e`，CI 通过）。教训：共享库改参数语义而类型不变，只靠编译发现不了，升级后必须启动界面。
2. 升级要求 Digger 适配两处编译错误：`McpFeatures::browser`、`BookmarkService` 新增三个浏览历史方法（Digger 用空实现）。
3. 用户新需求：星标在项目里应加到**本项目**收藏。共享面板改为项目里加项目收藏、首页仍加全局（Dozer 行为同样变化，
   `b2e577b8`，tag `libs-2026-12-09b`）。
4. 用户新需求：Ctrl+加/减/1 整个界面缩放（Digger 原来没有）。照 Dozer 的键位与步长实现（`c4fe3b1`）。
   已验证（2026-12-09，用户）：Ctrl 加/减/1 缩放正常；放大 6 次后落盘 `1.7715611`，重启后仍是放大的；终端里按
   Ctrl 加/减不漏字符。网页里的文字也跟着放大（用户确认）。Digger 没有 Dozer 那样对每个网页视图单独设置缩放的
   代码，我原先推测页面文字不会变，实测推翻了这个推测；原因没有查，不影响使用。
5. 用户体验需求：打不开页面的提示显示在网页内容区。改为整块错误页盖住网页区域，网页同时停放；换页签、导航、
   页面加载成功或点「关闭」时消失（`8d9c071`，用户逐项验过 7 种情形，CI 通过）。
6. 复测中遇到百度首页空白：命令行直接取 `https://www.baidu.com`，返回的是把 `https://` 改写成 `http://` 的跳转
   脚本（3 次中 3 次），`http://` 本身正常；`Info.plist` 已允许明文，Digger 不拦；example.com、GitHub 等站点
   正常。本机还开着 127.0.0.1 系统代理。疑为站点或代理行为，没有旧版 Digger 的对照，未追查。
7. 用户反馈 Digger 浏览器加载速度不如 Dozer 的浏览器：引擎不同（WebKit 对 Chromium），没有计时数据，未处理。
8. 打包 `target` 里的 `artifacts/panel-corners` 渲染图是 CI 步骤的产物，不要用 `git add crates` 提交。

## 清理

`git -C ../digger worktree remove --force /private/tmp/digger-verify`（`--force` 因为 worktree 副本里 cargo 改了 Cargo.lock）；`/private/tmp/digger-verify-target` 保留为证据，可删除。
