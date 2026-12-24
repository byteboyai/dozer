# 项目面板右侧“记忆”页签（Todo #292 / #339）

## 问题

记忆详情挤在左侧窄栏，纯文本、不渲染 Markdown，看完一条要返回再点下一条。

## 方案

- **左栏只做树**（层级见 #293），点条目后列表不消失，当前条目高亮。
- **右侧不再有“文件 / 记忆”切换条**，点什么看什么：
  - 点左侧文件（项目文档）→ 右侧显示文件预览；
  - 点左侧记忆 → 右侧显示记忆预览。
- **文件与记忆各有自己的页签栏**，切过去时另一边的页签保留着：
  - 文件页签仍走原有的 `ws.project_preview` 预览页签系统；
  - 记忆页签是独立的一组页签（`WorkspaceState::memory_tabs`），页签栏使用
    `byteui::interaction::tab_bar::TabBar`；
  - 再点一条记忆开新页签，点已打开的切过去，页签可单独关闭；每个页签有
    稳定的 `u64` id，并缓存各自的详情、Markdown 与编辑/规则草稿，切换页签
    不丢草稿。
- **记忆页签内容**：顶部固定操作区（裁示、编辑、提升为规则、删除，含删除二次确认），下面可滚动正文。
- **渲染用 iced 原生控件**（`iced_widget::markdown`），不新增 webview：记忆只需只读排版；
  原生渲染不解释 HTML、不执行脚本、不加载远程图片，agent 写的内容无注入面；链接点击忽略。
  代码字体按项目规则用系统默认字体。
- **待审修订左右对比**：左现文、右修订。
- **处理完自动跳到下一条**：确认/驳回/过时/删除跳到同一状态文件夹的下一条（没有则上一条）；
  采用/丢弃修订跳到下一条带修订的条目。操作失败则停在原处。自动跳转在**当前页签里替换**
  内容，不新增页签。
- **未保存编辑关闭前询问**：记忆页签有未保存编辑（内存编辑草稿或提升规则草稿与当前详情
  不同）时，点页签的 × 先弹出确认条（不保存并关闭 / 取消）；没有未保存编辑则直接关闭。
  关闭最后一个记忆页签后右侧回到文件预览。

## 不做

- 记忆页签不并入 `dozer-panel-preview` 的文件页签系统（那套页签假定背后是一个文件路径）。
- 不导出临时 `.md`；仍走现有记忆接口。
- 记忆预览里的快捷键（如 ⌘W）仍只作用在文件页签上。

## 接缝

- 库 `dozer-panel-project`：状态 `memory_tabs`/`active_memory_tab`/`memory_close_confirm`/
  `memory_markdown`/`memory_advance`；视图 `view::memory_pane`；
  消息 `MemoryTabBar(TabBarEvent<u64>)`、`MemoryTabClose(u64)`、`MemoryTabCloseConfirm`、
  `MemoryTabCloseCancel`、`MemoryDetailOpen(i64)`（已打开则切换）。
- 宿主 `dozer-app`：`workspace::view::project_preview_pane` 按 `memory_front()` 在文件预览与
  “记忆 TabBar + 记忆预览”之间切换；`App::preview_desired` 在记忆页签处于前台时隐藏预览
  webview，并给 TabBar 让出一行高度（切到文件时不占用）。
