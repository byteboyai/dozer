# 记忆内容显示/编辑改为网页实现（Todo #377，简短设计）

> 状态：已确认（2026-12-24）。本次不动项目规则页面、左侧记忆列表与内容页签。

## 范围

- 放进网页：记忆详情正文（Markdown 排版、现文与待审修订左右对照）、编辑表单
  （分类/摘要/正文）、确认/驳回/标为过时/采用修订/丢弃修订/编辑/删除/保存/取消
  等操作按钮，以及删除二次确认。
- 保持原生：左侧记忆树、右侧记忆页签栏、加载/错误占位、空白态。
- 超出本次、以字段占位隐藏网页视图的方式保留原生实现：打开「提升为规则」表单、
  规则漂移对照（属于规则流程，本次不动）。
- 复用：Markdown 渲染与排版对齐会话页（marked + 转义/清洗后渲染，禁止把原文直接
  写入 `innerHTML`）；编辑器复用文件预览的 CodeMirror（`dozer-app/web/editor` 的
  主题/快捷键，⌘Z 撤销、⌘S 保存）。

## 页面与宿主协议

新网页包 `crates/dozer-panel-project/web/memory-content`（Preact/TS 离线打包到
`assets/memory-content`），由 `dozer-app` 在项目面板右侧挂一个固定单槽 wry 子
webview（`dozer://memory-content/host.html?theme=…`），只在记忆页签在前台且不是
原生占位（规则表单/漂移对照）时显示；矩形与 `memory_pane` 给网页留的空白区共用
同一组几何常量，切到文件预览或打开原生浮层时隐藏/下移（沿用预览 webview 的避让
做法）。

### Rust → 网页（`window.__dozer.dispatch(json)`，整份状态推送）

```json
{
  "protocol_version": 1,
  "revision": 3,
  "ui_locale": "zh-CN",
  "scheme": "dark",
  "detail": {
    "id": 12, "title": "…", "kind": "project", "description": "…", "body": "…",
    "review_state": "pending", "source": "agent", "updated_by": "claude",
    "updated_ms": 0, "version_ms": 0,
    "revision": { "kind": "…", "description": "…", "body": "…", "by": "claude", "ms": 0 }
  },
  "offered": { "edit": true, "delete": true, "review": ["confirm", "reject", "obsolete"] },
  "editing": { "kind": "…", "description": "…", "body": "…", "conflict": false },
  "delete_confirm": false,
  "comes_back_on_sync": false,
  "labels": { "save": "保存", "confirm": "确认", "…": "…" }
}
```

- `editing` 为 `null` 表示只读展示态；非 `null` 时页面进入 CodeMirror 编辑态。
- 页面经 `parse` 校验后按 `revision` 丢弃旧包（同 git-commit-content）。
- 推送走 `SingleSlotSurface` 同款声明式比较：状态变才推，ready 后补推。

### 网页 → Rust（`window.ipc.postMessage(JSON.stringify(ev))`）

| 事件 | 字段 | 宿主处理 |
|------|------|----------|
| `ready` | — | 标记 webview 已就绪，下一帧补推当前状态 |
| `edit_start` | — | 等同 `MemoryEditStart`（按当前详情生成草稿） |
| `draft_change` | `kind` / `description` / `body` | 更新 `memory_edit_draft`（不触发网络；前端防抖 150ms） |
| `save_requested` | — | 等同 `MemoryEditSubmit`（⌘S 与保存按钮） |
| `edit_cancel` | — | 等同 `MemoryEditCancel` |
| `review` | `action`: `confirm`/`reject`/`obsolete`/`accept_revision`/`discard_revision` | 等同 `MemoryReview(detail.id, action)` |
| `delete_request` / `delete_confirm` / `delete_cancel` | — | 对应 `MemoryDeleteRequest/Confirm/Cancel` |

- 宿主继续用现有 `Message::Memory*` 流程执行读写与自动跳到下一条；执行结果变化后
  重新组包推送，网页只反映宿主状态。
- 事件只在「当前激活记忆页签 + 当前详情 id 与包内一致 + webview 属于当前代」时
  接受，其余丢弃并记日志（同 git-commit-content 的归属校验思路）。

## 未保存内容的处理（含 #364）

- **草稿的真相在 Rust**：`memory_edit_draft` 仍是唯一持久状态。网页每次
  `draft_change` 都回写宿主；切页签、切项目、webview 重建时宿主按新激活页签的
  `memory_edit_draft` 推送 `editing`，网页不会丢草稿。
- **切页签/关页签**：沿用现有 `memory_tab_has_unsaved_edit` 与页签关闭前确认条；
  网页只读状态不会自行清掉草稿。
- **关项目/退出应用**：把 `memory_tab_has_unsaved_edit` 并入
  `app/update/unsaved.rs` 的未保存检查，与文件预览页签一样弹出「保存修改？」确认框
  （不保存 / 保存；保存时逐页签提交草稿后再继续关闭），补上 #364 的缺口。
- 编辑冲突（开始编辑后详情被同步改过）继续显示现有冲突提示，宿主保留草稿并给出
  「覆盖保存/取消」。

## 浮层与交互

- 删除二次确认、页签关闭确认条仍为原生（或独立原生确认窗口），webview 在其打开
  时隐藏/下推，避免被盖住。
- 网页内文本选择右键使用系统 WebKit 菜单；若宿主需要自定义右键菜单，打开时隐藏
  webview（沿用现有原生浮层避让机制）。
- 代码/正文滚动条套用全应用统一滚动条样式；正文用系统默认字体，编辑区用
  CodeMirror 既有主题。

## 改动位置

- `crates/dozer-panel-project`：`src/view.rs` 的 `memory_detail_view` 改为占位 +
  几何常量；`src/state.rs`/`src/update.rs` 增加网页事件消息与草稿同步；新增
  `src/memory_web.rs`（几何、载荷、事件解析）。
- `crates/dozer-app`：项目面板右侧固定单槽 webview 的挂载/隐藏/推送与 IPC 路由；
  `src/app/update/unsaved.rs` 并入记忆草稿检查。
- `crates/dozer-panel-project/web/memory-content`：新网页包及构建产物。

## 已确认（2026-12-24）

1. 范围与协议按本文执行；“提升为规则”表单与漂移对照保留原生，打开时隐藏网页。
2. 退出应用、关闭项目时，未保存的记忆草稿和文件一样弹“保存修改？”确认框（#364 并入本任务）。
   保存时若该条记忆已在别处改过，中止关闭，停在该页签显示冲突提示。
