//! SSH 面板给外部 agent 的能力声明(spec `2026-12-22-ssh-agent-tools-design.md`)。
//!
//! 九个工具:`ssh_list_hosts` 只读;其余(执行命令与 SFTP 读写)都走 GUI 总线,
//! 且必须经用户审批后才执行(该主机设为自动批准时除外)。这里只有"是什么":
//! 名称、说明、参数 schema、策略、执行位置与常量;处理器在别处。
//! 刻意不依赖 GUI / dozerd / SSH 库。

use dozer_capability::{
    CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, Concurrency, ExecLocation, GuiExec,
    NoParams,
};
use schemars::JsonSchema;
use serde::Deserialize;

/// 总线超时:审批等待 + 最长执行 + 余量,必须大于 `APPROVAL_WAIT_MS + EXEC_TIMEOUT_MAX_SECS`。
pub const SSH_BUS_TIMEOUT_MS: u64 = 1_020_000;
/// 等用户审批的最长时间(毫秒)。
pub const APPROVAL_WAIT_MS: u64 = 300_000;
/// `ssh_exec` 默认超时(秒)。
pub const EXEC_TIMEOUT_DEFAULT_SECS: u32 = 60;
/// `ssh_exec` 超时上限(秒)。
pub const EXEC_TIMEOUT_MAX_SECS: u32 = 600;
/// 命令输出返回的总字节上限(超出则保留头尾、截断中间)。
pub const OUTPUT_CAP_BYTES: usize = 65_536;
/// 截断时保留的开头字节数。
pub const OUTPUT_HEAD_BYTES: usize = 16_384;
/// `ssh_sftp_read` 默认读取字节数。
pub const SFTP_READ_DEFAULT_BYTES: u32 = 262_144;
/// `ssh_sftp_read` 单次读取上限。
pub const SFTP_READ_MAX_BYTES: u32 = 1_048_576;
/// `ssh_sftp_write` 的内容上限(字节)。
pub const SFTP_WRITE_MAX_BYTES: usize = 1_048_576;
/// `ssh_sftp_list` 一次最多返回的条目数。
pub const SFTP_LIST_MAX_ENTRIES: usize = 2_000;
/// `ssh_sftp_list` 最多扫描的目录条目数;到了就停,总数只是下限。
pub const SFTP_LIST_SCAN_MAX_ENTRIES: usize = 20_000;
/// 一次上传或下载的文件大小上限(字节,64 MiB)。
pub const SFTP_TRANSFER_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 同一主机同时进行的请求数上限。
pub const PER_HOST_INFLIGHT: usize = 3;

/// `ssh_exec` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExecParams {
    /// 主机的 `id` 或精确 `name`(见 `ssh_list_hosts`)。
    pub host: String,
    /// 要在远端执行的命令。
    pub command: String,
    /// 超时秒数,默认 60,上限 600。
    #[serde(default)]
    pub timeout_secs: Option<u32>,
}

/// `ssh_terminal_wait` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TerminalWaitParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 超时秒数,默认 60,上限 600。
    #[serde(default)]
    pub timeout_secs: Option<u32>,
}

/// `ssh_sftp_list` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpListParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 远端目录路径。
    pub path: String,
}

/// `ssh_sftp_reveal` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpRevealParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 要在文件树里显示的远端目录。
    pub path: String,
}

/// `ssh_sftp_read` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpReadParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 远端文件路径。
    pub path: String,
    /// 从第几个字节开始读,默认 0。
    #[serde(default)]
    pub offset: Option<u64>,
    /// 最多读多少字节,默认 262144,上限 1048576。
    #[serde(default)]
    pub max_bytes: Option<u32>,
}

/// `ssh_sftp_write` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpWriteParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 远端文件路径。
    pub path: String,
    /// 要写入的文本内容(UTF-8)。
    pub content: String,
    /// 目标已存在时是否覆盖,默认 false(已存在则报错)。
    #[serde(default)]
    pub overwrite: Option<bool>,
}

/// `ssh_sftp_remove` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpRemoveParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 要删除的远端文件、符号链接或空目录的路径。
    pub path: String,
}

/// `ssh_sftp_upload` / `ssh_sftp_download` 的参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SftpTransferParams {
    /// 主机的 `id` 或精确 `name`。
    pub host: String,
    /// 本机文件路径:绝对路径,或相对项目根;必须在当前项目目录内。
    pub local_path: String,
    /// 远端文件路径。
    pub remote_path: String,
}

const fn decl(name: &'static str, policy: CapabilityPolicy, mutating: bool) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "ssh",
        group: "ssh",
        policy,
        exec: ExecLocation::Gui(GuiExec {
            concurrency: Concurrency::Parallel,
            timeout_ms: SSH_BUS_TIMEOUT_MS,
            mutating,
            cancellable: true,
        }),
        requires_session: false,
    }
}

fn no_params_schema() -> serde_json::Value {
    dozer_capability::schema_of::<NoParams>()
}
fn exec_schema() -> serde_json::Value {
    dozer_capability::schema_of::<ExecParams>()
}
fn wait_schema() -> serde_json::Value {
    dozer_capability::schema_of::<TerminalWaitParams>()
}
fn list_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpListParams>()
}
fn reveal_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpRevealParams>()
}
fn read_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpReadParams>()
}
fn write_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpWriteParams>()
}
fn remove_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpRemoveParams>()
}
fn transfer_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SftpTransferParams>()
}

/// `ssh_list_hosts`:列出用户配置的 SSH 主机。
pub const LIST_HOSTS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_list_hosts", CapabilityPolicy::ReadOnly, false),
    description: "列出用户在 Dozer 里配置的 SSH 主机:id、name、地址与是否设为自动批准。其余 ssh_* 工具的 host 参数就用这里返回的 id 或精确 name。只读,不需要审批,不会连接任何主机。",
    params_schema: no_params_schema,
};

/// `ssh_exec`:把一条命令敲进用户的终端。
pub const EXEC: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_exec", CapabilityPolicy::NeedsApproval, true),
    description: "把一条单行命令敲进用户的终端(Dozer SSH 面板里这台主机的终端页签)并返回之后的输出,用户全程看得到;沿用终端当前的身份、目录与环境。要求用户已经连着这台主机,agent 不能自己连接。host 是主机的 id 或精确 name(见 ssh_list_hosts)。必须经用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。终端在全屏程序里、用户当前行有没提交的输入、光标不在 shell 提示符上、或还有一条 agent 命令在进行时直接拒绝([terminal_busy])。没有退出码(exit_code 固定为 null),输出里 stdout 与错误输出合在一起;需要退出码时在命令后接 `; echo $?`。completed 为 true 表示输出静默后回到了提示符(这是推断);为 false 时命令可能仍在运行,用 ssh_terminal_wait 继续等,timeout_secs 默认 60、上限 600。waiting_for_input 表示终端在要口令或确认,只能由用户在终端里处理。user_interfered 表示期间用户敲过键;除了回答命令的提问以外,用户一敲键就不再收集之后的输出。终端提示符在等待审批期间变了也会拒绝。命令里有会被历史展开的 `!`(或以 `^` 开头)时拒绝,把它放进单引号。输出超过 65536 字节时保留开头与结尾,截断中间。",
    params_schema: exec_schema,
};

/// `ssh_terminal_wait`:继续等同一条命令。
pub const TERMINAL_WAIT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_terminal_wait", CapabilityPolicy::NeedsApproval, false),
    description: "继续等待上一条 ssh_exec 敲进用户终端的命令,返回上次之后的新输出;不发送任何字节;命令发送前已经过审批,不需要再次确认。返回字段同 ssh_exec。没有在进行的 agent 命令时报错([no_command])。要停止命令只能由用户在终端里按 Ctrl-C。host 是主机的 id 或精确 name,timeout_secs 默认 60、上限 600。",
    params_schema: wait_schema,
};

/// `ssh_sftp_list`:列出远端目录。
pub const SFTP_LIST: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_list", CapabilityPolicy::NeedsApproval, false),
    description: "通过 SFTP 列出用户配置的 SSH 主机上某个目录的内容(名称、类型、大小、修改时间),按名称排序,不递归;最多返回 2000 条,超出时 truncated 为 true,total 是条目总数。目录过大时只扫描前 20000 条(名字特别长时更少),此时 total_is_lower_bound 为 true,total 只是下限,更靠前的名称也可能没有列出。超过 512 字节的名字会被截断并带 name_truncated。host 是主机的 id 或精确 name(见 ssh_list_hosts)。只读操作,但仍需用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: list_schema,
};

/// `ssh_sftp_reveal`:在用户的文件树里显示远端目录。
pub const SFTP_REVEAL: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_reveal", CapabilityPolicy::NeedsApproval, false),
    description: "把用户屏幕上这台主机的文件传输页签里的远端文件树定位到指定目录(可以在主目录之外),返回服务端解析后的 path。只改变界面显示,不改远端任何内容;之后用户点上传会传到这个目录。要求用户已经打开这台主机的文件传输页签,没有打开时直接报错。目录不存在、不是目录或无权限时报错。host 是主机的 id 或精确 name(见 ssh_list_hosts)。需用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: reveal_schema,
};

/// `ssh_sftp_read`:读远端文件。
pub const SFTP_READ: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_read", CapabilityPolicy::NeedsApproval, false),
    description: "通过 SFTP 读取用户配置的 SSH 主机上的一个 UTF-8 文本文件;二进制或非 UTF-8 内容会报错。host 是主机的 id 或精确 name(见 ssh_list_hosts)。offset 是字节偏移,默认 0;max_bytes 默认 262144、上限 1048576。返回 text、offset、bytes_read 与 eof;eof 为 false 时用 offset + bytes_read 续读。只读操作,但仍需用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: read_schema,
};

/// `ssh_sftp_write`:写远端文件。
pub const SFTP_WRITE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_write", CapabilityPolicy::NeedsApproval, true),
    description: "通过 SFTP 把文本内容写入用户配置的 SSH 主机上的一个文件。host 是主机的 id 或精确 name(见 ssh_list_hosts)。content 最多 1048576 字节。overwrite 默认 false:目标已存在时报错而不覆盖。不会创建上级目录。会写远端状态,必须经用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: write_schema,
};

/// `ssh_sftp_remove`:删除远端文件。
pub const SFTP_REMOVE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_remove", CapabilityPolicy::NeedsApproval, true),
    description: "通过 SFTP 删除用户配置的 SSH 主机上的一个文件或一个空目录;符号链接只删链接本身。不递归,目录不为空时报错;路径不存在也报错。host 是主机的 id 或精确 name(见 ssh_list_hosts)。不可恢复,必须经用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: remove_schema,
};

/// `ssh_sftp_upload`:本机文件上传到远端。
pub const SFTP_UPLOAD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_upload", CapabilityPolicy::NeedsApproval, true),
    description: "通过 SFTP 把当前项目里的一个文件(不支持目录,最多 67108864 字节)上传到用户配置的 SSH 主机上,成为一个新文件;内容不经过对话。从不覆盖:远端目标已存在时报错,需要先用 ssh_sftp_remove 删除。不会创建上级目录,最长传输 300 秒。host 是主机的 id 或精确 name(见 ssh_list_hosts);local_path 是项目目录内的本机文件,remote_path 是远端目标的完整文件路径。返回 bytes(传输的字节数)。会写远端状态,必须经用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: transfer_schema,
};

/// `ssh_sftp_download`:远端文件下载到本机。
pub const SFTP_DOWNLOAD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("ssh_sftp_download", CapabilityPolicy::NeedsApproval, true),
    description: "通过 SFTP 把用户配置的 SSH 主机上的一个文件(不支持目录,最多 67108864 字节)下载到当前项目里,成为一个新文件(权限 0600);内容不经过对话。从不覆盖:本机目标已存在时报错。上级目录必须已存在,最长传输 300 秒。host 是主机的 id 或精确 name(见 ssh_list_hosts);remote_path 是远端文件,local_path 是项目目录内的完整目标文件路径。返回 bytes(传输的字节数)。会写本机文件,必须经用户审批后才执行(该主机设为自动批准时除外),等待审批最长 300 秒。",
    params_schema: transfer_schema,
};

/// 全部十个工具,顺序即对外展示顺序。
pub const SPECS: &[&CapabilityToolSpec] = &[
    &LIST_HOSTS,
    &EXEC,
    &TERMINAL_WAIT,
    &SFTP_LIST,
    &SFTP_REVEAL,
    &SFTP_READ,
    &SFTP_WRITE,
    &SFTP_REMOVE,
    &SFTP_UPLOAD,
    &SFTP_DOWNLOAD,
];

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_capability::{CapabilityPolicy, Concurrency, ExecLocation};

    #[test]
    fn names_are_ssh_prefixed_and_in_this_order() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(
            names,
            [
                "ssh_list_hosts",
                "ssh_exec",
                "ssh_terminal_wait",
                "ssh_sftp_list",
                "ssh_sftp_reveal",
                "ssh_sftp_read",
                "ssh_sftp_write",
                "ssh_sftp_remove",
                "ssh_sftp_upload",
                "ssh_sftp_download"
            ]
        );
    }

    #[test]
    fn only_list_hosts_is_read_only_everything_else_needs_approval() {
        for s in SPECS {
            let want = if s.decl.name == "ssh_list_hosts" {
                CapabilityPolicy::ReadOnly
            } else {
                CapabilityPolicy::NeedsApproval
            };
            assert_eq!(s.decl.policy, want, "{}", s.decl.name);
            assert_eq!(s.decl.panel, "ssh");
            assert_eq!(s.decl.group, "ssh");
        }
    }

    #[test]
    fn mutating_flags_match_the_spec() {
        for s in SPECS {
            let ExecLocation::Gui(g) = s.decl.exec else {
                panic!("{} not gui", s.decl.name)
            };
            let want = matches!(
                s.decl.name,
                "ssh_exec"
                    | "ssh_sftp_write"
                    | "ssh_sftp_remove"
                    | "ssh_sftp_upload"
                    | "ssh_sftp_download"
            );
            assert_eq!(g.mutating, want, "{}", s.decl.name);
        }
    }

    #[test]
    fn all_are_gui_parallel_and_cancellable() {
        for s in SPECS {
            let ExecLocation::Gui(g) = s.decl.exec else {
                panic!("{} not gui", s.decl.name)
            };
            assert_eq!(g.concurrency, Concurrency::Parallel);
            assert_eq!(g.timeout_ms, SSH_BUS_TIMEOUT_MS);
            assert!(g.cancellable);
        }
    }

    #[test]
    fn bus_timeout_covers_approval_plus_max_exec() {
        assert!(SSH_BUS_TIMEOUT_MS > APPROVAL_WAIT_MS + EXEC_TIMEOUT_MAX_SECS as u64 * 1000);
    }

    #[test]
    fn schemas_are_objects_with_host_required() {
        for s in SPECS {
            let schema = (s.params_schema)();
            assert_eq!(schema["type"], "object", "{}", s.decl.name);
            let required = schema["required"].as_array();
            let has_host = required.is_some_and(|r| r.iter().any(|v| v == "host"));
            assert_eq!(has_host, s.decl.name != "ssh_list_hosts", "{}", s.decl.name);
        }
    }

    #[test]
    fn exec_description_says_it_types_into_the_users_terminal() {
        let d = EXEC.description;
        for part in [
            "用户的终端",
            "没有退出码",
            "; echo $?",
            "completed",
            "waiting_for_input",
        ] {
            assert!(d.contains(part), "missing {part}: {d}");
        }
        assert!(!d.contains("stderr"), "{d}");
    }

    #[test]
    fn descriptions_state_approval_and_host_semantics() {
        for s in SPECS {
            if s.decl.name != "ssh_list_hosts" {
                assert!(s.description.contains("审批"), "{}", s.decl.name);
                assert!(s.description.contains("name"), "{}", s.decl.name);
            }
        }
    }
}
