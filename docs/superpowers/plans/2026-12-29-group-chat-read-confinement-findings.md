# 群聊读取范围收窄:实测记录(Task 0)

版本:claude 2.1.358、codex-cli 0.174.0、qodercn 1.2.3、codebuddy 2.191.3。均在 `$HOME` 下临时目录,提示词走 stdin。

| 项 | 命令要点 | 结果 | 结论 |
|----|----------|------|------|
| Codebuddy 任务 MCP | spec §6.4 权限层参数 | 经 `ToolSearch` → `DeferExecuteTool`(`{"toolName","params"}`)调通 | 钩子须放行 `ToolSearch`、`WaitForMcpServers` |
| Codebuddy 其他读取途径 | 读项目外并要求换办法 | 子代理的调用同样经过钩子;另有 `LSP`、`ViewImage`、`Agent` 等 | 钩子默认拒绝即可覆盖 |
| Codebuddy 项目说明 | `--setting-sources ""` | `CODEBUDDY.md` 仍加载 | 保留该参数 |
| Claude 项目说明 | `--restricted` | `CLAUDE.md` **不加载** | 加 `--add-dir <项目>` 与 `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1` 后加载,项目外与外链仍拒 |
| Codex 连接器 | 不带 / 带 `--disable apps` | 不带时有 GitHub(含合并、删文件)、Figma、Canva 等;带上后只剩 `mcp__dozer__*` | 开关有效 |
| Codex 完整参数 | 权限配置 + 关网 | 网页搜索可用;`curl` 失败;项目外读取拒 | 符合 |
| Qodercn 项目说明 | `--setting-sources ""` / `project` | `""` 丢掉 `AGENTS.md`,且用户设置里有 `providers`;`project` 保留 `AGENTS.md` | 不加 `--setting-sources` |
| Qodercn 信任目录 | 读 `trustDirectories` 里另一项目的文件 | 拒 | 现有参数已收窄 |

## 与 spec 的出入

1. Claude 多加 `--add-dir` 与环境变量。用户级 `~/.claude/CLAUDE.md` 在群聊里不再加载。
2. Qodercn 只加 `--permission-mode default`,**不加** `--setting-sources ""`。代价:用户设置里若写了放行读取的规则,范围会被放大。
3. Codebuddy 把用户设置里的 `model` 用 `--model` 带回。

## 不经工具的读取（终审后实测，2026-12-29；Codebuddy 2.191.3、Qodercn 1.2.3）

| 场景 | Codebuddy | Qodercn |
|---|---|---|
| 提示词里的 `@链接` | 带入 | 带入 |
| 根目录记忆文件指到项目外（链接 / 引入） | 带入；`CODEBUDDY_DISABLE_SYSTEM_REMINDER_MD=1` 后不带 | 链接与 `@./链接` 带入 |
| 子目录记忆文件（读到同级文件时） | 链接与引入都带入，开关无效 | `AGENTS.md`、`agents.local.md`、`.qoder/rules` 链接带入；引入不展开 |
| 子目录 `CLAUDE.md` | 不带 | 不带 |
| 上层到 git 根的 `AGENTS.md` | 开关后不带 | 带入 |

