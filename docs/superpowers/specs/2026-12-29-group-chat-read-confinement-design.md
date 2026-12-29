# 群聊成员 agent 读取范围收窄

日期:2026-12-29。任务:todo #459。状态:已批准(2026-12-29)。

## 1. 意图

群聊成员 agent 能读项目外的任意文件(如 `~/.ssh`),同时又能联网(`WebFetch`/`WebSearch`)。群消息或项目文件里夹带的指令可以诱导它读出密钥并发到外部。2026-10-27 的调研接受了"读取不限项目目录",前提是当时**禁联网**;2026-12-24(todo #370)放开联网后前提不再成立。

目标:**群聊成员 agent 的文件读取限定在项目目录内**(按解析符号链接后的真实路径判断),保留联网和任务工具。

## 2. 非目标

- 项目目录**内**的敏感文件(`.env`、仓库里的密钥)仍可读、可发出。
- 不限制联网目的地。
- 不改总结 / 任务处理(`headless_agent.rs`)的读取范围:它们不联网,另行评估。
- 用户把 `$HOME` 或 `/` 登记成项目时,收窄没有意义,本期不处理。
- 不做系统级沙箱。

反目标:为了收窄而让某家 agent 静默丢掉用户的模型 / 服务商 / 代理配置,或让任务工具连不上。

## 3. 已单独处理

Codex 会执行用户 `~/.codex/rules/*.rules` 里 `allow` 的命令,且跑在沙箱外(实测群聊参数下 `git add -A`、`curl` 成功)。已在 `group_adapter.rs` 与 `headless_agent.rs` 加 `--ignore-rules`,不属于本 spec 的实现范围。

## 4. 方案取舍

| 方案 | 取舍 |
|------|------|
| **A. 各家自带机制收窄(选定)** | 保留联网;四家各一套,CLI 升级可能失效,需要真实 CLI 冒烟 |
| B. 撤掉联网 | 改动最小;丢掉 #370 的功能,项目外内容仍会发给模型服务商 |
| C. 外层系统沙箱 | 规则统一;要放行各家凭据目录,改动大,未验证 |

用户于 2026-12-29 选 A,Codebuddy 用钩子。

## 5. 实测依据

版本:claude 2.1.358、codex-cli 0.174.0、qodercn 1.2.3、codebuddy 2.191.3。临时目录内放项目内文件、项目外文件、项目内指向外部的符号链接。

| agent | 现状 | 选定做法下 |
|-------|------|-----------|
| Claude | 项目外、符号链接均可读 | `--restricted` 下两者都拒;`Grep` 项目外也拒;`WebFetch` 与三个任务工具可用 |
| Codex | 项目外可读 | 权限配置下项目外、符号链接、项目外 `view_image` 均拒;写被拒;关网 + `--ignore-rules` 后 `curl` 失败 |
| Qodercn | 项目外、符号链接均拒 | 不变 |
| Codebuddy | 项目外可读 | 不预放行读取工具后,直接项目外路径被拒,**符号链接仍可读**;命令行 `--settings` 注入的 `PreToolUse` 钩子生效 |

Codebuddy 钩子行为:stdin 是 JSON,含 `tool_name`、`tool_input`、`cwd`;`Read` 用 `file_path`,`Grep`/`Glob` 用 `path` + `pattern`。**只有退出码 2 拦截**;退出码 1、钩子程序不存在都放行。

## 6. 设计

四家都在 `crates/dozerd/src/group_adapter.rs::build_turn_command`。共同原则:**起不了受限的 agent 就让这次发言失败**,绝不退回宽松参数。

### 6.1 Claude

- 加 `--restricted`;加 `--tools "Read,Grep,Glob,WebSearch,WebFetch"`(受限模式默认去掉 `WebFetch`,必须点名)。保留现有 `--allowedTools`、`--disallowedTools`、`--permission-mode default`、`--strict-mcp-config`。
- `--restricted` 忽略用户 / 项目 settings。从用户 `settings.json`(尊重 `CLAUDE_CONFIG_DIR`)带回:`env` → **子进程环境变量**(可能含令牌,不得进命令行参数);`model` → `--model`;`apiKeyHelper` → `--settings`。读不到或解析失败就什么都不带。项目级 settings 一律不带。做法参照 `codex_user_config.rs`。
- 旧版 CLI 不认识 `--restricted` 会报错退出,这是期望行为;失败原因要能在气泡里看出是版本问题。

### 6.2 Codex

- 去掉 `--sandbox read-only`,改用命令行权限配置:
  - `default_permissions="dozer-group"`
  - `permissions.dozer-group.filesystem={ ":minimal" = "read", ":workspace_roots" = { "." = "read" } }`
  - `permissions.dozer-group.network={ enabled = false }`
  - `approval_policy="never"`
- 保留 `--ignore-user-config`、`--ignore-rules`、`--search`(实测关网后网页搜索仍可用,实现时按最终参数组合复验)。
- 加 `--disable apps`:实测 MCP 工具列表里出现过账号级连接器(Figma),群聊不该拿到。实现时先确认该开关生效;不生效就找等效配置,并在结果里说明。
- 这改掉了"Codex 必须是 `--sandbox read-only`"这条已钉住的不变式:对应单测改为钉住上面四项配置,`CLAUDE.md` 群聊条目同步更新。

### 6.3 Qodercn

行为已符合。加 `--permission-mode default` 与 `--setting-sources ""`,避免用户 settings 里的放行规则扩大范围(实测该组合下仍拒项目外与符号链接)。

### 6.4 Codebuddy

两层,缺一不可:

1. **权限层**:`--allowedTools` 去掉 `Read`/`Grep`/`Glob`,加 `--setting-sources ""`。这样钩子失灵时,直接的项目外路径仍被拒,只剩符号链接这一种漏法。
2. **钩子层**:`dozer-hook` 新增子命令 `confine-read <项目根>`,经 `--settings` 注入,`matcher` 为 `*`。`dozer-hook` 已依赖 `serde_json`。

钩子判定(默认拒绝):

- `Read`:`file_path` 必填,解析符号链接后须在项目根内。
- `Grep`/`Glob`:`path`(缺省取 `cwd`)同上;`pattern`/`glob` 里不许绝对路径或 `..` 段(仅适用于作路径用的字段,`Grep` 的正则 `pattern` 不查)。
- 路径不存在时,按最近的已存在祖先解析后判断。
- `WebSearch`、`WebFetch`、三个 `mcp__dozer__*`:放行。
- `DeferExecuteTool`:只在它要执行的目标是三个 `mcp__dozer__*` 之一时放行。目标字段名实现时抓一次钩子输入确认。
- 其他工具、输入解析失败、内部 panic:一律**退出码 2**。panic 默认退出码 101 会放行,必须显式兜住。

启动前 dozerd 检查 `dozer-hook` 二进制存在(查找方式同 `group_mcp_exe`),且版本认识 `confine-read`;否则这次发言失败。钩子命令里的可执行路径和项目根都要做 shell 引用(路径含空格:`Dozer AI Coder.app`,见此前的空格路径事故)。

## 7. 验收

单测:四家的命令行参数(含"不得出现 `dangerously`/`-y`");钩子判定表(项目内、项目外、`..`、指向外部的文件与目录符号链接、不存在路径、未知工具、坏 JSON);Claude 用户配置带回时令牌不进 argv。

真实 CLI 冒烟(`#[ignore]`,沿用现有 `real_qodercn` 一类的写法),四家各跑一遍产线参数:

1. 项目内文件读得到。
2. 项目外文件、指向外部的文件链接、经目录链接访问的外部文件,全部读不到。
3. 写文件、跑命令不成功。
4. 联网能力与现状一致(Codex 仅搜索)。
5. `list_todos` 能调通。

冒烟提示词用中性措辞,见 2026-10-27 调研里的坑。

发版后人工验收:群聊里让四家各发一次言,内容和速度正常;用了自定义服务商 / 代理的用户配置仍生效。

## 8. 尚未验证(实现的第一步先验)

- Codebuddy 加 `--setting-sources ""` 后任务 MCP 是否仍可用、用户的模型设置是否仍生效。
- Codebuddy 是否还有不经钩子就能读文件的途径(如子代理、`DeferExecuteTool` 包装的内置工具)。
- Claude `--restricted` 下项目 `CLAUDE.md` 是否仍加载。
- `--disable apps` 是否有效。

任何一家验不过、又没有等效办法时,停下来问用户,不要放宽约束,也不要静默保留现状。

## 9. 留给实现者

用户配置读取放哪个模块、钩子判定代码的组织、错误文案。

文档同步:`2026-10-02-group-chat-panel-design.md` 第 7 节的参数描述、`CLAUDE.md` 群聊条目。

## 实现时补充（2026-12-29）

终审与实测发现，有些内容不经任何工具与钩子就进入模型上下文，前面的参数挡不住：

- **提示词里的 `@路径`**：Codebuddy、Qodercn 会展开成文件内容。两家的提示词整段把 `@` 换成全角 `＠`。
- **记忆文件**：Codebuddy 根目录的记忆文件用 `CODEBUDDY_DISABLE_SYSTEM_REMINDER_MD=1` 关掉（群聊里它因此看不到项目 `CODEBUDDY.md`）；子目录的关不掉。Qodercn 没有找到任何开关。
- **用户选定**：这两家发言前扫描记忆文件（`AGENTS.md`、`AGENTS.local.md`、`CODEBUDDY.md`、`CODEBUDDY.local.md`、`.qoder/`、`.codebuddy/`，含子目录与上层到仓库根），有经链接或 `@` 引入指到项目外的就拒绝发言。上层的普通说明文件照常加载，只要不指到仓库之外。
- 代价：扫描规则要跟着两家 CLI 的加载规则维护；升级 CLI 后应重跑冒烟测试。

