# Git 提交详情网页化(Todo #306)

状态:待确认。需求与“已确认的做法”以任务 #306 正文为准,这里只写实现方式。

## 范围

Git 面板右侧整列换成一个只读网页;左侧提交列表、分支切换不动。

## 数据(bytegit v0.10.0,已发布)

`commit_summary`(作者、邮箱、父提交、完整说明)、`refs_containing`(分支/标签,最多查 200 个引用)、
`commit_diff`(第一父对比、改名识别、逐行行号、增删统计)。

上限用 `DiffLimits` 默认值:单文件 2 MiB、单文件 2000 行、整个提交行文本 2 MiB、单行 4000 字节。
超过行数或总量的文件只显示路径和增删数,点“展开”用 `only(path)` 加大上限单独取(单文件 5 万行、
8 MiB);超过 8 MiB 与二进制文件给说明。首次最多下发 300 个文件卡片,其余点“继续加载”。

## 页面

自上而下:作者行(本地按邮箱哈希生成色块头像,不联网)、提交行(完整号可复制、父提交可跳转、
分支/标签)、标题与正文、统计行(文件清单可展开、内嵌/并排切换,默认并排)、文件卡片连续排列。

- Preact + TypeScript,源码 `crates/dozer-app/web/git-commit-content`,产物
  `crates/dozer-app/assets/git-commit-content`(提交进仓库,打包脚本拷进 `.app`)。
- CSP `default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'`;所有 git 内容只作文本节点。
- 接入沿用固定单槽 `SingleSlotSurface`(同 usage),地址 `dozer://git-commit-content/`。
- 页面事件(IPC):`ready`、`select_file`、`expand_file`、`load_more`、`open_file`、`open_commit`、
  `set_mode`。宿主按当前提交号与文件清单校验,对不上的丢弃。
- 父提交跳转:目标不在已加载的 200 条里时,详情照常显示,左侧列表无高亮。

## 状态与删改

- 删:原生文件列表、筛选页签、单文件 CodeMirror diff 及其 webview、上下分割线
  (`git_log_file_diff_split`、`RowDragStart`)。`DiffBlobContent` 仍被 file_history 使用,保留。
- `git_log_files` 不变;`git_log_selection` 的“选中文件”= 最近一次点击的文件卡片或清单项,
  换提交后清空,没点过时为空。
- “内嵌/并排”随界面布局设置持久化。

## 与任务原文的偏差(待确认)

任务写的是“查看文件 @短号在**预览面板**里只读打开该提交时的版本”。预览面板只能打开磁盘上的真实
文件,打开历史版本要先写临时文件,编辑器里可以改它,还会跳离 Git 面板。**本设计改为在同一网页内
只读显示**(带行号的全文,“返回提交”回到原位置)。要按原文做,需另给预览面板加只读虚拟文档。
