# dozer-mcp:面向外部 agent 的接口

大部分时候你不需要直接接触这一层——[启动 agent 会话](agents.md#mcp让-agent-知道你在看什么) 时 Dozer 会自动帮支持的 agent 注册好。这一页是给需要手动管理、或者想搞清楚 Dozer 到底给了 agent 多少权限的人看的。

## 这是什么

`dozer-mcp` 是一个独立的 MCP stdio server(二进制名 `dozer-mcp`),给外部 CLI agent(Claude Code、CodeBuddy、Codex、OpenCode、v8agent)提供一组工具。目前(不含下面"设计已定、尚未实现"的部分)它刻意做得很窄——不代理"agent 原本自己就能做的事"(读写你项目里的源文件、跑 shell 命令这些 agent CLI 自带的能力,Dozer 不插手,也不重复实现一遍),最初只服务"治理层需要的"两件事(目前还扩展了文件精确编辑和下述 Browser Use):

1. **agent 能报告自己在干什么**(会话总结)、**能知道你在看什么**(预览上下文/定位)——这部分是只读的,不写任何东西。
2. **agent 能读写 Dozer 自己的治理层状态**——具体是 **Todo 列表** 和 **项目共享记忆** 这两块。这两块数据权威存储都在 `dozerd` 的 `dozer.db`(SQLite),不是普通文本文件,agent 没有 MCP 之外的路子能碰到它们;开放读写是因为这本来就是"Dozer 管理的、给 agent 协作用的"数据,不是你的项目产物。

这个"不代理 agent 已有能力"的边界已经往外挪了一格:2026-09-28 批准的 [Agent-native 文件编辑器设计](../superpowers/specs/2026-09-28-agent-native-file-editor-design.md)明确要让 agent 成为编辑你项目文件的主体(推翻了"预览优先渲染而非编辑"这条旧裁决),第一阶段给 Files/Preview 加了两个真正写项目文件的工具(`locate_in_file`/`apply_precise_edit`)——见下面"Files 面板"一节。所以更准确的说法是:**MCP 现在会扩大 agent 对你项目源文件本身的能力面(精确修改,受 Conflict Detection 与路径边界约束)**;Todo、共享记忆这两块治理层状态的读写口子不受这次调整影响,逻辑不变。

## 手动安装/卸载

正常情况下不需要手动跑这个——[启动会话时 Dozer 已经自动做了](agents.md#hook让-dozer-知道-agent-在做什么)。如果你需要手动管理:

```bash
dozer-mcp install <agent>    # 把 dozer MCP server 注册进该 agent 的配置
dozer-mcp uninstall <agent>  # 撤销注册
```

支持的 `<agent>`:`claude`、`codebuddy`、`codex`、`opencode`。

会写入的配置文件:

| agent | 配置文件 |
|---|---|
| Claude | `~/.claude.json` |
| CodeBuddy | `~/.codebuddy/.mcp.json` |
| Codex | `~/.codex/config.toml`(用无损编辑,保留你原有的注释和格式) |
| OpenCode | `~/.config/opencode/opencode.json` |

给 Codex 注册时,如果条目里没有 `tool_timeout_sec`,Dozer 会写入 1080 秒:Codex 默认只等 60 秒,而 SSH 工具要等你审批(最长 5 分钟)再执行(最长 600 秒);你自己设过的值不会被改。

**v8agent** 不走这条注册路径,但一样能用到全部工具——`v8agent-cli` 检测到 `DOZER_SESSION_ID` 环境变量(Dozer 拉起的会话本来就有)就会自动把 `dozer-mcp serve` 接成自己的 MCP source,不需要改任何配置文件,`dozer-mcp install/uninstall` 对它是 no-op。

Goose、Aider 目前没有对应的 MCP 支持(接入方式和其余几家不同,首期未覆盖)。

## 现有工具:按面板/模块

### Preview 面板

- **`get_preview_context`**——无参数。返回你当前在预览面板里打开的文件路径,以及光标/选中范围(1 起始行号)、是否只读、可见行区间、表格 sheet/cell 等扩展字段,外加更新时间戳。没在预览任何东西时返回 `reason: "no_active_preview"`。agent 想知道"用户现在正盯着哪段代码"时可以主动查,不用你手动复制粘贴。
- **`preview_navigate`**——传 `path` + `line`/`column`(1-based),让预览滚动并定位光标;再给 `end_line`/`end_column` 就变成选中一段范围。只读导航,不写文件。

两个工具都不能编辑内容。预览命令协议本身其实已经定义了一个 `Replace`(按范围替换文本,受 `expected_revision` 保护,防止你和 agent 同时改同一处)动作,但目前没有任何 MCP 工具驱动它,唯一的调用方是内部测试;下面"Files 面板"一节要加的写入能力**不会**接这个 `Replace` 动作——`Replace` 继续只留给 UI 自己触发的编辑路径用,agent 精确修改走的是另一套直接对磁盘操作的机制(不要求文件已经开在某个 tab 里),两者不合并。

### Files 面板

设计见 [Agent-native 文件编辑器设计](../superpowers/specs/2026-09-28-agent-native-file-editor-design.md),实现计划见
[Phase 1 implementation plan](../superpowers/plans/2026-09-28-agent-native-file-editor-phase1.md)。

- **`locate_in_file(path, query)`**——只读。在项目内某文本文件里搜索一段文字,唯一匹配时返回精确坐标(1-based 行列)+ 上下文;匹配到多处就把候选全部列出,不擅自选一个,逼你把 `query` 写得更具体。agent 应该先用这个工具拿到准确坐标,不是自己数行号。
- **`apply_precise_edit(path, start_line, start_col, end_line, end_col, expected_text, new_text, summary)`**——写。精确替换给定坐标区间的内容,`expected_text` 必须等于该区间当前的原样内容(Conflict Detection:磁盘内容对不上就拒绝,把真实内容连同坐标一起回给 agent 重算,不会盲目覆盖)。`summary` 必填,一句话说明这次改了什么。整篇重写就是把区间设成整个文件,不是单独的工具。

这两个工具**直接对磁盘操作**,不要求目标文件当前开在某个 Preview tab 里;改完之后 Dozer 现有的文件系统监听会让已打开的干净 tab 自动刷新,并额外自动定位、短暂高亮到刚被改的位置。每次成功的精确修改都会写进一张新的历史表(`file_edit_history`),但 Phase 1 这张表只由 GUI 读取,不额外开一个"查历史"的 MCP 工具给 agent。

Goose、Aider 这两家因为没有 MCP 通道,拿不到这两个工具;spec 里的应对方案是当前会话是 Goose/Aider 时,由 Dozer 另外并行 dispatch 一个 headless v8agent 去执行精确修改(历史记录署名 `v8agent`,如实反映谁动的手)——这条兜底路由要等 Phase 2("发送到上下文"提供一个结构化的意见输入框)才有触发信号,Phase 1 阶段还用不上。

### Git Log 面板

- **`git_log_list(max_count?, path?)`**——只读,进程内读仓库(不需要 `dozerd`,也不需要 GUI)。从 HEAD 起按时间倒序返回提交:`id`(完整 40 位)、`short_id`、父提交、作者名(不含邮箱)、作者时间(Unix 秒)、`summary` 与 `body`(首行以外的说明,超过 2000 字符按字符截断并置 `body_truncated`)。`max_count` 默认 20、上限 200,多取一条判断 `has_more`;`path` 只看改动过该路径的提交,路径相对仓库根、按字面匹配、不跟踪重命名。工作目录在仓库子目录里也可以。
- **`git_log_files(commit)`**——只读。列出一个提交改动的文件:`path`(相对仓库根)与 `change`(`added`/`modified`/`deleted`/`renamed`/`copied`/`type_change`)。`commit` 必须是 40 位完整 id(短 id 直接报参数错误),合并提交相对第一父提交,不做重命名检测,超过 500 个文件截断并置 `truncated`。
- **`git_log_selection()`**——只读,问 GUI。返回用户此刻在 Git Log 面板里选中的提交(`id`/`short_id`/`summary`/作者名/时间)与选中的文件(若选中了)。没有选中时 `selected` 为 `null`,`reason` 说明原因(面板没开、显示的是别的项目、还没选、项目尚未载入)。它需要 GUI,只在 `full` profile 里出现。

这三个工具都**不返回 diff/patch**:需要某个提交的代码差异时,agent 自己跑 `git show`。目录不在任何 git 仓库里、或仓库还没有提交时,`git_log_list` 分别明确报错 / 返回空列表。

### Todo 面板

- **`list_todos`**——列出当前项目的任务(id/文字/是否完成/创建者与最后修改者)。
- **`add_todo`**——新增一条任务,置顶到列表最前。
- **`toggle_todo`**——勾选/取消勾选完成状态。
- **`edit_todo_text`**——改任务文字。

四条工具返回的每条任务都带 `created_by` 与 `updated_by`:写请求由调用方声明归属,取值是 `"user"`(GUI 或人触发的动作)、`AgentKind::label()`(如 `"claude"`/`"codex"`,未知会话种类记它实际的标签)、或 `"external"`(没有会话环境变量的外部 agent);未知/旧数据为 `null`。`updated_by` 只在文字或完成状态变化时更新,排序/计划日期/分类/指派不改它。卡片上只有创建者或最后修改者是 agent 或 `external` 时才显示一行来源小字。

Todo 的权威存储是 `dozerd` 的 SQLite(2026-09 已从早期的 `.dozer/todo.md` 纯文本迁移过来),所以这几个工具是 agent 能碰到任务列表的**唯一**渠道,不是"文件本来就能改,MCP 只是图方便"。列表侧还有排序、到期日期、分类、指派、"派给现有会话"等能力(见 [Todo 面板](panels.md#todo)),目前都只在 GUI 里,没有对应的 MCP 工具——包括删除:没有 `remove_todo`。

### Project 面板 → 共享记忆

- **`write_memory`**——按标题在项目内 upsert(标题已存在就更新,不存在就新建),参数 `title`/`body`/`kind`/`description`。
- **`list_memories`**——列出当前项目的共享记忆(标题/分类/摘要/最后更新方,不含正文)。
- **`get_memory`**——查一条记忆的完整正文 + 最近改动历史,`title_or_id` 可传标题或数字 id。

这是 Claude Code/CodeBuddy/Codex/OpenCode/v8agent 五家共用的一份记忆(goose/aider 因为没有 MCP 通道,仍是已知的覆盖缺口)——写入即时对其它 agent 可见,不是"碰巧都读同一个本地文件"式的尽力而为。**刻意不提供 `delete_memory`**:删除权限不给 agent,只能人工在 Project 面板里删(删除后历史记录仍保留可查)。

### Conversations 面板(会话总结)

- **`submit_session_summary`**——参数 `title`(≤200 字符)、`summary`(≤200 字符,涉及多个事件建议分点)。把这次会话的标题和摘要记录到 `dozerd`,回填到 [Conversations 面板](agents.md#agent-面板-vs-对话历史) 里对应会话的展示上。

按工具描述本身的措辞:只应该在**被明确要求总结这次会话时**调用一次,不应该主动、反复调用。这个方向目前是单向的——agent 能写总结,但没有对应的 `list_session_summaries`/`get_session_summary` 能读回其它会话的总结,想看历史总结只能在 GUI 里翻。

## Web 浏览器面板：Browser Use

浏览器面板的 Browser Use 工具全部是 `browser_*`（29 个），完整说明、限制与故障处理见
**[Browser Use 指南](browser-use.md)**。

- 发布包里随包 CEF（Chromium）上它们真实可用：观察、基于 ref/css/role/label 的点击/填充/键入/拖拽/等待、截图、对话框、诊断、上传下载，以及页签管理与前进/后退/刷新。
- 不带 CEF 的构建（默认 `cargo build`）里它们返回 `unsupported_capability`。

工具操作**当前 agent 会话所属项目**的浏览器，复用面板里的页面和登录状态。读取/操作页面时最好把浏览器面板放在屏幕上；导航与历史动作在面板不在屏幕上时由后台渲染执行。

起点永远是 `browser_targets`：它返回稳定 `tab_id`（`tab-3`）、target（`target_id` + `generation`）、URL/标题，以及这些 target 属于哪个项目。之后：

| 工具 | 作用 |
| --- | --- |
| `browser_observe` | 读页面文本、可交互元素与 `elements[].element` ref（默认只看可见元素、最多 120 个、正文 8000 字） |
| `browser_tab_new` / `browser_tab_activate` / `browser_tab_close` | 打开、切换、关闭页签 |
| `browser_navigate` / `browser_back` / `browser_forward` / `browser_reload` | 导航与历史 |
| `browser_click` / `browser_fill` / `browser_type` / `browser_press_key` / `browser_hover` / `browser_check` / `browser_select` / `browser_scroll` / `browser_drag` | 输入 |
| `browser_wait` | 条件等待（element_visible / text_contains / url_matches / document_ready…） |
| `browser_screenshot` / `browser_frames` / `browser_dialogs` / `browser_dialog` / `browser_diagnostics` / `browser_upload` / `browser_downloads` / `browser_cancel_download` / `browser_operation` / `browser_cancel` | 截图、frame、对话框、诊断、上传下载、operation 查询与取消 |

典型顺序：`browser_targets` → `browser_observe` → 用 `elements[].element`（重新 observe 后旧 ref 失效）、css、role+name 或 label 定位 → 输入工具 → `browser_wait` 等业务结果 → 再 observe 验证。
操作「完成」不等于页面副作用已经发生：导航与提交之后要重新观察。

错误通过 MCP `isError: true` 加结构化 `error.class/message` 返回；`element_not_found`、`ambiguous_target`、`stale_element`、`page_not_ready`、`user_interrupted` 各自对应不同的下一步，见 Browser Use 指南。旧版 schema-v1 的 `browser_use` 工具已于 2026-12-11 删除。

## profile:`helper` / `daemon` / `full`

`dozer-mcp serve --profile <名字>` 决定这个 server 提供哪一层工具(分层依据见
[设计文档](../superpowers/specs/2026-12-11-panel-capability-mcp-design.md) §7.5)。
不带 `--profile`(或显式 `--profile full`)就是原来的行为,仍然要求 `DOZER_SESSION_ID`。

| profile | 工具集合 | 谁用 | 需要什么 | dozerd 没运行时的表现 | 外部写入如何标记 |
|---|---|---|---|---|---|
| `helper` | L1:文件工具 `locate_in_file`、`apply_precise_edit` + Git Log 读取 `git_log_list`、`git_log_files`(全部进程内) | 任何 agent,包括完全不用 Dozer 的场景 | 只要工作目录 | 不受影响(根本不连 dozerd) | 不写 Dozer 数据,无来源可标 |
| `daemon` | L1 + L2:文件工具 + 待办 4 个 + 记忆 3 个(+ 有会话时的 `submit_session_summary`) | 没有在 Dozer 里拉起、但想操作 Dozer 的外部 agent | 工作目录 + `dozerd`(Dozer 可以不开界面) | `tools/list` 正常;调用 L2 工具时报 `dozerd 未运行`,不会自动拉起 | 记忆的 `created_by`/`updated_by` 记 `external` |
| `full` | 全部 55 个(L1 + L2 + L3 预览/浏览器/Git Log/SSH) | Dozer 内集成的 agent | `DOZER_SESSION_ID` + `dozerd` + GUI 里的面板 | L2 工具可用、L3 工具报错 | 与今天一致(会话的 agent 标签) |

## daemon 模式:给没有集成进 Dozer 的 agent 操作待办与记忆

`dozer-mcp serve --profile daemon` 给**不是由 Dozer 启动**、但想让 agent 帮你看
待办/写项目记忆的场景用。它不需要 `DOZER_SESSION_ID`,也不需要 Dozer 界面开着;
`dozerd` 必须在运行,但只有调用待办/记忆这类工具时才会连它。

```json
{
  "mcpServers": {
    "dozer-daemon": {
      "command": "dozer-mcp",
      "args": ["serve", "--profile", "daemon"]
    }
  }
}
```

归属规则:

- **项目按工作目录判定。** agent 的 MCP 进程在哪个目录里起来(或它自己 `cd` 到哪),
  就落到包含该目录的已登记项目;嵌套项目取最内层。工作目录不在任何已登记项目里
  时直接报错并点出该目录,不会猜一个"第一个项目"。
- **不借用同目录的 Dozer 会话。** 即使恰好有个 Dozer 终端会话的目录相同,外部
  agent 也不会被算成那个会话:写记忆时 `updated_by` 是 `external`,不是那个会话的
  agent 标签。
- **环境里有 `DOZER_SESSION_ID` 时按 Dozer 内的规则走。** 如果你确实在 Dozer
  拉起的终端里跑它,会话归属与 `full` 完全一致(包括"工作目录在别的项目时按目录
  改判"的既有行为),`submit_session_summary` 也会出现在工具列表里。
- **dozerd 没在运行时**,`tools/list` 仍然成功(工具照常列出),调用待办/记忆时
  返回 `dozerd 未运行(连接 … 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它`。
  先启动 Dozer(或 `dozerd`)再重试即可。
- 外部 agent 写的待办**不记来源**(与 Dozer 内写的一样,`created_by` 要等后续版本);
  记忆的 `created_by`/`updated_by` 记 `"external"`。

## helper 模式:给没有集成进 Dozer 的 agent

`dozer-mcp serve --profile helper` 是一种独立的运行方式,给**不是由 Dozer 启动**的外部 agent 用(比如你自己在终端里直接跑的 agent,或者一个没接 Dozer 会话的编辑器插件)。它不需要 `DOZER_SESSION_ID`、不需要 `dozerd`、不需要打开 Dozer。

在 agent 的 MCP 配置里这样写:

```json
{
  "mcpServers": {
    "dozer-helper": {
      "command": "dozer-mcp",
      "args": ["serve", "--profile", "helper"]
    }
  }
}
```

它提供四个工具,而且是在 agent 自己的进程里直接运行的:

- **`locate_in_file`**——只读,在文件里搜一段文字并返回精确坐标。
- **`apply_precise_edit`**——精确替换给定区间,`expected_text` 与磁盘不符就返回 `conflict`,不写盘。
- **`git_log_list` / `git_log_files`**——只读,直接从工作目录所属的 git 仓库读提交历史与单个提交的改动文件。

和 Dozer 内那套的差别:

- **只有这四个。** Todo、共享记忆、预览上下文、浏览器、会话总结、`git_log_selection` 都需要 `dozerd` 或 GUI,helper 里不存在。`tools/list` 只会列出这四个。
- **不记编辑历史。** 修改结果的 `history_id` 恒为 `null`(Dozer 内那条路径会写 `file_edit_history`)。
- **项目根 = 工作目录本身。** 从进程工作目录向上找第一个含 `.git` 的祖先(目录或 linked worktree 的 `.git` 文件都算),找不到就用工作目录;相对路径与路径逃逸(`../`、绝对路径、符号链接)的约束与 Dozer 内一致。`git_log_*` 用同一个工作目录向上查找仓库。
- **不写任何 agent 配置。** `dozer-mcp install` 注册的始终是完整模式;helper 由你自己按上面的片段配置。

不带 `--profile`(或显式 `--profile full`)就是原来的行为,仍然要求 `DOZER_SESSION_ID`。

## SSH 面板:让 agent 使用你配置的主机

SSH 面板有 8 个工具(只在 `full` profile 里,需要 Dozer 界面开着)。agent 只说"在哪台主机上做什么",**看不到**密码、私钥口令和私钥内容——这些始终留在 Dozer。除 `ssh_list_hosts` 外,**每次调用都会弹出确认框**,等你批准;怎么使用见 [面板参考 · SSH · 让 agent 使用主机](panels.md#让-agent-使用主机)。

- **`ssh_list_hosts`**——只读,不需要审批,不连接任何主机。列出当前项目的主机(id、名称、地址、端口、用户名、认证方式、是否设为自动执行)。
- **`ssh_exec(host, command, timeout_secs?)`**——在主机上执行一条命令,返回退出码、stdout、stderr。无终端、stdin 立即结束(会等待输入的命令会失败而不是挂住);Dozer 默认最多等 60 秒,上限 600 秒,`timed_out` 只表示 Dozer 不再等待,远端命令可能仍在运行,重试前先检查;每路输出最多 64 KiB,超出时保留开头 16 KiB 与结尾、中间标注省略的字节数。
- **`ssh_sftp_list` / `ssh_sftp_read` / `ssh_sftp_write` / `ssh_sftp_remove`**——列目录(最多 2000 条)、读 UTF-8 文本(默认 256 KiB、最多 1 MiB)、写文本(最多 1 MiB,默认不覆盖已有文件)、删除一个文件或空目录(不递归)。
- **`ssh_sftp_upload` / `ssh_sftp_download`**——在项目目录内的一个本地文件和远端之间传单个文件(最多 64 MiB),内容不经过 agent 上下文;**从不覆盖**已有的目标。

`host` 参数可以是主机 id 或精确的名称。GUI 没开时这些工具返回 `provider_unavailable`。

## 没有对应 MCP 工具的面板

Database、Usage 目前都没有专属 MCP 工具(Files、Git Log、SSH 面板已经有工具,见上面各节,不再算在这里)。原因不完全一样:

- **Database**:面板里保存的是连接凭证(密码,存在钥匙串或加密配置里)。要把"查询这个已保存连接"开放给 agent,等于把凭证访问权也间接给了 agent,目前没有做,也还没有想清楚权限模型。SSH 的做法(凭证留在 Dozer、每次操作经你批准)可以参考,但还没有为 Database 设计。
- **Usage**:纯粹是还没做,不涉及凭证或"agent 自己就能做"这类边界问题。

## 下一步可以达到的能力(探索方向,不是承诺)

以下是几个在现有代码/协议基础上"顺手就能做"的方向,尚未有 spec 或排期,列出来是为了让"现在有什么、缺什么"更完整,不代表已经决定要做:

- **Usage 面板自查用量**:agent 查自己当前会话/项目的 token 用量,用来自我判断要不要收敛输出长度。只读,不涉及凭证。
- **Todo 面板补齐删除/分类/到期日期**:`reorder`/`set_category`/`set_plan_date`/`assign_agent` 这些能力在 `dozerd` 的 `TodoStore` 里已经存在,只是还没接出对应的 MCP 工具;删除是否要开放给 agent 需要单独决定(参考共享记忆"删除只能人工做"的既有先例)。
- **Database 面板的只读能力**(比如"列出已保存连接名"而不涉及凭证):比直接暴露查询能力风险低很多,但目前也还没有设计。
- **Files 面板 Phase 2-4**:上面"Files 面板(设计已定,尚未实现)"一节只是 Agent-native 文件编辑器的 Phase 1(纯文本、精确修改)。Phase 2(右键"发送到上下文")、Phase 3(agent 上下文列表 + 修改历史弹窗 UI)、Phase 4(表格/图片定位)都已经在 spec 里拆出来了,但都还没单独 brainstorm 出各自的设计,不算"探索方向"这种未定案的东西,是已经排好队、只是还没写的后续阶段。

## 运行前提

`dozer-mcp serve`(完整模式)需要环境变量 `DOZER_SESSION_ID`——这个变量只会在 Dozer 自己启动的 PTY 会话里存在,所以这个 server **只能在 Dozer 启动的 agent 会话内部工作**,靠这个变量反查"这是哪个项目、哪个会话",不需要你另外传任何配置。它通过和 GUI 一样的本地 Unix Domain Socket 连回 `dozerd`。只想要文件定位/编辑、不要 Dozer 的 agent 用上面的 [helper 模式](#helper-模式给没有集成进-dozer-的-agent),它没有这个前提;想按工作目录操作 Dozer 的待办/记忆、但不在 Dozer 里跑,用 [daemon 模式](#daemon-模式给没有集成进-dozer-的-agent-操作待办与记忆)。
