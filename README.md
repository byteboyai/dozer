# Dozer AI Coder

站在用户（甲方）一侧的、agent 中立的 **AI 治理与验收层**。macOS（Apple Silicon）先发，Rust workspace。

> 执行由 AI 拉平，判断由 Dozer 拉平。

Dozer 不是 IDE、不是编辑器、不是 AI 聊天应用、不是终端模拟器，也不是又一个 agent。它管理从目标定义、agent 派活、交付验收到演进史沉淀的完整闭环，让 AI 产出**可持续演进的作品**。

## 权威文档

- 规格（唯一需求真相源）：`docs/superpowers/specs/2026-07-14-dozer-phase1-design.md`
- 实现计划系列：`docs/superpowers/plans/`
- ByteBoy 多仓治理：`docs/architecture/byteboy-repositories.md`
- 开发者指引：`CLAUDE.md`

## Workspace

| crate | 职责 |
|-------|------|
| `crates/dozer-core` | 共享类型、路径、UDS 协议 |
| `crates/dozerd` | session daemon：PTY 池、会话存活、验收闭环存储（bin: `dozerd`） |
| `crates/dozer-app` | iced 0.14 GUI（bin: `dozer`） |
| `crates/dozer-hook` | 被 agent hooks 调用的零依赖小二进制（bin: `dozer-hook`） |
| `crates/dozer-client` | dozer-app/dozer-mcp 共用的 UDS 客户端库（`Client`） |
| `crates/dozer-mcp` | 面向外部 CLI agent 的 MCP stdio server（bin: `dozer-mcp`），工具清单见下文 |
| `spike/*` | 一次性技术验证，随时可删 |

> `boy` CLI（legacy-boy）已于 2026-08-12 删除，永不回归；agent 启动/模型托管/doctor 全归 dozerd。

## MCP 工具

`dozer-mcp serve` 向 agent 提供 61 个工具。工具归属哪个项目按进程的工作目录判定，落不进任何已登记项目时才看会话环境变量（`crates/dozer-mcp/src/scope.rs`）。工具清单的唯一来源是 `crates/dozer-mcp/src/registry.rs`，增删工具时同步更新本节。

### Profile

用 `--profile` 选择，默认 `full`。

| Profile | 提供的工具 |
|---------|-----------|
| `full` | 下面全部 61 个 |
| `daemon` | 共享记忆、任务、`submit_session_summary`（需要会话）、`locate_in_file`、`apply_precise_edit`、`git_log_list`、`git_log_files`；不需要 GUI |
| `helper` | `locate_in_file`、`apply_precise_edit`、`git_log_list`、`git_log_files`；不需要 dozerd 和 GUI |
| `group-chat` | 群聊 agent 专用：`add_todo`、`list_todos`，以及只读当前群的 `read_group_messages`（不计入上面的 61 个） |

### 共享记忆与会话（4）

| 工具 | 作用 |
|------|------|
| `list_memories` | 列出项目的共享记忆（不含正文） |
| `get_memory` | 按标题或 id 读一条记忆的正文 |
| `write_memory` | 按标题新增或更新记忆；内容需用户确认 |
| `submit_session_summary` | 提交本次会话的标题和摘要（需要会话） |

### 任务（11）

| 工具 | 作用 |
|------|------|
| `list_todos` | 按状态、日期、id、创建者、关键词列出任务 |
| `add_todo` | 新增任务；用户明确要求的进待办，否则进建议 |
| `edit_todo_text` | 改任务正文 |
| `toggle_todo` | 勾选或取消勾选完成 |
| `set_todo_status` | 设为进行中、待验收或受阻 |
| `list_todo_categories` | 列出任务分类 |
| `add_todo_category` | 新增分类 |
| `set_todo_category` | 把任务移入或移出分类 |
| `get_todo_commits` | 读任务的工作时段和相关提交，用于复核 |
| `submit_todo_commit_review` | 写回“提交是否属于这条任务”的判断 |
| `submit_todo_requirement_review` | 写回“任务要求有没有做到”的判断 |

### 预览与文件（4）

| 工具 | 作用 |
|------|------|
| `get_preview_context` | 读用户正在预览的文件和光标、选区 |
| `preview_navigate` | 让预览跳到指定文件的某段代码 |
| `locate_in_file` | 在项目内文件里搜文字，返回精确行列 |
| `apply_precise_edit` | 按行列区间精确替换文本，原文不符则拒绝 |

### Git Log（3）

| 工具 | 作用 |
|------|------|
| `git_log_list` | 读当前仓库的提交历史 |
| `git_log_files` | 读一个提交的说明和改动文件 |
| `git_log_selection` | 读用户在 Git Log 面板里选中的提交和文件 |

### 浏览器（29）

操作 Dozer 内嵌浏览器面板。

| 分类 | 工具 |
|------|------|
| 页签与导航 | `browser_targets`、`browser_tab_new`、`browser_tab_activate`、`browser_tab_close`、`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload` |
| 观察与等待 | `browser_observe`、`browser_screenshot`、`browser_frames`、`browser_wait`、`browser_diagnostics` |
| 页面输入 | `browser_click`、`browser_fill`、`browser_type`、`browser_press_key`、`browser_hover`、`browser_check`、`browser_select`、`browser_scroll`、`browser_drag` |
| 对话框与文件 | `browser_dialogs`、`browser_dialog`、`browser_upload`、`browser_downloads`、`browser_cancel_download` |
| 操作查询与取消 | `browser_operation`、`browser_cancel` |

### SSH 主机（10）

只使用用户在 SSH 面板里已经打开的连接，agent 不能自己连接。除 `ssh_list_hosts` 外都走审批；主机设为自动批准时不弹确认框。

| 工具 | 作用 |
|------|------|
| `ssh_list_hosts` | 列出配置的主机 |
| `ssh_exec` | 把一条单行命令敲进用户的终端并返回输出 |
| `ssh_terminal_wait` | 继续等上一条命令的输出（沿用已批准的命令） |
| `ssh_sftp_list` | 列远端目录 |
| `ssh_sftp_reveal` | 把用户文件传输页签的远端文件树定位到指定目录 |
| `ssh_sftp_read` | 读远端文本文件 |
| `ssh_sftp_write` | 写远端文件 |
| `ssh_sftp_remove` | 删远端文件或空目录 |
| `ssh_sftp_upload` | 把项目内文件传到远端 |
| `ssh_sftp_download` | 把远端文件下载到项目内 |

## 构建

```bash
cargo build                    # 全 workspace
cargo test -p dozerd           # 单 crate 测试
cargo run -p dozer-app         # 跑 GUI
cargo clippy --all-targets && cargo fmt
```

## 共享库依赖守卫

`scripts/check-shared-deps.sh` 检查 bytehost / byteui / bytegit 等 `byteboyai/*` 共享库的依赖:拦下本地路径 `[patch]`、指向本地路径的 `Cargo.lock`、远端不存在的 tag/rev、同一工作区里同一共享库的多份版本,并提示落后。它取代了原来的 `scripts/check-shared-pins.sh`。规则与设计见 digger 仓库 `docs/superpowers/specs/2026-10-16-shared-deps-guard-design.md`。

- 启用 pre-push 钩子(每个克隆一次):`git config core.hooksPath .githooks`。推 `main` 或 tag 时阻断,推其他分支只警告;确认要绕过时用 `git push --no-verify`。
- 随时手动跑:`scripts/check-shared-deps.sh`(检查工作区)或 `scripts/check-shared-deps.sh --rev HEAD`(检查已提交内容)。
- 本地联调共享库:复制 `scripts/dev-patch.example.toml` 到 `.cargo/config.toml`(已被忽略,不入库)。
- 脚本正本在 bytehost 的 `tools/shared-deps-guard/`,本仓库是 vendor 副本(见 `scripts/check_shared_deps.py` 里的 `SOURCE_TAG`)。
