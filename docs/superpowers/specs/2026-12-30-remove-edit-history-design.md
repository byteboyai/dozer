# 下线“修改历史”与精确编辑工具（todo #509）

状态:已确认并实施(2026-12-30)

## 为什么

“看 agent 改了什么”已由 Git Log、任务与提交的关联覆盖;想撤销,直接让 agent 撤。
本机库里只有 23 条记录(2026-10-03 至 10-08),agent 用自带编辑工具的改动本就不会进来。

## 决定

整条链删掉,不保留无人读的数据和工具(用户决定,接受协议不兼容):

- GUI:修改历史弹窗、Agent 上下文条上的两处入口。
- dozerd:历史写入与查询;打开库时删掉 `file_edit_history` 表(记录永久丢失)。
- 协议:`LocateInFile`、`LocateInFileV2`、`ApplyPreciseEdit`、`ListFileEditHistory` 及应答。
- MCP:`locate_in_file`、`apply_precise_edit`,`file_edit` 功能组;crate `dozer-file-edit`。

Agent 上下文清单保留,它的存储从历史 store 里拆成 `AgentContextStore`。

## 影响

- 升级时已开着的旧 agent 会话里调这两个工具会失败,重启会话即可。
- Digger 升级共享库版本时要跟着去掉这两个工具和 `EditHistoryService` 适配,由 Digger 侧处理。
