//! 私钥认证主机的密钥**文件**:载入主机时解析一次,用来判断这台主机能不能被免确认、
//! 以及配置有没有变过。agent 这条路不读私钥内容。
//!
//! `key_path` 是个名字,项目里的符号链接能让它随时指向用户的另一把私钥;放行与审批
//! 批准的是那一刻解析到的文件,之后不再按名字重新找。

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::AuthMethod;

/// 解析到的私钥文件。只在内存里,由 [`ResolvedKey::of`] 产生。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedKey {
    /// 绝对的规范化路径。
    pub(super) path: String,
    /// 文件在项目目录之外,即项目里的 agent 换不掉它。只有这样的钥匙才能免确认。
    pub(super) outside_project: bool,
    /// 解析时文件的 (设备号, inode)。
    identity: (u64, u64),
}

impl ResolvedKey {
    /// `auth` 用到的私钥文件。口令认证没有;相对路径(含 `~` 开头)、不存在、
    /// 无法规范化时也没有。
    pub(super) fn of(auth: &AuthMethod, project_root: &Path) -> Option<Self> {
        let AuthMethod::PrivateKey { key_path } = auth else {
            return None;
        };
        let configured = Path::new(key_path);
        if !configured.is_absolute() {
            return None;
        }
        let path = configured.canonicalize().ok()?;
        let identity = identity(&path).ok()?;
        Some(Self {
            path: path.to_str()?.to_string(),
            outside_project: !is_inside(project_root, &path),
            identity,
        })
    }

    #[cfg(test)]
    pub(super) fn fake(path: &str) -> Self {
        Self {
            path: path.into(),
            outside_project: true,
            identity: (0, 0),
        }
    }
}

fn identity(path: &Path) -> std::io::Result<(u64, u64)> {
    path.metadata().map(|m| (m.dev(), m.ino()))
}

/// 已规范化的 `path` 是否就是 `root` 或在它下面。逐级祖先按 (设备号, inode) 比较而不是
/// 比较路径文本,这样 macOS 的 `/System/Volumes/Data/...` 别名与大小写差异也算同一个目录。
///
/// 读不到元数据时返回错误,由调用方决定哪边才安全:「在里面」有害时用 [`is_inside`],
/// 「在外面」有害时(只许写进项目)只认 `Ok(true)`。
pub(super) fn contains(root: &Path, path: &Path) -> std::io::Result<bool> {
    let root = identity(root)?;
    for ancestor in path.ancestors() {
        if identity(ancestor)? == root {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 同 [`contains`],任何元数据读取失败都按「在里面」处理。
pub(super) fn is_inside(root: &Path, path: &Path) -> bool {
    contains(root, path).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    fn resolve(path: &Path, root: &Path) -> ResolvedKey {
        let key_path = path.to_str().unwrap().to_string();
        ResolvedKey::of(&AuthMethod::PrivateKey { key_path }, root).expect("resolved")
    }

    #[test]
    fn a_sibling_directory_with_a_shared_name_prefix_is_not_treated_as_inside() {
        let (_dir, root) = canonical_tempdir();
        let project = root.join("p");
        let sibling = root.join("p-evil");
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        assert!(!is_inside(&project, &sibling));
        assert!(!is_inside(&project, &root));
        assert!(is_inside(&project, &project));
        assert!(is_inside(&project, &project.join("sub")));
        // 读不到元数据:按在里面处理。
        assert!(is_inside(&project, &sibling.join("missing")));
        assert!(is_inside(&root.join("missing"), &sibling));
    }

    #[test]
    fn a_firmlink_alias_of_the_project_root_is_treated_as_the_same_directory() {
        let (_dir, root) = canonical_tempdir();
        let alias = Path::new("/System/Volumes/Data").join(root.strip_prefix("/").unwrap());
        if !alias.exists() {
            eprintln!("skipped: no /System/Volumes/Data alias of the temp dir on this system"); // cli-output
            return;
        }
        std::fs::write(root.join("k"), "k").unwrap();
        for (project, key) in [(&root, alias.join("k")), (&alias, root.join("k"))] {
            assert!(!key.starts_with(project), "the paths must differ as text");
            assert!(is_inside(project, &key));
            assert!(!resolve(&key, project).outside_project);
        }
    }
}
