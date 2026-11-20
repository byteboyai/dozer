# T7 首片：MCP `observe_v2` 桥接

日期：2026-11-20
对应计划：[CEF / Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T7
前置：T5 观察/refs/locator 四片（见 [T5 记录](2026-11-20-browser-observe-v2-t5-slice.md)）

状态：**宿主/工具侧实现与测试完成，已随 0.5.339 安装；MCP 端到端被长期存活的旧 dozerd 阻断，
需在安全时机重启 daemon 后复跑。** G2/T7 整体不因此通过。

## 1. 实现

- `legacy::BrowserAction` 追加 `ObserveV2`（wire 形状 `{"kind":"observe_v2"}`，只追加不改旧值）；
  `command_timeout_ms` 使用 10s 读取预算，`migrate_legacy` 不做静默等价转换。
- CEF adapter：
  - 由 `NavigationReady`（main）维护每 target 的 **document id**；关 target 时清除。
  - `observe_v2`：要求页面已 ready、有 document id，生成 `snap-<target>-<serial>` 快照 id，
    用固定 v2 观察脚本求值；`decode_observation` 用宿主 seed 盖 target/document/snapshot 与
    element refs（含同源 iframe 的 per-frame document）。
  - 第二阶段拉 `Accessibility.getFullAXTree`，`decode_ax_tree` 挂 `accessibility`；AX 失败
    仍有页面观察，只记 debug。
  - 两个阶段都有 2s/1s 宿主期限、tab 关闭/过期清理，错误分类 `page_not_ready`/
    `context_changed`/`invalid_result`。
- MCP `browser_use` 描述补充 observe_v2 的返回内容，并明确 refs 暂不能直接用于 click/fill。
- 传输仍复用 legacy `BrowserCommand`/`BrowserOutcome`（不新增 UDS wire variant），所以旧 daemon
  也能解析其余动作；只有新动作需要新 daemon 代码。

## 2. 验证

- `cargo test -p dozer-app --bin dozer --features cef-browser browser_native::`：**17/17**。
- `cargo test -p dozer-browser-use`：17 单元 + 10 契约。
- 0.5.339 以 CEF release 构建并安装；`ObserveV2` 序列化/预算测试通过。

## 3. 端到端阻断（未绕过）

本机 `dozerd` 自 2026-11-17 18:57 起持续运行（pid 69402，地址簿里 3 个终端/agent 会话），
其二进制早于 `ObserveV2`：通过 `dozer-mcp` 调用
`browser_use {"action":{"kind":"observe_v2"}}` 时返回

```text
daemon 错误: 协议错误: unknown variant `observe_v2`, expected one of ...
```

重启 daemon 会结束现有 PTY/agent 会话（可能包括当前正在使用的 opencode 会话），因此没有在
本轮擅自重启。安全时机（用户确认/重启 Dozer）后执行：

```bash
# 关闭 Dozer 与 dozerd，再启动 0.5.339；新建一个项目 agent 会话
python3 /tmp/dozer_cef_mcp.py action '{"kind":"observe_v2"}' 0
```

期望返回 `ObservationV2`：`target/document_id/snapshot_id`、frames（含同源 iframe）、
elements（带 target/frame/document/snapshot/node refs）、`accessibility`、`viewport`。

## 4. 未完成（T7）

v2 原生 UDS `BrowserRequestV2/BrowserResultV2`、capabilities/targets 查询、operation
查询/取消、幂等/结果未知记录、后台项目路由、用户接管 UI，以及 refs 驱动的 click/fill。
本片只证明“观察结果能通过 MCP 形状返回”的宿主链路；不改变 legacy 的 5s 控制预算语义。
