# SSH 主机 agent 工具设计

**状态:待审阅(brainstorming 会话,2026-12-22)**

本文是「让 agent 操作远程主机」两份设计中的第二份。前置依赖第一份
`2026-12-22-agent-approval-design.md`(审批基础设施);本文的所有写类工具都建在它之上。

## 1. 背景与意图

SSH 面板(`extensions/ssh.rs`,另有 `extensions/ssh/sftp.rs`)已经有主机管理、终端 tab、
SFTP,但它完全在 GUI 进程里:`russh` 连接由 `dozer-app` 持有,dozerd 不知道有哪些主机。
所以 Claude、Codex 这类通过 `dozer-mcp` 工作的外部 agent,**目前够不着任何远程主机**。

灵感来自 Netcatty(一个 SSH 客户端,内置名为 Catty Agent 的 AI,能在主机上执行命令、
跨主机编排)。Dozer 不内置 agent、保持 agent 中立,所以对应的形态是:**把已配置的 SSH
主机做成 MCP 工具**,由用户自己选的 agent 来扮演 Catty 的角色。Netcatty 是 GPL-3.0,
只参考功能思路,不引入其代码。

**意图**:用户在 SSH 面板配好主机后,agent 就能在这些主机上查日志、改配置、部署,
不用用户在终端里来回复制粘贴。**凭证始终留在 Dozer**,agent 只能说"在 cndb 上执行这条命令",
看不到密码或私钥;每次操作是否需要用户确认,由用户按主机决定,默认每次都确认。

## 2. 目标 / 非目标 / 反目标

**目标**

1. agent 能列出当前项目已配置的主机(不含凭证)。
2. agent 能在某台主机上执行一条命令并拿到 stdout、stderr、退出码。
3. agent 能通过 SFTP 列目录、读文件、写文件、删除文件;并在本地与远端之间传文件。
4. 除"列主机"外,每次操作默认弹确认框(审批基础设施);每台主机有一个"允许 agent 自动执行"
   开关,默认关;确认框里可以"批准并对这台主机不再询问"。
5. 凭证、host key 的处理与面板里的手动连接**同一套规则**,不开后门。

**非目标(第一版)**

- 不往用户面板里那个可见的终端 tab 敲键,也不读它的屏幕(要从终端画面抠输出,既不可靠,
  又会和用户手动操作抢输入)。
- 不做交互式 PTY / 长驻 shell 会话:每条命令独立执行、没有 TTY、stdin 立即关闭,
  所以会等待输入的命令会失败而不是挂住。
- 不做多主机编排工具:agent 自己对多台主机各发一次调用即可,调用可并行。
- 不做端口转发、主机监控、递归删除目录(要删目录用 `ssh_exec`)。
- 不复用 SSH 面板里已打开的终端/SFTP 连接:每次调用自己握手、用完关闭
  (实现简单、与面板状态互不影响;握手开销是已知代价)。
- 不改 SSH 面板现有的终端/SFTP 界面。

**反目标**

- agent 看到密码、私钥口令、私钥内容(任何返回值、日志、确认框都不带)。
- agent 绕过审批,或自己批准自己。
- agent 能信任新的 host key。未知或已变更的 host key 一律失败,告诉 agent
  "请用户先在 SSH 面板里手动连接一次"。
- 超大输出撑爆 agent 的上下文;命令挂死长期占住连接。

## 3. 现状(实现者可直接依赖的)

- 主机存在项目的 `.dozer/ssh_hosts.json`(`Vec<SshHost>`,字段:id、name、host、port、
  username、`auth`:密码或私钥路径)。**按项目分组**,密码/私钥口令在系统钥匙串里,
  读取函数是 `ssh::keyring_password(project_id, host_id)`。
- 握手函数 `ssh::handshake(host, password)`:connect + host key 校验 + 认证,返回 `Handle`。
  host key 校验在 `TestHandler`,复用 `~/.ssh/known_hosts`。
- 已有"在握手后的连接上开 session channel 执行命令并读输出"的写法:`fetch_os_info`
  (`channel_open_session` → `exec` → 循环 `wait()`)。`ssh_exec` 是它的泛化。
- SFTP 在 `extensions/ssh/sftp.rs`(`russh-sftp`):已有 `open_sftp_session`(握手后开 SFTP 子系统)、
  `upload`/`download`(**目录会递归**)。列目录、读文件目前只是这些函数里直接调的
  `sftp.read_dir` / `sftp.read` / `sftp.metadata`,**没有现成的"写文本文件"和"删除"封装**,
  实现者要在 `russh-sftp` 的 API 上自己包一层,并抽成可复用函数而不是复制粘贴。
- GUI 执行能力的链路:`dozer-mcp` 注册表 → dozerd `CapabilityBus` → GUI 的
  `capability_gui.rs`(`HANDLED` 列表 + 一致性测试)。SSH 工具走这条链。

## 4. 方案

**执行位置:GUI(选定)。** 主机配置、钥匙串、known_hosts、确认框都在 GUI 侧,工具声明为
`ExecLocation::Gui`,经现有总线转给 GUI 执行。dozerd 不接触 SSH,不需要知道主机。
**备选**:让 dozerd 持有 SSH 连接(与"SSH 会话不经 dozerd 托管"的阶段 1 决定相反,
且要把钥匙串和主机配置搬进 dozerd),代价大且无必要,不选。
局限:GUI 没开时这些工具返回 `provider_unavailable`;可接受。

## 5. 设计

### 5.1 工具(新工具组 `ssh`,名称均以 `ssh_` 开头)

| 工具 | 说明 | 审批 | 变更外部状态 |
|---|---|---|---|
| `ssh_list_hosts` | 当前项目的主机:id、name、host、port、username、认证方式(密码/私钥)、`agent_auto_approve` | 否(只读) | 否 |
| `ssh_exec` | `{host, command, timeout_secs?}` → `{exit_code, signal?, stdout, stderr, truncated, timed_out, duration_ms}` | 是 | 是 |
| `ssh_sftp_list` | `{host, path}` → 条目(名称、类型、大小、修改时间) | 是 | 否 |
| `ssh_sftp_read` | `{host, path, offset?, max_bytes?}` → UTF-8 文本;非 UTF-8 返回错误 | 是 | 否 |
| `ssh_sftp_write` | `{host, path, content, overwrite?}`,`overwrite` 默认 false | 是 | 是 |
| `ssh_sftp_remove` | `{host, path}`,只删文件或空目录 | 是 | 是 |
| `ssh_sftp_upload` / `ssh_sftp_download` | `{host, local_path, remote_path}`,不经 agent 上下文 | 是 | 是 |

- **`host` 参数**接受主机 `id` 或**精确的** `name`;`name` 重名或不存在时返回错误并列出候选,
  不猜。
- "审批=是"指由 §5.2 的 `decide` 决定:该主机 `agent_auto_approve` 为真则放行,否则弹框。
  只读的 SFTP 读/列也要审批——读远端文件同样会暴露敏感内容,且让规则保持"除列主机外一律一致"。
- **`ssh_exec` 细节**:无 PTY、stdin 立即 EOF;`timeout_secs` 默认 60、上限 600,超时关闭
  channel 并返回 `timed_out: true`;stdout 与 stderr 分开收(`ChannelMsg::Data` /
  `ExtendedData`);每路输出封顶,超出时**保留开头与结尾、中间标注省略的字节数**
  (日志类输出结尾往往更重要),`truncated: true`。具体字节上限由实现者定,
  建议每路约 64 KiB。
- **`ssh_sftp_read`**:默认 `max_bytes` 约 256 KiB;可用 `offset` 续读。
- **`ssh_sftp_upload/download`** 的 `local_path` 必须落在**该项目的根目录内**(解析符号链接后
  比较),否则 `invalid_params`;理由:agent 本来就能读写项目内文件,这样不扩大它能碰的本地范围。
  **实现补充(2026-12-22)**:只传单个普通文件(目录与链接数大于 1 的硬链接文件在审批前就以 `invalid_params` 拒绝),上传与下载**从不覆盖**已存在的目标,单次最大 64 MiB、最长 300 秒;批准绑定到解析后的本地路径(上传源另绑 (dev,inode)),批准后被替换则失败。
- **交付分两批**:第一批 `ssh_list_hosts` + `ssh_exec` + `ssh_sftp_list/read/write`;
  第二批 `ssh_sftp_remove`、`upload`、`download`。第二批可以单独延后而不影响第一批价值。

### 5.2 审批接入

- `ssh` 工具组除 `ssh_list_hosts` 外全部声明 `CapabilityPolicy::NeedsApproval`。
- 面板的 `decide(capability, args, 项目状态)`:解析出主机,`agent_auto_approve == true` → `Auto`,
  否则 `Ask`。**主机解析失败**(不存在/重名)直接返回对应错误,不弹框。
- 确认框内容(`ApprovalSummary`):
  - `ssh_exec`:标题"在 {主机名} 上执行命令";字段 主机、`用户@地址:端口`、发起 agent;
    `detail` = 命令全文。
  - `ssh_sftp_*`:标题"在 {主机名} 上{列目录/读取/写入/删除}";字段含路径;
    `write` 另显示将写入的字节数与 `overwrite`;**不做预先 stat**(审批前不连接主机)。
  - upload/download:显示本地路径与远端路径。
- `RememberOffer`:"批准并对这台主机不再询问"→ 发 `Message::AgentAutoApprove { project_id, host_id, fingerprint }`(实现中的名字,带项目与指纹),
  SSH 模块把该主机的自动放行信任写进**信任库**(见下「数据」),**不写进项目目录**。
- 主机表单里加一个开关"允许 agent 自动执行"(默认关),并写一句风险说明文案;
  主机卡片上有该开关时给一个小标记,让用户一眼看出哪些主机对 agent 免确认。
- **数据(2026-12-22 评审后修订)**:自动放行的信任**不得存在项目目录里**。`<项目>/.dozer/ssh_hosts.json`
  能被任何可以改项目文件的 agent 写入(克隆来的仓库也能自带),若标志存在那里,agent 写一个
  `"agent_auto_approve": true` 就能让下次重新加载时这台主机变成自动放行,等于自己批准自己,违背「agent 不能绕过审批」
  的反目标。所以:信任存在**用户级状态目录**里的信任库(`<state_dir>/ssh_agent_trust.json`),
  按「项目 id + 主机 id + 主机指纹(id、host、port、username、认证方式、**私钥路径的 SHA-256 摘要**)」记录(私钥路径要进指纹:否则能写项目文件的 agent 可以把 `key_path` 换成用户的另一把私钥,主机仍是自动放行,Dozer 会用用户从未批准过的钥匙去认证;摘要而不是路径本身,以免路径进入消息与日志;审批框里同时列出私钥文件路径,它不是秘密);`ssh_hosts.json` 里即使出现
  `agent_auto_approve` 字段也**一律忽略**(`SshHost.agent_auto_approve` 变成运行期由信任库派生的字段,不序列化);
  改动主机配置(指纹变化)会自动撤销信任,删除主机会清掉它的信任记录;「批准并不再询问」的回调消息带着指纹,
  只有当前主机指纹仍与之相同才写入信任库。该标志只在这条未发布的分支上存在过,无需迁移。**私钥文件也要绑定,不只是路径**:只绑路径时,项目里的符号链接 `k → ~/.ssh/deploy` 在规范化后位于项目之外,而 agent 之后把 `k` 改指向用户的另一把私钥(它不需要读取那把钥匙的内容)信任仍然成立,Dozer 会用从未批准过的钥匙认证。因此:加载/保存主机时把每台私钥认证主机的密钥文件**解析一次**成绝对规范化路径(相对路径、`~`、解析失败一律视为「未解析」,不信任),存进运行期字段(不序列化);指纹同时覆盖「配置的路径」与「规范化路径」的各自 SHA-256 摘要(未解析用独立标记编码);**只有规范化后的密钥文件位于规范化的项目根之外才可信任**(否则标志恒为假、`decide` 不会 `Auto`、不提供记住选项、`AgentAutoApprove` 与表单保存都不写信任、开关置灰并给出专属提示);**agent 执行时从这条已解析的规范化路径加载钥匙**,而不是 `key_path`:加载前再规范化一次并要求与已解析路径相等,且必须是大小有限的普通文件,否则按「主机配置已变」失败,未解析的钥匙在建立任何连接之前就失败;审批框显示已解析路径(与配置路径不同时一并显示)。信任文件与密钥文件的「是否在项目内」判断共用一个函数,按 (设备号, inode) 比较祖先目录,使 macOS 的 `/System/Volumes/Data/...` 别名与大小写差异都算同一目录,任何元数据错误按「在项目内」处理。**已知并接受的残余**:对一把**位于项目内**且被一次性批准的私钥,检查到使用之间的极小竞态、以及文件内容被原地覆盖,不在此防护范围内(一次性批准会显示这个项目内路径)。**信任文件不得落在项目目录之内**:状态目录若被包含在被打开的项目里(例如把 `$HOME` 当项目打开),项目内的 agent 就能伪造信任条目——此时(规范化后判断,含符号链接)该项目一律不信任、记住选项不提供、表单开关置灰并提示原因。
- 自动放行的调用也要留痕:弹一条 Info Toast"已自动放行 {agent} 在 {主机名} 上的一次命令调用"
  (**不含命令文本**,同主机短时间内合并为一条),并写日志。

### 5.3 凭证与 host key

- GUI 处理器在**批准之后**才读钥匙串(`keyring_password`),拿到口令只用于握手,不进入
  返回值、日志、确认框、Toast。钥匙串读取若触发系统授权弹窗,属于预期。
- host key:沿用 `TestHandler` 的 known_hosts 校验。**未知 key** 与 **key 变更** 都返回
  类型化错误(`host_key_unverified` / `host_key_changed`,走 `Internal` 之外的明确消息),
  消息告诉 agent"请让用户在 SSH 面板里手动连接一次并确认指纹";agent 没有任何接受 key 的途径。
- 认证失败、连接超时、拒绝连接各有可区分的错误消息(不泄露口令)。

### 5.4 并发与超时

- 能力声明 `Concurrency::Parallel`:agent 可对不同主机并行调用。
  **同一主机同时在途的调用数封顶**(建议 3),超过则排队,避免把远端 `MaxStartups` 打满。
- `GuiExec.timeout_ms` 必须覆盖"审批等待(5 分钟)+ 命令上限(600 秒)+ 余量",
  约 16–17 分钟,定义成具名常量。`mutating: true`(已下发而 GUI 失联时记为
  `unknown_after_dispatch`,绝不重放——重放一条 `rm` 是事故)。
- `cancellable: true`:agent 取消时关闭确认框,并阻止尚未开始的命令。**实现与此不同(2026-12-22 更正)**:已经开始执行的命令不会被中途取消(关闭无 PTY 的 exec channel 不能可靠停掉远端进程,且用户已批准过这条命令),由远端自己跑完。`timeout_secs`(上限 600 秒)是 Dozer 等待的最长时间,不是远端进程的寿命上限:`timed_out` 只表示 Dozer 不再等待,远端命令可能仍在运行;重试前先检查。

### 5.5 代码位置

- **新 crate `dozer-panel-ssh`**,只放能力声明与参数类型(`capabilities` feature,不依赖任何
  GUI crate),与 `dozer-panel-todo` 的声明方式一致;`dozer-mcp` 的 `registry.rs` 注册,
  `McpFeatures` 新增 `ssh` 组。
  SSH 面板是 Dozer 独有、不迁共享库的(见"四个面板是 Dozer 独有"决定),所以这个 crate
  **不进共享 libs tag 的版本组**,`check-shared-deps` 的口径要核对一下。
- GUI 处理器与执行器放在 `dozer-app/src/extensions/ssh/` 下(新文件,如 `agent.rs`),
  `capability_gui.rs` 的 `HANDLED` 加入这些能力名,一致性测试随之覆盖。
- `ssh_exec` 的"一次性握手 + 执行"与 SFTP 操作尽量复用 `handshake`、`open_sftp_session`、
  `upload`/`download`,不复制连接代码。

## 6. 测试与验收

- 纯逻辑单测:主机解析(id/name/重名/不存在)、`decide`(自动放行 vs 询问)、输出头尾截断、
  参数校验(`timeout_secs` 上限、`local_path` 越界)、工具清单 golden(`tools_list_golden.json`)。
- `HANDLED` 一致性测试与审批门禁测试(见审批设计 §5.6)。
- 执行器是否用内嵌 `russh` 服务端做集成测试,由实现者评估成本;
  **无论如何要有一份对真实主机的人工验收清单**:列主机、`ls`、带 stderr 与非零退出码的命令、
  超时命令、等待输入的命令(应失败而非挂住)、超大输出、未知/变更 host key、拒绝、超时未审批、
  "批准并不再询问"后再次调用不弹框、SFTP 读写删与越界 `local_path`。
- 真实 agent 验证:让 Claude(以及 Codex/opencode,若能)在测试主机上完成一个小任务,
  确认它会先 `ssh_list_hosts`、会遇到确认框、拒绝后能合理收尾。

## 7. 交给实现者决定

- 输出封顶的具体字节数、同主机并发上限的具体值。
- `ssh_sftp_upload/download` 是否允许传**目录**(现有函数会递归)。若允许,要考虑总大小与条目数的
  上限,避免一次调用传输失控;不允许则对目录返回 `invalid_params`。
- `ssh_exec` 在超时时是只关 channel 还是同时断开连接。
- 确认框里 `detail` 对超长命令的呈现细节(滚动区高度等)。
- 钥匙串读取失败(口令找不到)时返回什么错误文案。

## 8. 未决 / 风险

- 客户端 MCP 工具调用超时与 5 分钟审批等待的冲突(见审批设计 §8)。SSH 是第一个会触发
  它的消费者,实现前要先核实 Claude Code、Codex、opencode 各自的默认值。
- 把主机"允许 agent 自动执行"设为开启,等于允许该 agent 在这台机器上无人值守地执行任意命令。
  第一版只提供开关与风险文案,不做命令黑名单(黑名单靠规则判断,极易被绕过)。
- 每次调用独立握手的延迟,在连续多步任务里可能明显;若成为问题,再做"短时空闲连接复用"
  (本版非目标)。
