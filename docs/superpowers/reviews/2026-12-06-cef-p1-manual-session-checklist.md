# P1 人工验收会话步骤清单（G1 / G2 / 目视项）

对应计划：[P1](../plans/2026-12-05-cef-p1-g1-g2-acceptance-and-profile.md) 任务 1–6。
表格里每一步的「期望」不得改；「结果」只填 `通过` / `失败` / `未测`，未测不能当通过。
这份清单只是把计划里分散的人工步骤按操作顺序排好；G2 的逐项期望以
[G2 人工矩阵](2026-12-05-cef-g2-manual-matrix.md) 为准，结果直接填在那份文档里。

预计用时：约 60–90 分钟，需要你在桌面前（IME、焦点、系统对话框、Keychain 授权都不能用脚本代替）。

## 0. 准备（约 10 分钟，可先做）

| # | 操作 | 期望 | 结果 |
|---|---|---|---|
| 0.1 | 确认 `git status` 干净、`git log -1` 是你要测的提交，记下 commit | 工作区干净（脏树不能当验收证据） | |
| 0.2 | 准备 CEF SDK：`export CEF_DIR=<含 Chromium Embedded Framework.framework 的目录>`（或 `CEF_PATH`，其下要有 `156.0.30/cef_macos_aarch64`） | 目录存在 | |
| 0.3 | 构建被测包：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 scripts/build-macos-app.sh release` | 产物在 `../target/aarch64-apple-darwin/bundle/macos/Dozer AI Coder.app`；不改版本号 | |
| 0.4 | 记录被测环境：路径、版本、commit、`git_dirty`、ad-hoc 签名、macOS 版本、显示（Retina/缩放），填进 G2 矩阵的「被测环境」表 | 表里无空白 | |
| 0.5 | 退出你日常使用的 Dozer（如果在跑），避免和被测实例争抢；`bash scripts/cef/check-exit-residue.sh` | 返回 0 | |

## 1. G1：真实 Keychain 下登录态跨重启（P1 任务 1，约 15 分钟）

| # | 操作 | 期望 | 结果 |
|---|---|---|---|
| 1.1 | 先自检：`python3 scripts/cef/run-b12-park-scope-acceptance.py --self-check` | 通过（只碰临时假 home，不碰真实 `~`） | |
| 1.2 | 跑 linked 模式：`DOZER_B12_KEYCHAIN=linked DOZER_B12_APP_ARGS="" python3 scripts/cef/run-b12-park-scope-acceptance.py` | 脚本起一个隔离 HOME 的 Dozer，HOME 里的 `Library/Keychains` 链到你真实的钥匙串；**首次会弹「Safe Storage」授权对话框，请点允许**；记录弹窗是否出现 | 2026-12-07：已跑，弹出授权框 |
| 1.3 | 看 `results.json` 与终端输出（证据目录 `/private/tmp/dozer-b12-park-scope-state-evidence`，或你设的 `DOZER_B12_EVIDENCE`）：`keychain_mode`、`git_dirty`、`cookie:present` 还是 `cookie:none` | `keychain_mode=linked` | `linked`、`git_dirty=false`、Cookie 保留，23/23 |
| 1.4 | 判读（见下表）并告诉我结果，我来补 2×2 表和 G1 裁决 | | 变量是隔离 HOME 无钥匙串；1.5 不需要；G1 待保护页项 |

判读：

| 现象 | 含义 | 下一步 |
|---|---|---|
| `cookie:present`，全部通过 | 变量是隔离 HOME 没有钥匙串，不是 ad-hoc 身份 | G1 的 Cookie 项可勾 |
| 仍 `cookie:none` | 变量是 ad-hoc 身份（钥匙串 ACL 绑定签名） | 做 1.5 |
| 授权被拒或没弹窗、没有结果 | 无结论 | 标「未测」，不要推断 |

| # | 操作（仅当 1.3 仍 `cookie:none`） | 期望 | 结果 |
|---|---|---|---|
| 1.5 | 在 `/Applications` 的已安装包上：登录一个保护页 → Cmd+Q → 重启 → 再访问保护页 | 与 2026-11-19 的通过点对账，看是否仍可复现 | |
| 1.6 | 若可复现通过 | 差异就是签名身份，要立项「Developer ID 之外的稳定签名身份」并回写 A18 备注；**不要**在代码里加 mock password store | |

## 2. 目视项（P1 任务 3、5，约 10 分钟）

脚本只能断言日志和 MCP，看不到面板实际画了什么；这几项只能你看。

| # | 操作 | 期望 | 结果 |
|---|---|---|---|
| 2.1 | 复制一份被测 `.app`（不要动原包），删掉 `Contents/Frameworks/Chromium Embedded Framework.framework`，启动副本，打开 Web 面板 | 出现「浏览器引擎不可用」标题 + 原因（「应用内置的浏览器引擎（Chromium Embedded Framework）缺失…」）+「重试」按钮；不是空白，也不会回退 WebKit；进程没崩 | |
| 2.2 | Framework 仍缺时点「重试」 | 按钮显示「重试中…」后回到不可用页，只失败一次，不卡死 | |
| 2.3 | 把 Framework 放回副本，再点「重试」 | 页面恢复，能打开网页 | |
| 2.4 | 在正常包里：首页和某个项目页各看一次工具栏的 scope 徽标 | 首页显示「全局」，项目页显示「项目：<名>」 | |
| 2.5 | 点徽标展开菜单 | 有「清除此范围的站点数据」和「首页登录不会自动共享给项目。」 | |
| 2.6 | 点「清除此范围的站点数据」（**先在项目页登录一个站点，再清**） | 先弹二次确认「清除 … 的所有 Cookie 和站点数据？将退出其网站的登录。」；取消则不动；确认后提示「已清除此范围的站点数据。」且该站点已登出，另一个 scope 不受影响 | |
| 2.7 | 首次迁移说明条：用一个**有旧 WebKit 浏览器数据**的 profile 首次启动 CEF 版本 | 显示一次「浏览器已升级，需要重新登录网站；旧数据未被删除。」+「知道了」；点后关闭，重启不再出现；tab URL/顺序/书签不变 | |
| 2.8 | 视觉：以上几处的颜色、间距符合 ByteBoy2077 主题 | 无明显违和 | |

注：2.7 需要一份有旧 WebKit 数据的 profile；如果你手上没有，标「未测」，我会另想办法造一份。

## 3. G2：人工矩阵（P1 任务 2，约 40 分钟）

直接在 [G2 人工矩阵](2026-12-05-cef-g2-manual-matrix.md) 里填，共 12 行（1–8、9a/9b/9c、10）。操作顺序建议：

1. 先做不退出的：**1 → 8**（IME、Edit 菜单与快捷键、焦点归属、同窗 wry 预览、resize/缩放、保活、弹层叠放、tab 拖拽）。
2. 再做 **10**（真实登录重启保持）。它要退出 App，可以和第 1 节 1.5 合并做；如果第 1 节已经用 `linked` 模式验过，这里用同一环境再做一遍实际 profile。
3. 最后做退出三种：**9a** Cmd+Q、**9b** 关主窗口、**9c** 先打开一个死循环页面再 Cmd+Q。**每种退出后立刻运行** `bash scripts/cef/check-exit-residue.sh` 并用计时记录退出耗时（判据暂定 10 秒，你可以改）。

失败时不要改期望值：告诉我行号，我先修再重测；属于「引擎不可用/重试」的失败进计划任务 3，其他各自开 commit。

## 4. 做完后给我什么

把这些发给我（贴文本即可），我来写回验收文档、更新 G1/G2 裁决和 P1 出口（任务 6）：

1. 0.4 的被测环境信息。
2. 第 1 节：`keychain_mode`、`cookie:present/none`、是否弹了授权、证据目录里的 `results.json` 通过数。
3. 第 2 节每行的结果（2.7 若没有旧数据就写「未测」）。
4. G2 矩阵每行的结果，以及 9a/9b/9c 的退出耗时和残留检查返回值。
5. 任何失败项的现象描述（越具体越好：截图、复现步骤）。

G1 只有在「真实 Keychain 登录保持 + 退出 flush + 保护页重启」都有记录时才会勾；G2 只有 1–10（含 9a/9b/9c）全部通过才会勾。任何一项未测，对应 Gate 保持未通过，并列出具体缺口。
