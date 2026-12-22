//! 外部 agent 操作 SSH 主机的纯逻辑辅助:不依赖网络与 GUI。
//!
//! 这些函数目前还没有调用点,各项上的 `#[allow(dead_code)]` 注明由哪个任务接入,
//! 接入后删除。

use std::path::{Path, PathBuf};

use dozer_panel_ssh::{
    EXEC_TIMEOUT_DEFAULT_SECS, EXEC_TIMEOUT_MAX_SECS, OUTPUT_CAP_BYTES, OUTPUT_HEAD_BYTES,
};

use super::{SshError, SshHost};

/// 主机查找失败。候选是 `(id, name)`,方便 agent 改用 id 重试。
#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)] // wired in by Task 5(MCP 工具处理)
pub(crate) enum HostLookupError {
    /// 没有匹配;候选为该项目的全部主机。
    NotFound { candidates: Vec<(String, String)> },
    /// 多台主机同名;候选只含重名的那几台。
    Ambiguous { candidates: Vec<(String, String)> },
}

#[allow(dead_code)] // wired in by Task 5
impl HostLookupError {
    /// 给 agent 看的中文说明,列出候选(id + 名称)。
    pub(crate) fn message(&self) -> String {
        let (head, candidates) = match self {
            HostLookupError::NotFound { candidates } => ("找不到这台主机。可用主机", candidates),
            HostLookupError::Ambiguous { candidates } => {
                ("有多台主机重名,请改用 id 指定。候选", candidates)
            }
        };
        let list = candidates
            .iter()
            .map(|(id, name)| format!("id={id} 名称={name}"))
            .collect::<Vec<_>>()
            .join("; ");
        if list.is_empty() {
            format!("{head}:(该项目没有配置任何 SSH 主机)")
        } else {
            format!("{head}:{list}")
        }
    }
}

/// 先按 `id` 精确匹配;否则按 `name` 精确匹配,唯一才返回。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn resolve_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
) -> Result<&'a SshHost, HostLookupError> {
    if let Some(h) = hosts.iter().find(|h| h.id == key) {
        return Ok(h);
    }
    let pair = |h: &SshHost| (h.id.clone(), h.name.clone());
    let named: Vec<&SshHost> = hosts.iter().filter(|h| h.name == key).collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(HostLookupError::NotFound {
            candidates: hosts.iter().map(pair).collect(),
        }),
        many => Err(HostLookupError::Ambiguous {
            candidates: many.iter().map(|h| pair(h)).collect(),
        }),
    }
}

/// `exec` 超时秒数:缺省 60,限制在 1..=600。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn clamp_timeout_secs(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(EXEC_TIMEOUT_DEFAULT_SECS)
        .clamp(1, EXEC_TIMEOUT_MAX_SECS)
}

#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)] // wired in by Task 5
pub(crate) struct CappedOutput {
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) omitted_bytes: usize,
}

fn is_utf8_continuation(b: u8) -> bool {
    b & 0b1100_0000 == 0b1000_0000
}

/// 超过 `OUTPUT_CAP_BYTES` 时保留开头 `OUTPUT_HEAD_BYTES` 与结尾
/// `OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES` 字节,中间换成一行省略标记。
///
/// 切点向内移到 UTF-8 字符边界,所以不会劈开多字节字符;`omitted_bytes` 是实际
/// 省略的字节数(`>= len - OUTPUT_CAP_BYTES`,纯 ASCII 时恰好相等)。解码为有损
/// 转换,非法 UTF-8 变成 U+FFFD,不会 panic。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn cap_output(bytes: &[u8]) -> CappedOutput {
    if bytes.len() <= OUTPUT_CAP_BYTES {
        return CappedOutput {
            text: String::from_utf8_lossy(bytes).into_owned(),
            truncated: false,
            omitted_bytes: 0,
        };
    }
    let mut head_end = OUTPUT_HEAD_BYTES;
    while head_end > 0 && is_utf8_continuation(bytes[head_end]) {
        head_end -= 1;
    }
    let mut tail_start = bytes.len() - (OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES);
    while tail_start < bytes.len() && is_utf8_continuation(bytes[tail_start]) {
        tail_start += 1;
    }
    let omitted_bytes = tail_start - head_end;
    let text = format!(
        "{}\n…省略 {} 字节…\n{}",
        String::from_utf8_lossy(&bytes[..head_end]),
        omitted_bytes,
        String::from_utf8_lossy(&bytes[tail_start..]),
    );
    CappedOutput {
        text,
        truncated: true,
        omitted_bytes,
    }
}

/// 校验 agent 给的本地路径:相对路径按项目根解析;符号链接与 `..` 解析后必须仍在
/// 项目根内,且是已存在的普通文件(首版只传单个文件)。返回规范化后的路径。
#[allow(dead_code)] // wired in by Task 7(SFTP 上传/下载)
pub(crate) fn check_local_path(project_root: &Path, local_path: &Path) -> Result<PathBuf, String> {
    let root = project_root
        .canonicalize()
        .map_err(|_| "项目目录不可用".to_string())?;
    let joined = if local_path.is_absolute() {
        local_path.to_path_buf()
    } else {
        root.join(local_path)
    };
    let canon = joined
        .canonicalize()
        .map_err(|_| "本地路径不存在或无法访问".to_string())?;
    if !canon.starts_with(&root) {
        return Err("本地路径必须在项目目录内".to_string());
    }
    if !canon.is_file() {
        return Err("本地路径必须是文件(暂不支持目录)".to_string());
    }
    Ok(canon)
}

/// 主机密钥未确认/已变更时给 agent 的固定文案(带机器可读前缀);其余错误返回 `None`。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn host_key_message(err: &SshError) -> Option<String> {
    match err {
        SshError::UnknownHostKey { fingerprint, .. } => Some(format!(
            "host_key_unverified: 这台主机的密钥尚未被用户确认(指纹 {fingerprint})。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并确认指纹,然后重试。"
        )),
        SshError::KeyChanged { fingerprint } => Some(format!(
            "host_key_changed: 这台主机的密钥与已记录的不一致(当前指纹 {fingerprint}),可能存在中间人风险。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并核对、确认指纹,然后重试。"
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ssh::{AuthMethod, SshError, SshHost};
    use std::path::Path;

    fn host(id: &str, name: &str) -> SshHost {
        SshHost {
            id: id.into(),
            name: name.into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            auth: AuthMethod::Password,
            agent_auto_approve: false,
        }
    }

    #[test]
    fn resolve_by_id_wins_over_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "b2").unwrap().name, "db");
    }

    #[test]
    fn resolve_by_exact_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "web").unwrap().id, "a1");
    }

    #[test]
    fn duplicate_names_are_ambiguous_and_list_both() {
        let hosts = vec![host("a1", "web"), host("b2", "web"), host("c3", "db")];
        let err = resolve_host(&hosts, "web").unwrap_err();
        match &err {
            HostLookupError::Ambiguous { candidates } => assert_eq!(
                candidates,
                &vec![
                    ("a1".to_string(), "web".to_string()),
                    ("b2".into(), "web".into())
                ]
            ),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("b2"));
    }

    #[test]
    fn name_equal_to_another_hosts_id_resolves_by_id() {
        let hosts = vec![host("x", "other"), host("y", "x")];
        assert_eq!(resolve_host(&hosts, "x").unwrap().id, "x");
    }

    #[test]
    fn missing_host_lists_candidates() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        let err = resolve_host(&hosts, "nope").unwrap_err();
        match &err {
            HostLookupError::NotFound { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected NotFound, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("db"));
    }

    #[test]
    fn clamp_timeout_defaults_and_bounds() {
        assert_eq!(clamp_timeout_secs(None), 60);
        assert_eq!(clamp_timeout_secs(Some(0)), 1);
        assert_eq!(clamp_timeout_secs(Some(30)), 30);
        assert_eq!(clamp_timeout_secs(Some(9999)), 600);
    }

    #[test]
    fn cap_output_keeps_head_and_tail_and_marks_the_gap() {
        let mut bytes = vec![b'a'; 16_384];
        bytes.extend(vec![b'm'; 70_000 - 16_384 - 49_152]);
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 70_000);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 70_000 - 65_536);
        let marker = format!("\n…省略 {} 字节…\n", 70_000 - 65_536);
        let (head, tail) = out.text.split_once(&marker).expect("marker present once");
        assert_eq!(head.len(), 16_384);
        assert!(head.bytes().all(|b| b == b'a'));
        assert_eq!(tail.len(), 65_536 - 16_384);
        assert!(tail.bytes().all(|b| b == b'z'));
    }

    #[test]
    fn cap_output_small_input_is_untouched() {
        let out = cap_output("hello 世界".as_bytes());
        assert_eq!(out.text, "hello 世界");
        assert!(!out.truncated);
        assert_eq!(out.omitted_bytes, 0);
        let exact = vec![b'x'; 65_536];
        assert!(!cap_output(&exact).truncated);
    }

    #[test]
    fn cap_output_never_splits_a_multibyte_char() {
        // 3 字节字符,两个切点都不会落在字符边界上。
        let s = "中".repeat(40_000);
        let out = cap_output(s.as_bytes());
        assert!(out.truncated);
        assert!(!out.text.contains('\u{FFFD}'));
        assert!(out.omitted_bytes >= s.len() - 65_536);
        assert!(out.omitted_bytes < s.len());
    }

    #[test]
    fn cap_output_replaces_invalid_utf8() {
        let mut bytes = vec![0xFF, 0xFE, b'a'];
        let out = cap_output(&bytes);
        assert!(out.text.contains('\u{FFFD}'));
        bytes = vec![0xFF; 200_000];
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert!(out.text.contains('\u{FFFD}'));
    }

    fn root_with_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), "x").unwrap();
        (dir, root)
    }

    #[test]
    fn local_path_inside_root_is_ok() {
        let (_d, root) = root_with_file();
        let canon = root.canonicalize().unwrap().join("sub/a.txt");
        assert_eq!(
            check_local_path(&root, Path::new("sub/a.txt")).unwrap(),
            canon
        );
        assert_eq!(
            check_local_path(&root, &root.join("sub/a.txt")).unwrap(),
            canon
        );
    }

    #[test]
    fn local_path_with_dotdot_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        std::fs::write(d.path().join("secret.txt"), "s").unwrap();
        assert!(check_local_path(&root, Path::new("../secret.txt")).is_err());
        assert!(check_local_path(&root, Path::new("sub/../../secret.txt")).is_err());
    }

    #[test]
    fn local_path_symlink_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        let secret = d.path().join("secret.txt");
        std::fs::write(&secret, "s").unwrap();
        std::os::unix::fs::symlink(&secret, root.join("link.txt")).unwrap();
        assert!(check_local_path(&root, Path::new("link.txt")).is_err());
    }

    #[test]
    fn local_path_directory_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub")).is_err());
    }

    #[test]
    fn local_path_nonexistent_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub/missing.txt")).is_err());
    }

    #[test]
    fn host_key_messages_have_the_expected_prefixes() {
        let unknown = SshError::UnknownHostKey {
            fingerprint: "SHA256:abc".into(),
            key_bytes: vec![1, 2, 3],
        };
        let m = host_key_message(&unknown).unwrap();
        assert!(m.starts_with("host_key_unverified: "));
        assert!(m.contains("SHA256:abc"));
        let changed = SshError::KeyChanged {
            fingerprint: "SHA256:def".into(),
        };
        assert!(
            host_key_message(&changed)
                .unwrap()
                .starts_with("host_key_changed: ")
        );
        assert!(host_key_message(&SshError::AuthFailed).is_none());
    }
}
