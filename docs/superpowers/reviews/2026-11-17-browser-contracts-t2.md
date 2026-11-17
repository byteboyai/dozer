# T2 交付记录：中立 BrowserHost 契约与版本化 wire

日期：2026-11-17  
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md)  
对应计划：[Implementation Plan](../plans/2026-11-16-dozer-cef-browser-use.md) T2  
前置：[T1 feasibility §10](2026-11-16-dozer-cef-feasibility.md)（HTTP + sandbox 开发路径已复测）

## 结论

T2 的**契约层已落地并通过契约测试**，依赖方向保持：面板/core/daemon/client/MCP 的闭包无 CEF，
Digger 的 pinned tag 不受影响。Dozer 侧新增 v2 wire 是**独立镜像**，尚未按 Bytehost tag 消费
（Bytehost 还没有包含新 crate 的发布 tag）；固定 DOM 脚本已隔离到 legacy 模块。

未完成/有意留在后续：

- 真实 CEF runtime 已作为 `cef-runtime` feature 进入 `bytehost-browser-cef` 并由探针验证
  （见 [T4 runtime 记录](2026-11-17-dozer-cef-runtime-t4.md)）；默认构建仍不依赖 CEF；
- MCP 仍只暴露历史 `browser_use` 动作（T7 接 v2 capabilities/observe/operation）；
- Dozer 与 Bytehost 的契约映射等待 Bytehost tag，**没有提交本地 path patch**。

## 1. Bytehost 新契约：`crates/bytehost-browser-core`

依赖只有 `serde`/`serde_json`；没有 CEF、wry、iced、Dozer 或 MCP。

| 模块 | 内容 |
| --- | --- |
| `ids` | `ProviderVersion`/`BrowserSessionId`/`TabId`/`TargetId`/`FrameId`/`DocumentId`/`SnapshotId`/`ElementNodeId`、`TargetGeneration`、`TargetIdentity`、`ElementRef`、`TargetInfo` |
| `scope` | `ProfileScope::{Global, Project}`、`ProjectKey`、`storage_segment()`（`global` / `project-<opaque>`，一级目录，见 T3 §5） |
| `capabilities` | typed `ActionKind`/`LocatorKind`/`FrameKind`/`CaptureKind`；`Capabilities::require_*` 返回 `unsupported_capability` |
| `action` | typed `Action`（导航/tab/观察/click/hover/drag/fill/type/press_key/check/select/scroll/wait/screenshot/dialog/upload/download/diagnostics/clear storage）、`Locator`、`FrameTarget`、`ActionTarget`、`Command`、`RequestId` |
| `observation` | `Observation`、frame 树（含 `Unavailable` 原因，不静默漏掉跨源 frame）、元素 ref/语义/状态/坐标、截断信息 |
| `event` | `BrowserEvent`/`EventEnvelope`、`EventGate`（序号 + generation）、有界 `EventBuffer` |
| `operation` | `OperationId`/`OperationState`/`OperationRecord`、合法迁移、`OperationRegistry`（有界幂等、过期 `request_expired`） |
| `error` | 16 类结构化错误 + `RetryPolicy::{Safe,ObserveFirst,Never}`；文档/元素失效映射 |
| `budget` | 32 Ki 字符 / 200 元素 / 8 MiB、16 MP / console 500 / network 1000 / diagnostics 256 Ki，客户端只能调低 |
| `host` | `BrowserHost` trait：capabilities/targets/execute/observe/capture/wait/operation status+cancel/events/diagnostics/clear scope storage |

关键语义都在契约层而不是 UI 层：

- `ElementRef` 绑定 provider/scope/session/target/generation/frame/document/snapshot，副作用前
  必须 `validate_for`；跨 scope/target/generation/document 返回 `RefMismatch`，映射为
  `stale_element`/`stale_document`。
- `Command::validate` 拒绝：schema 版本不符、已过期 deadline、缺/多 target、target scope 与命令
  scope 不一致、跨 scope ref、非 1..=3 的 click_count、未声明的 capability。
- `OperationRegistry`：同 `request_id` 在窗口内返回已有 operation；过期重发
  `request_expired`；`UnknownAfterDispatch` 是终态，不能改回 `Completed`。
- `EventGate`：序号回退=重复/迟到；同 target 旧 generation=stale；`EventBuffer` 有界并报告
  `dropped`。

### 契约测试（12 个，全过）

`crates/bytehost-browser-core/tests/contract.rs`：

- Command/observation serde 往返；未知 action kind/字段拒绝；
- capability 拒绝（Screenshot 未声明 → `unsupported_capability`，不可自动重试）；
- 跨 scope ref、过期 deadline、缺 target；
- ref 的 generation/frame/document 绑定；
- 事件重复、迟到、旧 generation、有界丢弃与 replay；
- budget clamp 与 Unicode 截断；
- operation 幂等、`unknown_after_dispatch` 终态、过期 request id；
- scope 路径安全（拒绝 `../escape`、`a/b`、空串）与 identifier 反序列化校验。

## 2. Bytehost CEF crate：`crates/bytehost-browser-cef`

- 默认只依赖 `bytehost-browser-core`；`cef`/`cef-dll-sys` 是 **可选 `cef-runtime` feature**，
  避免 workspace 默认构建下载并编译 CEF。T4 的 runtime 已在该 feature 下落地并通过探针。
- `CefProvider` 保留 provider version/session/capabilities/按 scope 过滤的 targets；其余方法返回
  `provider_unavailable`，不伪造浏览器能力。
- seam 测试：identity/scope 过滤正确、空 capabilities、execute 返回
  `provider_unavailable`、events 为空、clear storage 也明确失败。

## 3. Dozer v2 wire：`crates/dozer-browser-use/src/v2.rs`

保留历史工具形状：crate 根仍是 legacy v1（`BrowserAction`/`BrowserCommand`/`BrowserOutcome`，
GUI/daemon/MCP 未改），v2 在 `dozer_browser_use::v2` 独立存在。

| 内容 | 说明 |
| --- | --- |
| `BrowserRequestV2` | `schema_version=2`、`request_id`、`scope`、显式 `TargetRef`、typed `ActionV2`、绝对 `deadline_ms`、`expected_document`、可选 limits |
| `BrowserResultV2` | `operation_id`、`OperationStateV2`（含 `unknown_after_dispatch`）、target/document、可选 observation/error |
| `ActionV2` | 覆盖 B01–B12 的类型化形状；没有 `eval_js`/任意 CDP |
| `ElementRefV2` | target/generation/frame/document/snapshot/node 绑定与 `validate_for` |
| `ObservationV2` | frame 树（`cross_origin`/`oopif`/unavailable 状态）、text excerpt、元素、截断、next_page |
| `Scope` | `scope_for_home()` / `scope_for_project(i64)` 单一映射；`storage_segment()` |
| `ErrorClassV2` | 与 core 对齐的 code/retry policy |
| `LimitsV2` | 32 Ki / 200 / 8 MiB 上限，`clamped()` |
| 预算常量 | 读/输入 10s、导航 30s、单次自动命令上限 60s |

### legacy → v2 迁移规则（不会静默改语义）

| legacy | 结果 |
| --- | --- |
| `list_tabs` / `open_tab` / `select_tab` / `close_tab` | 转成 TabList/TabNew/TabActivate/TabClose（tab 用稳定 id 字符串，不用 UI 下标） |
| `navigate` / `back` / `forward` / `reload` | 1:1 转换 |
| `observe` | `MissingTarget`：旧请求没有显式 target，必须重新 observe/签发 |
| `click` / `fill` / `scroll` | `SyntheticDomNotConvertible`：旧实现是 `el.click()`/写 value 后伪造事件，不是引擎输入；不能悄悄映射以免重复提交 |
| 未来新增 | 未列出的动作没有 v2 等价时返回 `NoEquivalent` |

历史 golden（`crates/dozer-mcp/tests/default_product_golden.rs` 等）未重生成。

### 新增 fixture 与测试（9 个，全过）

- `tests/fixtures/browser-use-v2-request.json`：project scope + click element_ref + limits。
- `tests/fixtures/browser-use-v2-result.json`：completed + 主 frame/跨源 OOPIF frame + observation + 元素 ref。
- `tests/v2_contract.rs`：fixture 往返、未知字段/动作拒绝、legacy 迁移表、ref 绑定、target/deadline 校验、
  budget clamp、scope 路径安全、错误 retry policy/终态。

## 4. 依赖边界证据（2026-11-17）

在本机工作树执行：

```text
cargo tree -p dozer-panel-browser  → 无 cef / bytehost-browser-*
cargo tree -p dozer-core          → 无
cargo tree -p dozerd              → 无
cargo tree -p dozer-client        → 无
cargo tree -p dozer-mcp           → 无
cargo tree -p dozer-app           → 无 cef
cargo tree -p bytehost-browser-core → 无 cef / cef-dll / download-cef
cargo tree -p bytehost-browser-cef  → 无 cef（T2 seam，T4 才接 runtime）
```

- Dozer 没有为 `bytehost-browser-*` 增加 git/path 依赖。Bytehost 新 crate 已在独立仓库工作树，
  但尚未打 tag；Dozer 的 v2 镜像类型是明确的技术债，等 tag 后做 1:1 映射并删镜像。
- Digger 仍钉 `dozer-* = libs-2026-11-04a`、`bytehost-* = v0.4.23`；`cargo tree -p digger-desktop`
  未出现 CEF/bytehost-browser。
- 没有提交 `.cargo/config.toml` 或 path patch。

## 5. 测试与门禁

- `cargo test -p bytehost-browser-core`：12 passed。
- `cargo test -p bytehost-browser-cef`：1 passed（seam）。
- `cargo test -p dozer-browser-use`：9 passed（v2）+ 既有 legacy 单测。
- `cargo test -p dozer-core -p dozer-client -p dozer-mcp -p dozer-panel-browser -p dozer-browser-use`：
  全部 test suite `ok`，0 failed（含历史 golden/quiet mode/panel tests）。本任务未改 daemon/MCP/GUI 行为。

## 6. 剩余与下一步

1. **Bytehost 发布 tag**：把 `bytehost-browser-core`/`bytehost-browser-cef` 纳入发布快照后，Dozer
   改用 tag 依赖，删除 v2 镜像类型（保留 serde 形状与 fixture 断言）。
2. **T3**：用 `Scope::storage_segment()` 落 profile 根/Global/Project、持久 Cookie/IndexedDB
   fixture 与清理流程；当前 scope 映射已冻结。
3. **T4**：在 `bytehost-browser-cef` 接真实 CEF runtime（显式 Dozer 依赖），保留 seam 的错误分类；
   同时把 MCP/daemon 的 target 身份从 `tab_id: usize` 迁到 `TargetRef`。
4. **T7**：`browser_use` 工具暴露 v2 capabilities/observe/operation；在此之前不要向 agent 宣告
   v2-only 能力。
5. 老请求兼容：legacy 的 synthetic DOM 动作在 T7 切换时返回迁移错误，UI 提示重新 observe；
   不做“自动等价”转换。
