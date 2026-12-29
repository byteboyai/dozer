//! headless 一次性 agent 调用(spec 2026-08-28):不经过 PTY/Session/
//! registry,启动一次 agent CLI 处理单个 prompt 后退出,用固定分隔符包裹
//! 的 JSON 做输出协议——四家 CLI 的私有结构化输出格式互不相同,统一约定
//! "模型最终文本里必须包含这一段"比对齐四种进程输出协议更简单。

use crate::process_runner::{ExecutionFailure, ExecutionSpec};
use dozer_core::protocol::{AgentKind, TurnRecord};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

const SUMMARY_START_MARKER: &str = "<<<DOZER_SUMMARY_JSON>>>";
const SUMMARY_END_MARKER: &str = "<<<END_DOZER_SUMMARY_JSON>>>";
/// Qodercn 只读总结/群聊共用:`-p` 只放一句指针(指向「上文」= 标准输入里
/// 喂入的指示与对话记录),真正内容走 stdin。与 group_adapter 的 T3c 金丝雀
/// 实测契约一致——qodercn 把 stdin 内容拼在 `-p` 文字之前。
const QODERCN_SUMMARY_POINTER: &str =
    "请严格按上文(标准输入)给出的指示与对话记录处理,只输出约定的结果。";
/// Qodercn 只读:`--tools` 把内置工具集限定为读/搜(不放开再黑名单),实测
/// 写文件/跑 shell/联网均无对应工具;黑名单是第二道防线。
const QODERCN_TOOLS: &str = "Read,Grep,Glob";
const QODERCN_DENIED_TOOLS: [&str; 6] = [
    "Bash",
    "Edit",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
];
const HEADLESS_TIMEOUT: Duration = Duration::from_secs(90);
const TITLE_MAX_CHARS: usize = 100;
const SUMMARY_MAX_CHARS: usize = 300;
/// 单条回合喂给 headless agent 前的截断上限,避免一条巨型工具输出/长回复
/// 把整个 prompt 撑爆。
const MAX_TURN_CHARS: usize = 4000;
/// 拼接后的对话记录总预算(字符数)。超预算时从最早的回合开始丢弃,保留
/// 离"完成的工作"最近的尾部——用户反馈总结只看得到人类那句话、看不到
/// AI 实际做了什么(2026-08-28 用户反馈),这个预算就是为了在不炸 prompt
/// 的前提下把 AI 回合也喂进去。
const MAX_TRANSCRIPT_CHARS: usize = 16_000;
/// 任务处理可能要跑真正的编辑/构建,不是"读一遍对话写两句话",给更长的
/// 超时窗口。后续按实测调整,不是精确校准过的值。
const TASK_PROCESS_TIMEOUT: Duration = Duration::from_secs(600);
/// 喂进 prompt 的历史往来记录预算(字符数),超预算从最早的回合开始丢弃,
/// 保留离"现在要处理的指示"最近的尾部——同 `MAX_TRANSCRIPT_CHARS` 的
/// 既有口径,避免历史很长的任务把 prompt 撑爆或撞 CLI 参数长度上限。
const MAX_PRIOR_TURNS_CHARS_FOR_TASK: usize = 12_000;

#[derive(Debug, Clone, PartialEq)]
pub enum HeadlessError {
    /// 子进程启动失败(二进制不在 PATH 上等)。
    Spawn(String),
    /// 超过 `HEADLESS_TIMEOUT` 仍未退出。
    Timeout,
    /// 子进程非零退出。
    NonzeroExit(i32),
    /// 执行器分类错误(输出超限、队列满、清理失败等)。
    Execution(String),
    /// stdout 里找不到完整的一对分隔符。
    NoMarkers,
    /// 分隔符之间的内容不是合法 JSON,或缺 `title`/`summary` 字段。
    InvalidJson(String),
    /// 该 `AgentKind` 没有对应的 headless 适配器(理论上调用方只会传四家
    /// 已覆盖的 kind,这个分支是防御性的)。
    Unsupported,
}

fn instruction_text() -> String {
    format!(
        "请阅读接下来这段对话记录(用户与 AI 的完整往来,包含 AI 实际做了\
         什么),生成一个简短标题(不超过 100 字)和摘要,总结这次会话完成的工作。摘要正文不超过 300 字，\
         涉及多个事件时使用编号分项列出，语言保持简练明确。只输出\
         下面这一段,不要输出任何其他内容:\n\
         {SUMMARY_START_MARKER}{{\"title\":\"...\",\"summary\":\"...\"}}{SUMMARY_END_MARKER}"
    )
}

#[derive(Deserialize)]
struct SummaryJson {
    title: String,
    summary: String,
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}…")
    }
}

fn task_instruction_text(
    task_text: &str,
    prior_turns_text: &str,
    human_instruction: &str,
) -> String {
    let history_block = if prior_turns_text.is_empty() {
        "(这是第一次处理,还没有任何往来记录)".to_string()
    } else {
        let truncated = truncate_chars(prior_turns_text, MAX_PRIOR_TURNS_CHARS_FOR_TASK);
        format!("到目前为止的往来记录:\n{truncated}")
    };
    format!(
        "你正在处理 Dozer 里的一个任务,可以真正读写这个项目目录下的文件、\
         执行命令来完成它。\n任务描述:{task_text}\n{history_block}\n\
         我现在的指示:{human_instruction}\n\
         请直接开始处理,完成后用简短的文字说明你做了什么、结果如何。"
    )
}

/// 把该会话的人类+AI 回合(不含 `tool_result`、不含 `thinking` 内心独白,
/// 只要"用户说了什么"+"AI 最终说了什么/做了什么")拼成喂给 headless agent
/// 的对话记录文本,超预算时从最早的回合开始丢弃,保留离"完成的工作"最近
/// 的尾部。`heuristic_from_turns`(`session_summary.rs`)是独立的、故意
/// 保持"无语义压缩"的确定性兜底,不复用这个函数——那条路径本来就不追求
/// 语义质量,只在 headless 调用失败/超时/不支持时才会被打到。
fn build_transcript_text(turns: &[TurnRecord]) -> String {
    let mut lines: std::collections::VecDeque<String> = turns
        .iter()
        .filter(|t| t.role == "human" || (t.role == "ai" && !t.thinking))
        .map(|t| {
            let label = if t.role == "human" { "用户" } else { "AI" };
            format!("{label}: {}", truncate_chars(&t.content, MAX_TURN_CHARS))
        })
        .collect();
    let mut total: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    while total > MAX_TRANSCRIPT_CHARS {
        let Some(front) = lines.pop_front() else {
            break;
        };
        total -= front.chars().count() + 1;
    }
    Vec::from(lines).join("\n")
}

/// 该 `AgentKind` 对应的 headless CLI 裸命令名(供 PATH 解析用)。`None`
/// 表示没有对应的 headless 适配器。
pub(crate) fn bare_program_name(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("claude"),
        AgentKind::Codebuddy => Some("codebuddy"),
        AgentKind::Opencode => Some("opencode"),
        AgentKind::Codex => Some("codex"),
        AgentKind::Goose => Some("goose"),
        AgentKind::Aider => Some("aider"),
        AgentKind::V8agent => Some("v8agent"),
        // qodercn 接入 headless:群聊已随 T3c 金丝雀实测,总结复用同一套 `-p`
        // + `--tools`/`--disallowed-tools` 只读契约(见 `build_command_parts`)。
        AgentKind::Qodercn => Some("qodercn"),
        // 豆包 CLI 虽然有 `-p` 一次性模式,但它的隔离契约(`--permission-mode`
        // 只控「是否确认」,没有只读沙箱/禁工具开关)还没核实,不接 headless
        // 总结(见 `summary_provider::provider_isolation` 同为 None)。
        AgentKind::Doubao => None,
        AgentKind::Unknown => None,
    }
}

/// 借用户登录 shell 把 `bin` 解析成绝对路径。`dozerd` 由 launchd/Finder
/// 拉起(而不是从终端 `cargo run`/`open` 继承已经 source 过 rc 文件的
/// shell)时,自身进程环境的 `PATH` 是精简系统默认值
/// (`/usr/bin:/bin:/usr/sbin:/sbin`),不含 `/usr/local/bin`、
/// `/opt/homebrew/bin`、`~/.cargo/bin`、`~/.local/bin` 等用户自装 CLI 的
/// 常见位置——`claude`/`codebuddy`/`opencode`/`v8agent` 这几个二进制几乎
/// 从不在那四条系统路径里,直接 `Command::new("claude")` 会 100% spawn
/// 失败,整批补总结因此全部静默降级到启发式兜底(2026-08-28 用户反馈
/// 实测复现:某项目补总结后全部 34 条清一色 `heuristic_fallback`)。交互式
/// PTY 会话不受这个问题影响,是因为 `spec.command` 本身是一个登录 shell
/// (`session.rs` 的 `CommandBuilder`),shell 自己 source rc 文件重建出
/// 完整 `PATH` 后用户才在里面敲 `claude`;headless 场景绕开了 shell,所以
/// 这里显式借一次登录 shell 把 `PATH` 借出来。`-ilc`(交互+登录)覆盖
/// `.zshenv`/`.zprofile`/`.zshrc`/`.zlogin` 全部来源,不假设用户把 PATH
/// 加在哪一个里。解析失败(shell 起不来、`command -v` 找不到)时返回
/// `None`,调用方回退到裸命令名,保留原有"确实没装就 spawn 失败降级"的
/// 行为,不引入新的失败模式。
pub(crate) async fn resolve_binary_path(bin: &str) -> Option<String> {
    // `bin` comes from `bare_program_name`, but keep this helper safe if a new
    // caller is added later: the value is interpolated into a shell snippet.
    if bin.is_empty()
        || !bin
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }

    // Finder/launchd processes often have a system-only PATH, and shell rc
    // files may be skipped or behave differently without a terminal. Probe
    // the inherited PATH plus the conventional user/package-manager bin
    // directories directly before consulting a shell. In particular,
    // v8agent is installed into ~/.local/bin by its normal install flow.
    let home = dozer_core::agent_paths::home_dir();
    let mut search_dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    search_dirs.extend([
        home.join(".local/bin"),
        home.join(".cargo/bin"),
        std::path::PathBuf::from("/opt/homebrew/bin"),
        std::path::PathBuf::from("/usr/local/bin"),
    ]);
    if let Some(path) = search_dirs
        .into_iter()
        .map(|dir| dir.join(bin))
        .find(|path| path.is_file())
    {
        return Some(path.to_string_lossy().into_owned());
    }

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let mut command = tokio::process::Command::new(&shell);
    command.arg("-ilc").arg(format!(
        "command -v -- {bin}; whence -p -- {bin} 2>/dev/null; type -P -- {bin} 2>/dev/null"
    ));
    let output = crate::process_runner::run(
        ExecutionSpec::new(command, Duration::from_secs(3)).limits(8192, 8192),
    )
    .await
    .ok()?;
    let stdout = output.stdout.text;
    // `command -v` 在交互式 zsh 下对别名/内置命令(如用户把 `ls` alias 成
    // `eza`)会打印别名定义或裸命令名而不是文件路径——只信一段以 `/`
    // 开头、看起来真是绝对路径的输出,否则当作没解析出来,回退到裸命令名
    // (让调用方走回原有的"确实没装就 spawn 失败降级"路径,不去猜别名里
    // 藏的到底是什么)。
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('/') && Path::new(line).is_file())
        .map(str::to_string)
}

/// 从完整 stdout 里抠出分隔符之间的 JSON 并解析。公开给单测直接调用,不
/// 需要真的起子进程。
pub fn extract_summary(stdout: &str) -> Result<(String, String), HeadlessError> {
    let start = stdout
        .find(SUMMARY_START_MARKER)
        .ok_or(HeadlessError::NoMarkers)?;
    let after_start = start + SUMMARY_START_MARKER.len();
    let end = stdout[after_start..]
        .find(SUMMARY_END_MARKER)
        .ok_or(HeadlessError::NoMarkers)?;
    let json_str = stdout[after_start..after_start + end].trim();
    let parsed: SummaryJson =
        serde_json::from_str(json_str).map_err(|e| HeadlessError::InvalidJson(e.to_string()))?;
    let summary = if parsed.summary.chars().count() <= SUMMARY_MAX_CHARS {
        parsed.summary
    } else {
        // `truncate_chars` 会追加一个省略号，因此正文预算预留一个字符。
        truncate_chars(&parsed.summary, SUMMARY_MAX_CHARS.saturating_sub(1))
    };
    let title = if parsed.title.chars().count() <= TITLE_MAX_CHARS {
        parsed.title
    } else {
        truncate_chars(&parsed.title, TITLE_MAX_CHARS - 1)
    };
    Ok((title, summary))
}

/// 按 agent 构造子进程命令 + (可选)要写进 stdin 的字节。`program` 是
/// `bare_program_name` 裸命令名或 `resolve_binary_path` 解析出的绝对路径
/// ——由调用方决定用哪个,这里只管拿它当 `Command::new` 的程序名。`None`
/// 表示这个 `AgentKind` 没有 headless 适配器。
pub(crate) fn build_command(
    agent: AgentKind,
    program: &str,
    turns_text: &str,
) -> Option<(tokio::process::Command, Option<Vec<u8>>)> {
    build_command_parts(agent, program, &instruction_text(), turns_text)
}

/// 参数化版命令构造:pipeline 的分块抽取/归并需要自定义指令(不是总结指令),
/// 复用同一套各家 CLI 契约——`instruction` 是指令部分,`data` 是数据部分
/// (stdin 型 CLI 走 stdin,参数型 CLI 拼进参数)。
pub(crate) fn build_command_parts(
    agent: AgentKind,
    program: &str,
    instruction: &str,
    data: &str,
) -> Option<(tokio::process::Command, Option<Vec<u8>>)> {
    match agent {
        AgentKind::Claude => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("-p").arg(instruction);
            Some((cmd, Some(data.as_bytes().to_vec())))
        }
        AgentKind::Codebuddy => {
            let mut cmd = tokio::process::Command::new(program);
            // `-y`/`--dangerously-skip-permissions`:CodeBuddy 非交互模式下
            // 执行任何需要授权的操作(哪怕这里只是让它输出文字)的必需参数,
            // 不加会卡在授权确认上,headless 场景下无人能应答(spec
            // 2026-08-28 调研结论)。
            cmd.arg("-p").arg(instruction).arg("-y");
            Some((cmd, Some(data.as_bytes().to_vec())))
        }
        AgentKind::Opencode => {
            let mut cmd = tokio::process::Command::new(program);
            // `run` 子命令没有独立 stdin 输入通道,拼接文本直接作为 message
            // 参数的一部分(spec 2026-08-28 调研结论)。
            cmd.arg("run").arg(format!("{instruction}\n\n{data}"));
            Some((cmd, None))
        }
        AgentKind::V8agent => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.env("V8AGENT_ONESHOT", "1");
            // Transcripts are untrusted input. This mode omits every native,
            // skill, memory, dispatch, and MCP tool from the model request.
            cmd.env("V8AGENT_NO_TOOLS", "1");
            cmd.env_remove(dozer_core::paths::session_env());
            let stdin_text = format!("{instruction}\n\n{data}");
            Some((cmd, Some(stdin_text.into_bytes())))
        }
        AgentKind::Goose => {
            // `goose run --no-session --quiet --text <prompt>` 一次性总结(见
            // spec D7):`--no-session` 不建可见会话,`--quiet` 只输出模型回复
            // (配合 `extract_summary` 从 stdout 抠分隔符 JSON)。移除
            // `DOZER_SESSION_ID`,避免总结任务触发 hook 记录出多余的 transcript。
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("run")
                .arg("--no-session")
                .arg("--quiet")
                .arg("--text")
                .arg(format!("{instruction}\n\n{data}"));
            cmd.env_remove(dozer_core::paths::session_env());
            Some((cmd, None))
        }
        AgentKind::Aider => {
            // `aider --message <prompt> --no-stream --no-pretty --no-auto-commits
            // --no-fancy-input` 一次性总结(见 spec D7)。`--no-fancy-input` 是
            // 非 TTY(headless)环境必需的——aider 的 fancy input 会 `raw_mode`
            // + `loop.add_reader(stdin)`,stdin 是 pipe/null 时抛
            // `OSError: Invalid argument`(2026-09-26 真实 smoke 复现)。移除
            // 全部 Dozer bridge/notification 环境变量,避免总结被 launcher
            // bridge 重复落库。stdout 含固定文本 banner,由 `extract_summary`
            // 前先过 `clean_aider_stdout`。
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("--message")
                .arg(format!("{instruction}\n\n{data}"))
                .arg("--no-stream")
                .arg("--no-pretty")
                .arg("--no-auto-commits")
                .arg("--no-fancy-input");
            cmd.env_remove(dozer_core::paths::session_env());
            cmd.env_remove("AIDER_NOTIFICATIONS_COMMAND");
            cmd.env_remove("DOZER_AIDER_CHAT_HISTORY");
            cmd.env_remove("DOZER_AIDER_INPUT_HISTORY");
            cmd.env_remove("DOZER_AIDER_CANONICAL_TRANSCRIPT");
            cmd.env_remove("DOZER_AIDER_BRIDGE_STATE");
            Some((cmd, None))
        }
        AgentKind::Codex => {
            // Codex CLI 一次性执行 + 只读沙箱。`exec` 子命令 + `--sandbox
            // read-only` 是禁工具/只读隔离的官方契约(2026-10-02 群聊 Task 0
            // 已用真 CLI 冒烟验证:`codex exec --sandbox read-only
            // --skip-git-repo-check <prompt>` 能跑通并返回干净文本)。
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("exec")
                .arg("--sandbox")
                .arg("read-only")
                .arg("--skip-git-repo-check")
                // 用户 `.rules` 里放行的命令会跑在沙箱外,只读就失效了。
                .arg("--ignore-rules")
                .arg(format!("{instruction}\n\n{data}"));
            cmd.env_remove(dozer_core::paths::session_env());
            Some((cmd, None))
        }
        AgentKind::Qodercn => {
            // 复用 group_adapter 已验证的只读契约:`-p` 放指针(指向 stdin 的
            // 「上文」),指示 + 对话记录拼进 stdin;清 `DOZER_SESSION_ID` 防止
            // 总结运行触发 hook/transcript 落库;`--no-session-persistence`
            // 避免 `~/.qoder-cn/projects/` 下新增可恢复会话。
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("-p")
                .arg(QODERCN_SUMMARY_POINTER)
                .arg("--no-session-persistence")
                .arg("--tools")
                .arg(QODERCN_TOOLS);
            for tool in QODERCN_DENIED_TOOLS {
                cmd.arg("--disallowed-tools").arg(tool);
            }
            cmd.env_remove(dozer_core::paths::session_env());
            let stdin_text = format!("{instruction}\n\n{data}");
            Some((cmd, Some(stdin_text.into_bytes())))
        }
        // L1 不做 headless(见 `bare_program_name`)。
        AgentKind::Unknown | AgentKind::Doubao => None,
    }
}

/// 与 `build_command` 并列,不复用其分隔符协议。四家分支都要
/// `current_dir(project_dir)`(`build_command` 完全没设置这个,总结不需要
/// 碰项目文件;这次必须要,否则 agent 编辑的是 dozerd 进程自己的 cwd)
/// 和 `DOZER_SESSION_ID` 环境变量(让 agent 侧 `dozer-mcp`/v8agent-cli 的
/// MCP 挂载识别到正确的 session,agent 才能调 `toggle_todo` 之类工具)。
/// V8agent 分支**不**像 `build_command` 那样 `env_remove(dozer_core::paths::session_env())`
/// ——总结场景故意不让 v8agent-cli 挂 MCP,这次场景反过来需要它挂上。
fn build_task_command(
    agent: AgentKind,
    program: &str,
    project_dir: &Path,
    session_id: &str,
    prompt: &str,
) -> Option<(tokio::process::Command, Option<Vec<u8>>)> {
    match agent {
        AgentKind::Claude => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .arg("-p")
                .arg(prompt)
                .arg("--dangerously-skip-permissions");
            Some((cmd, None))
        }
        AgentKind::Codebuddy => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .arg("-p")
                .arg(prompt)
                .arg("-y");
            Some((cmd, None))
        }
        AgentKind::Opencode => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .arg("run")
                .arg(prompt);
            Some((cmd, None))
        }
        AgentKind::V8agent => {
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .env("V8AGENT_ONESHOT", "1");
            Some((cmd, Some(prompt.as_bytes().to_vec())))
        }
        AgentKind::Goose => {
            // Todo 派发(见 spec D7):在项目 cwd 下 `goose run --quiet --text
            // <prompt>`,保留 `DOZER_SESSION_ID` 让 hooks 能记录执行状态和
            // transcript。没有 `--no-session`——任务处理要能被 Dozer 感知。
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .arg("run")
                .arg("--quiet")
                .arg("--text")
                .arg(prompt);
            Some((cmd, None))
        }
        AgentKind::Aider => {
            // Todo 派发(见 spec D7):项目 cwd 下 `aider --message <prompt>
            // --yes-always --no-stream --no-pretty`,保留用户默认 auto-commit
            // 行为(不额外传 --auto-commits/--no-auto-commits)。移除 bridge/
            // notification 环境变量,避免同一结果由 stdout 和 history 重复落库
            // ——`record_task_turns` 是 Todo 唯一落库路径。
            let mut cmd = tokio::process::Command::new(program);
            cmd.current_dir(project_dir)
                .env(dozer_core::paths::session_env(), session_id)
                .arg("--message")
                .arg(prompt)
                .arg("--yes-always")
                .arg("--no-stream")
                .arg("--no-pretty");
            cmd.env_remove("AIDER_NOTIFICATIONS_COMMAND");
            cmd.env_remove("DOZER_AIDER_CHAT_HISTORY");
            cmd.env_remove("DOZER_AIDER_INPUT_HISTORY");
            cmd.env_remove("DOZER_AIDER_CANONICAL_TRANSCRIPT");
            cmd.env_remove("DOZER_AIDER_BRIDGE_STATE");
            Some((cmd, None))
        }
        // Codex 没有任务场景适配;qodercn 的 headless 留待 L3;豆包同属 L1。
        AgentKind::Unknown | AgentKind::Codex | AgentKind::Qodercn | AgentKind::Doubao => None,
    }
}

/// 跑一个已经构造好的子进程,拿完整 stdout 后解析。跟 `build_command` 分开
/// 是为了这一段能用真实存在的 `sh`/不存在的二进制名做确定性单测,不需要
/// 装 claude/codebuddy/opencode/v8agent 才能测超时/spawn 失败这些分支。
async fn run_and_extract(
    cmd: tokio::process::Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    clean: bool,
) -> Result<(String, String), HeadlessError> {
    let outcome = crate::process_runner::run(ExecutionSpec::new(cmd, timeout).stdin(stdin_bytes))
        .await
        .map_err(map_execution_failure)?;
    if !outcome.status.success() {
        return Err(HeadlessError::NonzeroExit(
            outcome.status.code().unwrap_or(-1),
        ));
    }
    let stdout = if clean {
        clean_aider_stdout(&outcome.stdout.text)
    } else {
        outcome.stdout.text
    };
    extract_summary(&stdout)
}

/// Aider `--message` 的 stdout 在模型回复前后混有固定文本 banner(实测
/// `Aider v0.86.2`/`Model: ...`/`Git repo: ...`/`Repo-map: ...`/`Tokens: X
/// sent, Y received.`)。只按固定行前缀匹配剥掉这些行,不碰模型回复本身,也
/// **不**匹配 ANSI 颜色/光标序列或模型名(见 spec D7——那些是易变的非协议)。
pub fn clean_aider_stdout(raw: &str) -> String {
    raw.lines()
        .filter(|l| {
            let t = l.trim();
            !(t.starts_with("Aider v")
                || t.starts_with("Model:")
                || t.starts_with("Git repo:")
                || t.starts_with("Repo-map:")
                || t.starts_with("Tokens:"))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// 对外唯一入口:`turns` 是该会话已摄取的完整回合记录(人类+AI 都在内,
/// `build_transcript_text` 负责挑出有意义的部分拼成 prompt——不只喂人类
/// 说的话,不然 headless agent 无从得知"完成的工作"是什么,只能复述用户
/// 的原话,2026-08-28 用户反馈),按 `agent` 分派到对应 CLI 的一次性调用
/// 方式,拿到结果或错误(调用方失败时应降级到 `heuristic_from_turns`,不是
/// 本函数的职责)。
pub async fn summarize_headless(
    agent: AgentKind,
    turns: &[TurnRecord],
) -> Result<(String, String), HeadlessError> {
    let deadline = std::time::Instant::now() + HEADLESS_TIMEOUT;
    let Some(bare) = bare_program_name(agent) else {
        return Err(HeadlessError::Unsupported);
    };
    let program = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        resolve_binary_path(bare),
    )
    .await
    .map_err(|_| HeadlessError::Timeout)?
    .unwrap_or_else(|| bare.to_string());
    let turns_text = build_transcript_text(turns);
    let Some((cmd, stdin_bytes)) = build_command(agent, &program, &turns_text) else {
        return Err(HeadlessError::Unsupported);
    };
    run_and_extract(
        cmd,
        stdin_bytes,
        deadline.saturating_duration_since(std::time::Instant::now()),
        agent == AgentKind::Aider,
    )
    .await
}

/// 与 `run_and_extract` 并列,但不做分隔符提取——原样返回完整 stdout(容
/// 忍非 UTF-8 字节用 `from_utf8_lossy`,这次输出是任意自由文本,不是受控
/// 的 JSON 载荷)。
#[cfg(test)]
async fn run_task_and_capture(
    cmd: tokio::process::Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<String, HeadlessError> {
    let outcome = crate::process_runner::run(ExecutionSpec::new(cmd, timeout).stdin(stdin_bytes))
        .await
        .map_err(map_execution_failure)?;
    if !outcome.status.success() {
        return Err(HeadlessError::NonzeroExit(
            outcome.status.code().unwrap_or(-1),
        ));
    }
    Ok(outcome.stdout.text)
}

fn map_execution_failure(failure: ExecutionFailure) -> HeadlessError {
    match failure {
        ExecutionFailure::Spawn(reason) => HeadlessError::Spawn(reason),
        ExecutionFailure::Timeout
        | ExecutionFailure::Cancelled
        | ExecutionFailure::CleanupFailed(_) => HeadlessError::Timeout,
        other => HeadlessError::Execution(other.to_string()),
    }
}

/// 任务处理变体的对外唯一入口:喂入任务文本 + 已有往来记录 + 本次人类指示,
/// 让 `agent` 在 `project_dir` 下跑一次真正的处理(允许调用工具、不要求结
/// 构化输出)。`Ok(String)` 是捕获的完整 stdout。`session_id` 只用于注入
/// `DOZER_SESSION_ID`,不影响本函数自身的返回值。
pub async fn process_task_headless(
    agent: AgentKind,
    project_dir: &Path,
    session_id: &str,
    task_text: &str,
    prior_turns_text: &str,
    human_instruction: &str,
) -> Result<String, HeadlessError> {
    process_task_headless_cancellable(
        agent,
        project_dir,
        session_id,
        task_text,
        prior_turns_text,
        human_instruction,
        None,
    )
    .await
}
pub async fn process_task_headless_cancellable(
    agent: AgentKind,
    project_dir: &Path,
    session_id: &str,
    task_text: &str,
    prior_turns_text: &str,
    human_instruction: &str,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<String, HeadlessError> {
    let deadline = std::time::Instant::now() + TASK_PROCESS_TIMEOUT;
    let Some(bare) = bare_program_name(agent) else {
        return Err(HeadlessError::Unsupported);
    };
    let program = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        resolve_binary_path(bare),
    )
    .await
    .map_err(|_| HeadlessError::Timeout)?
    .unwrap_or_else(|| bare.to_string());
    let prompt = task_instruction_text(task_text, prior_turns_text, human_instruction);
    let Some((cmd, stdin_bytes)) =
        build_task_command(agent, &program, project_dir, session_id, &prompt)
    else {
        return Err(HeadlessError::Unsupported);
    };
    let mut spec = ExecutionSpec::new(
        cmd,
        deadline.saturating_duration_since(std::time::Instant::now()),
    )
    .stdin(stdin_bytes);
    spec.cancel = cancel;
    let outcome = crate::process_runner::run(spec)
        .await
        .map_err(map_execution_failure)?;
    if !outcome.status.success() {
        return Err(HeadlessError::NonzeroExit(
            outcome.status.code().unwrap_or(-1),
        ));
    }
    Ok(outcome.stdout.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_summary_parses_delimited_json() {
        let stdout = format!(
            "some preamble\n{SUMMARY_START_MARKER}{{\"title\":\"标题\",\"summary\":\"摘要\"}}{SUMMARY_END_MARKER}\ntrailing"
        );
        let (title, summary) = extract_summary(&stdout).unwrap();
        assert_eq!(title, "标题");
        assert_eq!(summary, "摘要");
    }

    #[test]
    fn summary_instruction_contains_output_requirements() {
        let instruction = instruction_text();
        assert!(instruction.contains("不超过 300 字"));
        assert!(instruction.contains("编号分项"));
        assert!(instruction.contains("简练明确"));
    }

    #[test]
    fn extracted_summary_is_limited_to_300_chars() {
        let long_summary = "摘".repeat(SUMMARY_MAX_CHARS + 10);
        let stdout = format!(
            "{SUMMARY_START_MARKER}{{\"title\":\"标题\",\"summary\":\"{long_summary}\"}}{SUMMARY_END_MARKER}"
        );
        let (_, summary) = extract_summary(&stdout).unwrap();
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS);
    }

    #[test]
    fn extract_summary_missing_markers_errors() {
        assert_eq!(
            extract_summary("no markers here"),
            Err(HeadlessError::NoMarkers)
        );
    }

    #[test]
    fn extract_summary_invalid_json_errors() {
        let stdout = format!("{SUMMARY_START_MARKER}not json{SUMMARY_END_MARKER}");
        assert!(matches!(
            extract_summary(&stdout),
            Err(HeadlessError::InvalidJson(_))
        ));
    }

    #[test]
    fn extract_summary_truncates_overlong_title() {
        let long_title = "a".repeat(300);
        let json = format!("{{\"title\":\"{long_title}\",\"summary\":\"s\"}}");
        let stdout = format!("{SUMMARY_START_MARKER}{json}{SUMMARY_END_MARKER}");
        let (title, _) = extract_summary(&stdout).unwrap();
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS); // 包含省略号
        assert!(title.ends_with('…'));
    }

    #[test]
    fn claude_command_uses_dash_p_and_pipes_turns_via_stdin() {
        let (cmd, stdin) = build_command(AgentKind::Claude, "claude", "用户说了什么").unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "claude");
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-p");
        assert!(args[1].contains(SUMMARY_START_MARKER));
        assert_eq!(stdin, Some("用户说了什么".as_bytes().to_vec()));
    }

    #[tokio::test]
    async fn run_and_extract_reads_stdout_after_process_exits() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg("cat");
        let stdin = Some(
            format!(
                "{SUMMARY_START_MARKER}{{\"title\":\"t\",\"summary\":\"s\"}}{SUMMARY_END_MARKER}"
            )
            .into_bytes(),
        );
        let (title, summary) = run_and_extract(cmd, stdin, Duration::from_secs(5), false)
            .await
            .unwrap();
        assert_eq!(title, "t");
        assert_eq!(summary, "s");
    }

    #[tokio::test]
    async fn run_and_extract_times_out_on_slow_process() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 5");
        let result = run_and_extract(cmd, None, Duration::from_millis(100), false).await;
        assert_eq!(result, Err(HeadlessError::Timeout));
    }

    #[tokio::test]
    async fn run_and_extract_reports_spawn_failure_for_missing_binary() {
        let cmd = tokio::process::Command::new("this-binary-does-not-exist-xyz");
        let result = run_and_extract(cmd, None, Duration::from_secs(5), false).await;
        assert!(matches!(result, Err(HeadlessError::Spawn(_))));
    }

    #[tokio::test]
    async fn summarize_headless_returns_unsupported_for_kind_without_adapter() {
        // `Unknown` 是唯一没有 headless 适配器的 kind(Codex 已补适配器)。
        let result = summarize_headless(AgentKind::Unknown, &[]).await;
        assert_eq!(result, Err(HeadlessError::Unsupported));
    }

    #[test]
    fn codebuddy_command_includes_dash_y_for_non_interactive_permission() {
        let (cmd, stdin) = build_command(AgentKind::Codebuddy, "codebuddy", "内容").unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "codebuddy");
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-p");
        assert!(args.contains(&"-y".to_string()));
        assert_eq!(stdin, Some("内容".as_bytes().to_vec()));
    }

    #[test]
    fn opencode_command_uses_run_subcommand_with_inline_message_no_stdin() {
        let (cmd, stdin) = build_command(AgentKind::Opencode, "opencode", "用户内容").unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "opencode");
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "run");
        assert!(args[1].contains(SUMMARY_START_MARKER));
        assert!(args[1].contains("用户内容"));
        assert_eq!(stdin, None);
    }

    #[test]
    fn v8agent_command_sets_oneshot_env_and_clears_session_id() {
        let (cmd, stdin) = build_command(AgentKind::V8agent, "v8agent", "用户内容").unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "v8agent");
        let envs: Vec<_> = std_cmd.get_envs().collect();
        assert!(
            envs.iter()
                .any(|(k, v)| *k == "V8AGENT_ONESHOT" && *v == Some(std::ffi::OsStr::new("1")))
        );
        assert!(
            envs.iter()
                .any(|(k, v)| *k == "V8AGENT_NO_TOOLS" && *v == Some(std::ffi::OsStr::new("1")))
        );
        // dozer_core::paths::session_env() 显式清掉,避免 v8agent-cli 误挂载 dozer-mcp
        // (headless 总结走 stdout 解析,不需要 MCP,见 spec)。
        assert!(
            envs.iter()
                .any(|(k, v)| *k == dozer_core::paths::session_env() && v.is_none())
        );
        assert!(stdin.is_some());
    }

    #[test]
    fn build_command_uses_resolved_absolute_path_as_program() {
        // `program` 参数由调用方(`resolve_binary_path` 或裸命令名兜底)
        // 决定,`build_command` 本身不应该硬编码任何一家的裸命令名。
        let (cmd, _) = build_command(AgentKind::Claude, "/usr/local/bin/claude", "x").unwrap();
        assert_eq!(cmd.as_std().get_program(), "/usr/local/bin/claude");
    }

    #[test]
    fn unsupported_kinds_return_none() {
        assert!(build_command(AgentKind::Unknown, "unknown", "x").is_none());
    }

    #[test]
    fn codex_command_uses_exec_sandbox_read_only() {
        let (cmd, stdin) = build_command(AgentKind::Codex, "codex", "内容").unwrap();
        assert_eq!(stdin, None, "Codex 总结走 exec 参数,不写 stdin");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "exec");
        assert_eq!(args[1], "--sandbox");
        assert_eq!(args[2], "read-only");
        assert!(args.contains(&"--skip-git-repo-check".to_string()));
        assert!(args.contains(&"--ignore-rules".to_string()));
        let cleared = cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k.to_str() == Some(dozer_core::paths::session_env()) && v.is_none());
        assert!(cleared, "总结场景移除 dozer_core::paths::session_env()");
    }

    fn turn(role: &str, content: &str) -> TurnRecord {
        turn_with_thinking(role, content, false)
    }

    fn turn_with_thinking(role: &str, content: &str, thinking: bool) -> TurnRecord {
        TurnRecord {
            role: role.to_string(),
            content: content.to_string(),
            thinking,
            ..Default::default()
        }
    }

    #[test]
    fn build_transcript_text_includes_human_and_ai_but_not_tool_result_or_thinking() {
        let turns = vec![
            turn("human", "帮我改一下 README"),
            turn_with_thinking("ai", "让我先看看现有内容", true),
            turn("tool_result", "<file content dump>"),
            turn("ai", "已经改好了，加了安装说明"),
        ];
        let text = build_transcript_text(&turns);
        assert!(text.contains("用户: 帮我改一下 README"));
        assert!(text.contains("AI: 已经改好了，加了安装说明"));
        assert!(!text.contains("让我先看看现有内容"));
        assert!(!text.contains("file content dump"));
    }

    #[test]
    fn build_transcript_text_drops_earliest_turns_when_over_budget() {
        // 标记放在内容开头(而不是结尾),这样单条内容超过 `MAX_TURN_CHARS`
        // 被 `truncate_chars` 截断时标记不会被一起切掉。
        let filler = "x".repeat(MAX_TURN_CHARS);
        let turns: Vec<TurnRecord> = (0..(MAX_TRANSCRIPT_CHARS / MAX_TURN_CHARS + 2))
            .map(|i| turn("human", &format!("turn-{i}-{filler}")))
            .collect();
        let text = build_transcript_text(&turns);
        assert!(text.chars().count() <= MAX_TRANSCRIPT_CHARS);
        // 最早的一条(index 0)应该被挤掉,最后一条必须保留。
        assert!(!text.contains("turn-0-"));
        let last_index = turns.len() - 1;
        assert!(text.contains(&format!("turn-{last_index}-")));
    }

    #[tokio::test]
    async fn resolve_binary_path_finds_real_binary_on_path() {
        // `mkdir` 是最精简系统 PATH(`/usr/bin:/bin:/usr/sbin:/sbin`)下就有
        // 的外部二进制,不像 `ls`/`cat` 那样常被用户 alias 掉,也不像
        // `true`/`printf` 那样可能是 shell 内置命令——两者都会让 `command
        // -v` 吐出别名定义/裸名字而不是路径,不适合拿来测"确实解析出绝对
        // 路径"这件事。
        let resolved = resolve_binary_path("mkdir").await;
        assert!(resolved.is_some(), "应该能解析出 mkdir 的绝对路径");
        assert!(resolved.unwrap().ends_with("/mkdir"));
    }

    #[tokio::test]
    async fn resolve_binary_path_returns_none_for_missing_binary() {
        let resolved = resolve_binary_path("this-binary-does-not-exist-xyz").await;
        assert_eq!(resolved, None);
    }

    #[tokio::test]
    async fn process_task_headless_returns_unsupported_for_kind_without_adapter() {
        let err =
            process_task_headless(AgentKind::Codex, Path::new("/tmp"), "s1", "task", "", "go")
                .await
                .unwrap_err();
        assert_eq!(err, HeadlessError::Unsupported);
    }

    #[test]
    fn build_task_command_sets_current_dir_and_session_env() {
        let (cmd, _) = build_task_command(
            AgentKind::Claude,
            "sh",
            Path::new("/tmp/probe-dir"),
            "sess-1",
            "prompt text",
        )
        .unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_current_dir(), Some(Path::new("/tmp/probe-dir")));
        let envs: std::collections::HashMap<_, _> = std_cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(
            envs.get(dozer_core::paths::session_env()),
            Some(&"sess-1".to_string())
        );
    }

    #[test]
    fn build_task_command_v8agent_keeps_session_env_but_plain_command_clears_it() {
        // 总结变体要清 dozer_core::paths::session_env()(防挂 MCP),任务变体要保留。
        let (plain_cmd, _) = build_command(AgentKind::V8agent, "v8agent", "x").unwrap();
        let cleared = plain_cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k.to_str() == Some(dozer_core::paths::session_env()) && v.is_none());
        assert!(cleared);
        let (task_cmd, _) = build_task_command(
            AgentKind::V8agent,
            "v8agent",
            Path::new("/tmp"),
            "sess-1",
            "p",
        )
        .unwrap();
        let envs: std::collections::HashMap<_, _> = task_cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(
            envs.get(dozer_core::paths::session_env()),
            Some(&"sess-1".to_string())
        );
    }

    #[tokio::test]
    async fn run_task_and_capture_returns_stdout_verbatim() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg("echo hello-task");
        let out = run_task_and_capture(cmd, None, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(out.contains("hello-task"));
    }

    #[tokio::test]
    async fn run_task_and_capture_times_out() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 5");
        let err = run_task_and_capture(cmd, None, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(err, HeadlessError::Timeout);
    }

    #[test]
    fn qodercn_summary_uses_readonly_tool_contract() {
        assert_eq!(bare_program_name(AgentKind::Qodercn), Some("qodercn"));
        // 任务处理仍不在范围内(L3),但总结/群聊的 headless 适配器已就绪。
        assert!(
            build_task_command(AgentKind::Qodercn, "qodercn", Path::new("/tmp"), "s", "p")
                .is_none()
        );
        let (cmd, stdin) =
            build_command_parts(AgentKind::Qodercn, "qodercn", "指令", "数据").unwrap();
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "qodercn");
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"-p".to_string()));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(args.contains(&"--tools".to_string()));
        assert!(args.contains(&QODERCN_TOOLS.to_string()));
        assert!(args.contains(&"--disallowed-tools".to_string()));
        assert!(args.contains(&"Bash".to_string()));
        assert!(args.contains(&"WebSearch".to_string()));
        // 指示 + 数据经 stdin,不落在 `-p` 参数里。
        let stdin_text = String::from_utf8_lossy(stdin.as_ref().unwrap());
        assert!(stdin_text.contains("指令"));
        assert!(stdin_text.contains("数据"));
    }

    #[test]
    fn bare_program_name_maps_goose_to_goose() {
        assert_eq!(bare_program_name(AgentKind::Goose), Some("goose"));
    }

    #[test]
    fn build_command_goose_summary_uses_run_no_session_quiet_text_and_clears_session() {
        let (cmd, stdin) = build_command(AgentKind::Goose, "goose", "内容").unwrap();
        assert_eq!(stdin, None, "Goose 总结走 --text 参数,不写 stdin");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..4],
            &["run", "--no-session", "--quiet", "--text"],
            "总结命令是 goose run --no-session --quiet --text <prompt>(spec D7)"
        );
        assert_eq!(args.len(), 5, "第 5 个参数是拼接的 prompt 文本");
        let cleared = cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k.to_str() == Some(dozer_core::paths::session_env()) && v.is_none());
        assert!(cleared, "总结场景应移除 dozer_core::paths::session_env()");
    }

    #[test]
    fn build_task_command_goose_keeps_session_env_and_sets_cwd() {
        let (cmd, _) = build_task_command(
            AgentKind::Goose,
            "goose",
            Path::new("/tmp/probe-dir"),
            "sess-1",
            "prompt",
        )
        .unwrap();
        assert_eq!(
            cmd.as_std().get_current_dir(),
            Some(Path::new("/tmp/probe-dir"))
        );
        let envs: std::collections::HashMap<_, _> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(
            envs.get(dozer_core::paths::session_env()),
            Some(&"sess-1".to_string()),
            "Todo 派发保留 DOZER_SESSION_ID 让 hooks 记录状态"
        );
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..3],
            &["run", "--quiet", "--text"],
            "Todo 命令不含 --no-session(spec D7)"
        );
    }

    #[test]
    fn bare_program_name_maps_aider_to_aider() {
        assert_eq!(bare_program_name(AgentKind::Aider), Some("aider"));
    }

    #[test]
    fn build_command_aider_summary_uses_message_flags_and_clears_bridge_env() {
        let (cmd, stdin) = build_command(AgentKind::Aider, "aider", "内容").unwrap();
        assert_eq!(stdin, None, "Aider 总结走 --message 参数");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "--message");
        assert!(args.contains(&"--no-stream".to_string()));
        assert!(args.contains(&"--no-pretty".to_string()));
        assert!(args.contains(&"--no-auto-commits".to_string()));
        assert!(
            args.contains(&"--no-fancy-input".to_string()),
            "非 TTY 环境必须 --no-fancy-input,否则 vt100 raw_mode 报 Invalid argument"
        );
        let cleared = cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k.to_str() == Some(dozer_core::paths::session_env()) && v.is_none());
        assert!(cleared, "总结场景移除 dozer_core::paths::session_env()");
        let bridge_env_cleared = cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k.to_str() == Some("DOZER_AIDER_CHAT_HISTORY") && v.is_none());
        assert!(bridge_env_cleared, "总结场景移除 bridge env,避免重复落库");
    }

    #[test]
    fn build_task_command_aider_uses_yes_always_and_keeps_cwd() {
        let (cmd, _) = build_task_command(
            AgentKind::Aider,
            "aider",
            Path::new("/tmp/probe-dir"),
            "sess-1",
            "prompt",
        )
        .unwrap();
        assert_eq!(
            cmd.as_std().get_current_dir(),
            Some(Path::new("/tmp/probe-dir"))
        );
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "--message");
        assert!(args.contains(&"--yes-always".to_string()));
        // 不强制覆盖用户 auto-commit 设置。
        assert!(!args.contains(&"--no-auto-commits".to_string()));
        assert!(!args.contains(&"--auto-commits".to_string()));
    }

    #[test]
    fn clean_aider_stdout_strips_banner_lines_only() {
        let raw = "Aider v0.86.2\nModel: openai/deepseek-v3 with whole edit format\nGit repo: none\nRepo-map: disabled\n\nhello world\n\nTokens: 555 sent, 2 received.\n";
        let cleaned = clean_aider_stdout(raw);
        assert_eq!(cleaned, "hello world");
    }
}
