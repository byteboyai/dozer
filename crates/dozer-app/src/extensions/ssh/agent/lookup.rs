//! 请求指向哪台主机、哪个本地文件:主机查找与本地路径检查。

use std::path::{Path, PathBuf};

use dozer_core::protocol::CapabilityRequest;

use crate::extensions::ssh::SshHost;
use crate::extensions::ssh::key_file::{contains, is_inside};
use crate::extensions::ssh::trust::host_fingerprint;

/// 用户批准的那台主机已不是现在这台(或它的私钥文件被换过)。
pub(super) const HOST_CHANGED: &str = "主机配置在等待审批期间被修改";

/// 用户批准的那个本地文件(或下载目录)已不是现在这个。
pub(super) const LOCAL_CHANGED: &str = "本地文件在等待审批期间被替换或改动,没有传输";

pub(super) const LOCAL_TARGET_EXISTS: &str = "本地目标已存在,没有覆盖;请先移走它,或换一个路径";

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

/// 审批绑定(`ApprovalAsk::bound`):主机指纹,有本地文件时再加一行它的身份。两部分都是
/// 单行 JSON,里面的换行总是转义的,所以按第一个换行就能精确拆开。
pub(super) fn join_bound(host: &str, local: Option<&str>) -> String {
    match local {
        Some(local) => format!("{host}\n{local}"),
        None => host.to_string(),
    }
}

/// [`join_bound`] 的逆:主机指纹与本地文件的身份。
pub(super) fn split_bound(bound: &str) -> (&str, Option<&str>) {
    match bound.split_once('\n') {
        Some((host, local)) => (host, Some(local)),
        None => (bound, None),
    }
}

/// 命令类请求的审批绑定还带着终端页签的实例号;分隔符是控制字符,指纹与本地文件
/// 身份(单行 JSON)里不会出现。
const TERMINAL_MARK: &str = "\u{1e}terminal=";

pub(super) fn bind_terminal(bound: &str, instance: u64) -> String {
    format!("{bound}{TERMINAL_MARK}{instance}")
}

/// 排在最后:确认框里给用户看过的提示符行。
const PROMPT_MARK: &str = "\u{1f}prompt=";

pub(super) fn bind_prompt(bound: &str, line: &str) -> String {
    format!("{bound}{PROMPT_MARK}{line}")
}

/// [`bind_prompt`] 的逆。
pub(super) fn split_prompt(bound: &str) -> (&str, Option<&str>) {
    match bound.split_once(PROMPT_MARK) {
        Some((rest, line)) => (rest, Some(line)),
        None => (bound, None),
    }
}

/// [`bind_terminal`] 的逆:其余部分与实例号(提示符部分一并去掉)。
pub(super) fn split_terminal(bound: &str) -> (&str, Option<u64>) {
    let (bound, _) = split_prompt(bound);
    match bound.split_once(TERMINAL_MARK) {
        Some((rest, instance)) => (rest, instance.parse().ok()),
        None => (bound, None),
    }
}

/// 这次请求作用于哪台主机。`bound` 是审批绑定,只看其中的主机部分,即用户已看过的
/// 那台:指纹含 `id`,所以这是按 id 重新取并核对,主机没了或被改过都匹配不上;绝不退回
/// 按名称查找。
pub(super) fn target_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
    bound: Option<&str>,
) -> Result<&'a SshHost, String> {
    match bound {
        Some(bound) => hosts
            .iter()
            .find(|h| host_fingerprint(h) == split_bound(split_terminal(bound).0).0)
            .ok_or_else(|| HOST_CHANGED.to_string()),
        None => resolve_host(hosts, key).map_err(|e| e.message()),
    }
}

/// 请求里的 `host` 参数原文。
pub(super) fn host_key(request: &CapabilityRequest) -> Option<&str> {
    request.args.get("host")?.as_str()
}

/// 请求指向的主机 id(审计日志用);解析不到为 `None`。
pub(crate) fn request_host_id(request: &CapabilityRequest, hosts: &[SshHost]) -> Option<String> {
    let key = host_key(request)?;
    resolve_host(hosts, key).ok().map(|host| host.id.clone())
}

/// 校验 agent 给的本地路径:相对路径按项目根解析;符号链接与 `..` 解析后必须仍在
/// 项目根内,且是已存在的普通文件(首版只传单个文件)。返回规范化后的路径。
/// 来源不可用的统一说法:不存在、无法访问、在项目外都是这一句,不让 agent 借不同的
/// 提示探测项目外的路径是否存在。
pub(crate) const SOURCE_PATH_UNUSABLE: &str = "本地路径不可用:必须是项目目录内已存在的文件";
/// 下载目标不可用的统一说法,理由同 [`SOURCE_PATH_UNUSABLE`]。
pub(crate) const DESTINATION_PATH_UNUSABLE: &str =
    "本地目标不可用:上级目录必须是项目目录内已存在的目录";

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
        .map_err(|_| SOURCE_PATH_UNUSABLE.to_string())?;
    if !canon.starts_with(&root) {
        return Err(SOURCE_PATH_UNUSABLE.to_string());
    }
    if !canon.is_file() {
        return Err("本地路径必须是文件(暂不支持目录)".to_string());
    }
    Ok(canon)
}

/// 校验下载要新建的本地文件:相对路径按项目根解析;上级目录必须已存在,解析符号链接与
/// `..` 后仍在项目根内;目标本身不能已存在(含悬空的符号链接),也不能落在信任文件所在的
/// 目录。返回规范化的上级目录加文件名。
pub(crate) fn check_local_destination(
    project_root: &Path,
    trust_file: &Path,
    local_path: &Path,
) -> Result<PathBuf, String> {
    let root = project_root
        .canonicalize()
        .map_err(|_| "项目目录不可用".to_string())?;
    let joined = root.join(local_path);
    let (Some(dir), Some(name)) = (joined.parent(), joined.file_name()) else {
        return Err("本地目标必须是一个文件路径".to_string());
    };
    let dir = dir
        .canonicalize()
        .map_err(|_| DESTINATION_PATH_UNUSABLE.to_string())?;
    // 读不到元数据时按不在里面处理:这里放行才是危险的一边。
    if !contains(&root, &dir).unwrap_or(false) {
        return Err(DESTINATION_PATH_UNUSABLE.to_string());
    }
    if is_trust_dir(trust_file, &dir) {
        return Err("不能写入 Dozer 自己的数据目录".to_string());
    }
    let target = dir.join(name);
    match target.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(_) => Err("本地目标无法访问".to_string()),
        Ok(found) if found.is_symlink() => Err("本地目标是符号链接,不会写入".to_string()),
        Ok(_) => Err(LOCAL_TARGET_EXISTS.to_string()),
    }
}

/// `dir` 是否就是信任文件所在的目录;不确定时按是处理。
///
/// 拒绝整个目录而不是只比较文件名:文件系统不区分大小写,还会折叠某些 Unicode 字符,
/// 按文本比较会漏掉同一个文件的其它写法。
pub(super) fn is_trust_dir(trust_file: &Path, dir: &Path) -> bool {
    let Some(trust_dir) = trust_file.parent() else {
        return true;
    };
    match trust_dir.canonicalize() {
        Ok(trust_dir) => is_inside(&trust_dir, dir) && is_inside(dir, &trust_dir),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::host;
    use super::*;

    #[test]
    fn a_missing_and_an_outside_source_give_the_same_answer() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let existing = outside.path().join("secret.txt");
        std::fs::write(&existing, "x").unwrap();
        let missing = outside.path().join("nope.txt");
        let a = check_local_path(root.path(), &existing).unwrap_err();
        let b = check_local_path(root.path(), &missing).unwrap_err();
        let c = check_local_path(root.path(), Path::new("nope-inside.txt")).unwrap_err();
        assert_eq!(a, b);
        assert_eq!(b, c);
    }

    #[test]
    fn a_missing_and_an_outside_destination_directory_give_the_same_answer() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let trust = root.path().join("never/trust.json");
        let a =
            check_local_destination(root.path(), &trust, &outside.path().join("f")).unwrap_err();
        let b =
            check_local_destination(root.path(), &trust, Path::new("missing-dir/f")).unwrap_err();
        assert_eq!(a, b);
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
            assert_eq!(error, SOURCE_PATH_UNUSABLE);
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

    // ---- 下载目标 ----

    /// 项目 `proj` 与信任文件 `state/trust.json`(不存在)。
    fn destination(root: &Path, path: impl AsRef<Path>) -> Result<PathBuf, String> {
        let trust = root.parent().unwrap().join("state/trust.json");
        check_local_destination(root, &trust, path.as_ref())
    }

    #[test]
    fn a_new_file_inside_the_project_is_a_valid_destination() {
        let (_d, root) = root_with_file();
        let canon = root.canonicalize().unwrap().join("sub/new.txt");
        for path in [
            PathBuf::from("sub/new.txt"),
            "sub/../sub/new.txt".into(),
            root.join("sub/new.txt"),
        ] {
            assert_eq!(destination(&root, path).unwrap(), canon);
        }
        std::os::unix::fs::symlink(root.join("sub"), root.join("inner")).unwrap();
        assert_eq!(destination(&root, "inner/new.txt").unwrap(), canon);
    }

    #[test]
    fn download_destination_outside_the_project_is_rejected() {
        let (d, root) = root_with_file();
        std::os::unix::fs::symlink(d.path(), root.join("out")).unwrap();
        for path in [
            PathBuf::from("../new.txt"),
            "sub/../../new.txt".into(),
            "out/new.txt".into(),
            d.path().join("new.txt"),
        ] {
            let error = destination(&root, &path).unwrap_err();
            assert_eq!(error, DESTINATION_PATH_UNUSABLE, "{path:?}");
        }
        for path in ["", ".", "..", "/", "sub/..", "missing/new.txt", "a\0b"] {
            assert!(destination(&root, path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn download_destination_sibling_prefix_is_rejected() {
        let (d, root) = root_with_file();
        let sibling = d.path().join("proj-evil");
        std::fs::create_dir(&sibling).unwrap();
        for path in [Path::new("../proj-evil/x.txt"), &sibling.join("x.txt")] {
            let error = destination(&root, path).unwrap_err();
            assert_eq!(error, DESTINATION_PATH_UNUSABLE);
        }
    }

    #[test]
    fn download_destination_through_a_symlink_final_component_is_rejected() {
        let (d, root) = root_with_file();
        let link = root.join("link");
        for target in [d.path().join("absent"), root.join("sub/a.txt")] {
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let error = destination(&root, "link").unwrap_err();
            assert!(error.contains("符号链接"), "{error}");
        }
    }

    #[test]
    fn an_existing_download_destination_is_rejected() {
        let (_d, root) = root_with_file();
        for path in ["sub/a.txt", "sub", "sub/"] {
            let error = destination(&root, path).unwrap_err();
            assert!(error.contains("已存在"), "{error}");
        }
    }

    #[test]
    fn download_destination_equal_to_the_trust_file_is_rejected() {
        let (_d, root) = root_with_file();
        std::fs::create_dir(root.join("state")).unwrap();
        std::os::unix::fs::symlink(root.join("state"), root.join("alias")).unwrap();
        let trust = root.join("state/trust.json");
        let check = |path: &str| check_local_destination(&root, &trust, Path::new(path));
        // 不区分大小写的文件系统上,后几种写法都是同一个文件。
        for path in [
            "state/trust.json",
            "alias/trust.json",
            "state/TRUST.json",
            "state/tru\u{17f}t.json",
        ] {
            let error = check(path).unwrap_err();
            assert!(error.contains("Dozer"), "{path}: {error}");
        }
        assert!(check("sub/trust.json").is_ok());
        // 说不清信任文件在哪里时一律拒绝。
        let unknown = check_local_destination(&root, Path::new(""), Path::new("sub/b"));
        assert!(unknown.is_err());
    }
}
