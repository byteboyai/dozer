# C4：清除站点数据的缺口——下次启动时删 scope 目录

状态：**已实现并通过真实窗口验收**（2026-12-10，0.5.393）。用户接受「整目录删除」的取舍后按此实现，分支 `feat/c4-pending-wipe`。

实现时更正：scope 目录名实际是 `global` 与 `project-p<数字>`（`ProfileScope::storage_segment()`），不是下文写的 `p<数字>`；校验与测试按真实形状。实例锁没有 flock 语义，改为检查 Chromium 的 `profiles/SingletonLock` 符号链接指向的 pid 是否还活着。

## 问题

`clear_scope_storage` 现在经 DevTools 对「cookie 域名推出来的 origin」调用 `Storage.clearDataForOrigin`
（`origins_for_cookie_domain`）。**没有 cookie、且本次运行没访问过的站点**，它的 localStorage /
IndexedDB 不会被清（C4，原计划 A09）。原计划要 bytehost 提供「销毁 scope context」的接口；
bytehost `main` 仍等于 `v0.4.34`，没有这个接口，也没有排期。

## 方案（不依赖 bytehost）

每个 scope 的 profile 都在自己的目录里：`<state_dir>/browser/cef/profiles/<segment>`
（`bytehost_browser_cef::profile::profile_paths` 的 `root`，`segment` 来自
`ProfileScope::storage_segment()`；`system` 是浏览器默认 context，不属于任何 scope）。
用户确认清除时，除了现有的当场清理，再**登记一条「下次启动前删除」**；下次启动在
`CefRuntime::initialize` **之前**把该 scope 的目录整个删掉。这时 CEF 还没打开任何文件，
目录里没有未清的 localStorage / IndexedDB。

- 现有的当场清理保留（有 cookie 的站点立刻生效，面板里的页面立刻回到空白登录态）。
- 登记不暴露给 MCP：只在 `clear_panel_scope`（人类点击确认的那条路径）里写。

## 行为取舍（需要审阅确认）

1. **完全清空要重启之后才生效**。提示文案要说清楚。
2. **登记之后、重启之前新产生的数据也会在重启时被删**（目录整个删）。例如用户清除后马上重新登录某站，
   重启后要再登录一次。我们没法区分「清除前」和「清除后」的数据，除非做 origin 级枚举（脆弱），所以接受并写进提示。
3. 只删 scope 目录，不动 `system`、不动其他 scope、不动 `.dozer-profile.json` 标记。

## 登记文件

`<state_dir>/browser/cef/pending-wipe.json`：`{"scopes": ["global", "project-p7"]}`（存 `storage_segment`，去重）。
- 写入：临时文件 + rename，原子。
- 读取失败（损坏）：**不删任何东西**，保留文件、记日志（同 `check_profile_root` 对损坏标记的做法：损坏是证据，不是许可）。

## 安全校验（删除是不可逆的）

`apply` 对每个登记的 segment：
- 只接受 `global` 或 `project-p<数字>`（用 `ProfileScope` 重新推一遍，结果必须等于登记值）；
  `system`、含路径分隔符、`..`、空串、未知形状一律**丢弃并记日志，不删**。
- 目标必须是 `profiles/` 的**直接子目录**，且不是符号链接（`symlink_metadata`）；否则不删。
- 删除失败：该条留在登记文件里下次重试，记日志，不阻止浏览器启动。
- 目录不存在：视为已完成，移除登记。
- 若 `.instance-lock` 被另一个 Dozer 实例持有则跳过本次（不删别人正在用的 profile）；第一步实现时先确认
  bytehost 的锁文件语义，不确定就保守：拿不到锁就不删。

## 任务（TDD，每步先红后绿）

模块：新建 `crates/dozer-app/src/browser_native/pending_wipe.rs`，纯文件系统逻辑，不依赖 CEF，可在无 CEF 构建里测。

1. **登记**：`queue(data_root, segment)` 创建文件；重复登记只留一条；两次不同 scope 都在。
2. **执行-成功**：`apply(data_root)` 删除登记 scope 的目录，其他 scope 与 `system` 与标记文件原样保留，登记文件清空。
3. **执行-拒绝**：登记 `system` / `../x` / `p7/..` / 符号链接目标 → 不删、丢弃并有日志。
4. **执行-失败保留**：目录删不掉（只读父目录）→ 登记保留。
5. **执行-缺目录**：目录不存在 → 登记移除。
6. **损坏**：登记文件不是合法 JSON → 不删任何东西、文件原样保留。
7. **接线 启动**：`initialize` 里在 `check_profile_root` 之前调用 `apply`（CEF 构建里的单测只能测顺序，用现有 `ClearHost` 风格的小接缝或日志断言，不起 CEF）。
8. **接线 清除**：`clear_panel_scope` 在当场清理前登记；登记失败只降级提示（toast 里说明「重启后清理未登记」），不影响当场清理。
9. **文案**：`scope.clear_done` 改为带「未访问过站点的残留数据将在下次启动 Dozer 时清除」；登记失败时用另一条。中英文两份（`locales/zh-CN.json`、`en.json`），i18n 门禁要过。
10. **文档**：`2026-12-08-cef-remaining.md` 把 C4 从「仍开着」挪出，写明方案与取舍；验收文档加一条人工矩阵。

## 验收（真实窗口，人工）

1. 打开一个**没有 cookie** 的站点，在页面里写 localStorage（例如 `localStorage.setItem("c4","1")`）和一个 IndexedDB 库。
2. 在 scope 菜单里清除；提示里有「下次启动」的说明。
3. 退出并重新打开 Dozer，再打开同一站点：`localStorage.getItem("c4")` 必须是 `null`，IndexedDB 库列表为空。
4. 另一个项目（另一个 scope）里同一站点的数据**必须还在**。
5. 日志里有「已删除 scope 目录」一行，登记文件被清空。

## 不做

- 不向 bytehost 提需求（等它自己排期；有了真正的「销毁 context」接口就换掉这个方案，登记文件即可删除）。
- 不做 origin 级磁盘枚举。
- 不给 MCP 暴露清除。

## 风险

- 删除路径写错会误删用户数据：所以校验白名单 + 直接子目录 + 非符号链接 + 测试 3 都要先红。
- 用户清除后马上继续用该 scope，重启时数据被再清一次（取舍 2）：提示里写明。
