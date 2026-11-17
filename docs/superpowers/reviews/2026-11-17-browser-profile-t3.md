# T3 交付记录：Profile、scope 与持久化 fixture

日期：2026-11-17  
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md) §6  
对应计划：[Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md) T3  
前置：T1 §10（HTTP + sandbox 开发路径）、T2 契约层

## 结论

T3 的**路径契约**和**真实引擎持久化/隔离 fixture** 已落地：

- profile 根是产品数据目录下的稳定后代 `browser/cef/profiles/{global,projects/<opaque-id>}`，
  不随版本、tab、agent 会话或临时路径变化；
- CEF `root_cache_path` = scope 根，`cache_path` = 其子目录；下载/截图在 `browser/cef/artifacts`，
  单实例锁与 profile schema 标记有固定位置；
- 真实 CEF 156.0.30（sandbox 开、mock Keychain）连续两个进程验证了：持久 Cookie、**session Cookie**
  （`persist_session_cookies=1`）、LocalStorage、IndexedDB 都跨重启保留；换一个新 profile 后全部为空，
  证明 scope 隔离。

仍未完成（需要 T4 GUI/T7 路由）：真实 Keychain 下的加密 Cookie、保护页登录 fixture、按 scope 清理
站点数据、tab/书签迁移 UI、profile schema/备份与回滚提示、界面显示当前 scope。

## 1. 路径契约（纯逻辑，已测试）

`crates/dozer-browser-use/src/v2.rs`：

```text
<product data>/browser/cef/
  profiles/global/                 # 首页
  profiles/projects/<opaque-id>/   # 项目 A/B…
    cache/                         # CEF cache_path（必须是 scope 根的字符串后代）
  artifacts/downloads/             # 有界下载/截图区（T6/T9 使用）
  .instance-lock                   # 单实例 owning 整个 CEF 根
  profile-schema.json              # profile/schema 版本与迁移标记
```

API：`profile_paths(data_root, &Scope) -> { scope_root, cache }`、
`artifacts_root`、`downloads_root`、`instance_lock_path`、`migration_marker_path`。

测试（`cargo test -p dozer-browser-use`）覆盖：

- Global 与 Project(7)/Project(8) 路径互不相同，且都是 `browser/cef` 的后代；
- `cache` 是 scope 根的后代；
- 路径不含 `..`、不含应用版本号；
- `ProjectKey` 拒绝 `../escape`、`a/b`、空串；反序列化同样校验；
- 同一输入在不同调用间稳定。

SDK/paths 不写入 bundle、源码目录或临时目录；上传/下载的真实路径策略留给 T6/T9 接既有选址能力。

## 2. 真实引擎证据（可复跑）

命令（普通桌面 Terminal，Dozer 仓库根；一条命令跑完 3 个进程并断言）：

```bash
PROBE_FIXTURE_OUT=/tmp/dozer-t3-fixture \
  bash spike/cef-browser-probe/scripts/run-profile-fixture.sh --mock-keychain
```

脚本使用 `fixtures/main.html`（`?set=1` 才写 Cookie/LocalStorage/IDB，读取轮次不写，
避免把“本次刚写”当成持久化）与 `fixtures/probe-persist.js`（等待页面异步 IDB 读取完成后返回
`window.__probeState`）。它会在 `run2` 断言两个 Cookie、LocalStorage、IDB 均来自上一进程，
在 `run3`（新 profile）断言全部为空；任一失败即非 0 退出。

实测（2026-11-17，CEF 156.0.30，sandbox=true，mock Keychain）：

| run | profile | 页面模式 | 结果 |
| --- | --- | --- | --- |
| 1 | A（新建） | `?set=1` | `pageRuns=1`，`cookie=probe_persistent=1; probe_session=1`，`localStorage=kept`，`idbPrevious=none` |
| 2 | A（重启） | 只读 | `pageRuns=2`，**两个 Cookie 都在**，`localStorage=kept`，`idbPrevious=run1 的 ISO 时间戳` |
| 3 | B（新建） | 只读 | `pageRuns=1`，`cookie=''`，`localStorage=null`，`idbPrevious=none` |

- 两个进程都 `load_end` HTTP 200（主文档 + 跨源 iframe），退出码 0，`shutdown_complete`。
- `pageRuns` 是 LocalStorage 计数：A 的第二进程为 2，B 为 1，直接证明 profile 隔离。
- session Cookie（无 `max-age`）在进程重启后仍在，对应 probe 的
  `Settings.persist_session_cookies = 1`。
- IDB 上一次的时间戳只出现在共享 profile 的第二次运行；新 profile 为 `none`。

证据目录：`/tmp/dozer-t3-fixture/run{1,2,3}/{report.jsonl,shots,process.stderr.log}`。临时目录不提交；
需要长期 CI 证据时应在 T8/T10 用固定 fixture runner 归档。2026-11-17 本机 10/10 断言通过。

## 3. 尚未验证 / 不能声称

1. **真实 Keychain**：本轮 `--mock-keychain` 只隔离启动/退出诊断；它改变 Cookie/密码存储语义，
   不能作为“登录状态可持久”的最终证明。真实 Keychain 轮次必须保留，并检查有界退出。
2. **保护页登录**：本轮只证明站点数据跨重启保留；没有“只有登录身份才能访问”的受保护路由，
   也没验证 server expiry/logout 后真实失效（T8 fixture）。
3. **按 scope 清理**：`BrowserHost::clear_scope_storage` 契约已定义，CEF 实现与“结束 targets →
   清 request context → 回报 → 旧 ref 失效”的流程属于 T4/T6。
4. **迁移**：旧 WebKit tab URL/顺序/书签迁移、首次重新登录提示、旧数据保留/回滚说明尚未实现。
5. **UI**：界面显示当前 Global/Project scope、首页登录不共享给项目的文案尚未接；
   `profile-schema.json` 的版本/备份/回退策略只在路径上预留。
6. 本轮没有验证 HTTPS/外网站点；localhost HTTP 不能被当作站点兼容性结论。

## 4. 下一步

- **T4**：在 GUI 接入 CEF 时使用本路径契约；先做 Global 单页 + 项目页切换，验证：
  同 scope tab 共享存储、不同项目不共享、隐藏/切项目只 park、正常退出 flush 顺序。
- 真实 Keychain 复测与受保护登录 fixture 放到 T4/T8；若真实 Keychain 仍有 ACL/teardown 问题，
  按 T1 §11 的方式保留独立日志与崩溃栈，不用 mock 结果替代。
- T6 的下载/截图落 `artifacts`；T7 的 scope 清理动作必须复用同一 `Scope` 映射，不能另造路径。
