//! 私钥认证主机的密钥**文件**:载入主机时解析一次,agent 执行时只用解析结果。
//!
//! `key_path` 是个名字,项目里的符号链接能让它随时指向用户的另一把私钥;放行与审批
//! 批准的是那一刻解析到的文件,之后不再按名字重新找。

use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use russh::keys::PrivateKey;

use super::{AuthMethod, SshError};

/// 私钥文件大小上限;真实的私钥只有几 KiB。
const MAX_KEY_BYTES: u64 = 64 * 1024;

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

    /// 读取并解码私钥。会阻塞(加密私钥的解码也很慢),放在 `spawn_blocking` 里跑。
    pub(super) fn load(&self, passphrase: Option<&str>) -> Result<Box<PrivateKey>, KeyLoadError> {
        let secret = self.read().ok_or(KeyLoadError::Changed)?;
        russh::keys::decode_secret_key(&secret, passphrase)
            .map(Box::new)
            .map_err(|_| KeyLoadError::Ssh(SshError::AuthFailed))
    }

    /// 路径必须仍规范化到自己,且是大小有限的普通文件;否则 `None`。
    fn read(&self) -> Option<String> {
        let path = Path::new(&self.path);
        if path.canonicalize().ok()? != path {
            return None;
        }
        let before = path.symlink_metadata().ok()?;
        // 打开设备文件可能有副作用,先看类型。
        if !before.is_file() || before.len() > MAX_KEY_BYTES {
            return None;
        }
        // 项目里的钥匙 agent 能替换,包括换成指向用户另一把私钥的硬链接(路径不变)。
        // 项目外的不查:用户正常轮换钥匙也会换 inode。
        if !self.outside_project && (before.dev(), before.ino()) != self.identity {
            return None;
        }
        // 检查之后仍可能被换掉:不跟随符号链接、不在 FIFO 上阻塞,并核对打开的正是它。
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let opened = file.metadata().ok()?;
        if !opened.is_file() || (opened.dev(), opened.ino()) != (before.dev(), before.ino()) {
            return None;
        }
        let mut secret = String::new();
        let read = file
            .take(MAX_KEY_BYTES + 1)
            .read_to_string(&mut secret)
            .ok()?;
        (read as u64 <= MAX_KEY_BYTES).then_some(secret)
    }
}

/// 私钥加载失败。
#[derive(Debug)]
pub(super) enum KeyLoadError {
    /// 文件已不是当初解析到的那个,或不是可接受的私钥文件。
    Changed,
    Ssh(SshError),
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
    use std::time::Duration;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    fn resolve(path: &Path, root: &Path) -> ResolvedKey {
        let key_path = path.to_str().unwrap().to_string();
        ResolvedKey::of(&AuthMethod::PrivateKey { key_path }, root).expect("resolved")
    }

    /// 在另一个线程里加载;卡住时让测试失败而不是挂起。
    fn load_soon(key: ResolvedKey) -> Result<Box<PrivateKey>, KeyLoadError> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(key.load(None)));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("loading a key must not block")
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

    #[test]
    fn a_regular_key_file_loads() {
        let (_dir, root) = canonical_tempdir();
        let path = root.join("k");
        let key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
        let pem = key
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap();
        std::fs::write(&path, pem.as_bytes()).unwrap();
        let loaded = load_soon(resolve(&path, &root)).unwrap();
        assert_eq!(loaded.public_key(), key.public_key());

        std::fs::write(&path, "not a key").unwrap();
        assert!(matches!(
            load_soon(resolve(&path, &root)),
            Err(KeyLoadError::Ssh(SshError::AuthFailed))
        ));
    }

    #[test]
    fn non_regular_key_files_are_refused_without_blocking() {
        let (_dir, root) = canonical_tempdir();
        let fifo = root.join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let huge = root.join("huge");
        std::fs::write(&huge, vec![b'x'; MAX_KEY_BYTES as usize + 1]).unwrap();
        for path in [&fifo, &huge, &root] {
            assert!(
                matches!(load_soon(resolve(path, &root)), Err(KeyLoadError::Changed)),
                "{path:?}"
            );
        }
    }

    #[test]
    fn an_in_project_key_swapped_for_another_file_is_refused() {
        let (_dir, root) = canonical_tempdir();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let (path, secret) = (project.join("k"), root.join("secret"));
        std::fs::write(&secret, "secret").unwrap();
        let swaps: [fn(&Path, &Path); 2] = [
            |secret, path| std::os::unix::fs::symlink(secret, path).unwrap(),
            |secret, path| std::fs::hard_link(secret, path).unwrap(),
        ];
        for swap in swaps {
            let _ = std::fs::remove_file(&path);
            std::fs::write(&path, "k").unwrap();
            let key = resolve(&path, &project);
            assert_eq!(key.read().as_deref(), Some("k"));
            std::fs::remove_file(&path).unwrap();
            swap(&secret, &path);
            assert_eq!(key.read(), None);
        }
    }
}
