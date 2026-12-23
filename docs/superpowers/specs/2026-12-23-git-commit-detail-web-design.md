# Git 提交详情网页化(Todo #306)设计草案

状态:待确认。需求以任务 #306 正文为准,这里只写实现切分。

## 缺口(读代码确认)

`bytegit` v0.9.2 的 `log` 已给出父提交、作者邮箱和完整说明,dozer 侧的 `CommitDetail` 只是没取。`bytegit` 里缺的是:

- 一个提交的逐文件结构化差异(`@@` 段、新旧行号),现有的 patch 接口只能比“提交 ↔ 工作区”。
- 增删行数统计。
- 重命名检测(`commit_files` 明确不做)。
- “哪些分支/标签包含该提交”。

## 切分

1. `bytegit` 加接口并发版:`commit_diff(id, limits)`(逐文件 hunk、行号、统计、重命名检测、二进制/超限标记)和 `refs_containing(id)`。合并提交对第一父,返回父提交号。
2. dozer 侧扩展 `CommitDetail`,按文件数和字节数设上限;超限文件只给统计,展开时再取。
3. 新网页 host(放在 git_log 面板,复用 trusted webview 的推送与 IPC 信封):作者行、提交行、标题正文、统计行、文件卡片、内嵌/并排切换。所有 git 内容按文本节点渲染,CSP 禁网络。
4. 删掉原生文件列表、筛选页签和单文件 CodeMirror diff;保留 `git_log_files`、`git_log_selection` 所需状态(“选中文件”改为最近点击或滚到的卡片)。
5. “查看文件 @短号”走预览面板只读打开(`file_bytes_at`)。

## 需要确认

- `bytegit` 发版要向 GitHub 推送提交和标签,需要同意。
- `git_log_selection` 在连续卡片布局下“选中文件”的含义(草案:最近一次点击的卡片)。
