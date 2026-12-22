//! 请求指向哪台主机、哪个本地文件:主机查找与本地路径检查。

use std::path::{Path, PathBuf};

use dozer_core::protocol::CapabilityRequest;

use crate::extensions::ssh::SshHost;
use crate::extensions::ssh::trust::host_fingerprint;

/// 用户批准的那台主机已不是现在这台(或它的私钥文件被换过)。
pub(super) const HOST_CHANGED: &str = "主机配置在等待审批期间被修改";

/// 主机查找失败。候选是 `(id, name)`,方便 agent 改用 id 重试。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HostLookupError {
    /// 没有匹配;候选为该项目的全部主机。
    NotFound { candidates: Vec<(String, String)> },
    /// 多台主机同名;候选只含重名的那几台。
    Ambiguous { candidates: Vec<(String, String)> },
}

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

/// 这次请求作用于哪台主机。`bound` 是用户已看过的那台:指纹含 `id`,所以这是按 id
/// 重新取并核对,主机没了或被改过都匹配不上;绝不退回按名称查找。
pub(super) fn target_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
    bound: Option<&str>,
) -> Result<&'a SshHost, String> {
    match bound {
        Some(bound) => hosts
            .iter()
            .find(|h| host_fingerprint(h) == bound)
            .ok_or_else(|| HOST_CHANGED.to_string()),
        None => resolve_host(hosts, key).map_err(|e| e.message()),
    }
}

/// 请求指向的主机 id(审计日志用);解析不到为 `None`。
pub(crate) fn request_host_id(request: &CapabilityRequest, hosts: &[SshHost]) -> Option<String> {
    let key = request.args.get("host")?.as_str()?;
    resolve_host(hosts, key).ok().map(|host| host.id.clone())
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

#[cfg(test)]
mod tests {
    use super::super::test_support::host;
    use super::*;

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
    fn local_path_in_a_sibling_sharing_the_name_prefix_is_rejected() {
        let (d, root) = root_with_file();
        let sibling = d.path().join("proj-evil");
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(sibling.join("x.txt"), "s").unwrap();
        for path in [Path::new("../proj-evil/x.txt"), &sibling.join("x.txt")] {
            let error = check_local_path(&root, path).unwrap_err();
            assert_eq!(error, "本地路径必须在项目目录内");
        }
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
}
