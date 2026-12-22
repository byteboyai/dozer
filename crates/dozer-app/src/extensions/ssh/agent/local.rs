//! 上传与下载在本机这一端的文件:只在项目目录内打开,从不跟随符号链接,从不覆盖。
//!
//! `lookup` 里的检查针对路径,给审批前用;路径在检查之后可能被换掉,所以真正打开时先
//! 拿到上级目录的句柄,核对**这个句柄**在项目内,此后只相对它操作。

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dozer_panel_ssh::SFTP_TRANSFER_MAX_BYTES;
use tokio::io::AsyncWriteExt;

use super::lookup::{LOCAL_TARGET_EXISTS, check_local_destination, check_local_path, is_trust_dir};
use crate::extensions::ssh::key_file::contains;

/// 下载时的临时文件名前缀。
const TEMP_PREFIX: &str = ".dozer-tmp-";

const SOURCE_UNREADABLE: &str = "本地文件无法读取,或不是普通文件";
const TARGET_UNAVAILABLE: &str = "无法在本地目标目录里新建文件";
const WRITE_FAILED: &str = "写入本地文件失败(空间不足或没有权限)";

/// agent 的本地文件只能在哪里:项目根以内,信任文件所在目录除外。默认值不允许任何文件。
#[derive(Debug, Clone, Default)]
pub(crate) struct LocalScope {
    pub(in crate::extensions::ssh) project_root: PathBuf,
    pub(in crate::extensions::ssh) trust_file: PathBuf,
}

/// 请求里的一个 `local_path`,连同它的活动范围。
#[derive(Clone)]
pub(crate) struct LocalFile {
    pub(in crate::extensions::ssh) scope: LocalScope,
    pub(in crate::extensions::ssh) path: PathBuf,
}

/// 检查通过后用于展示的本地文件。
pub(super) struct LocalView {
    /// 解析后的路径;在项目根下时是相对路径。
    pub(super) path: String,
    /// 还不存在的下载目标没有大小。
    pub(super) size: Option<u64>,
}

impl LocalFile {
    /// 上传的来源:项目内已存在、大小在上限以内的普通文件。
    pub(super) fn check_source(&self) -> Result<LocalView, String> {
        let path = check_local_path(&self.scope.project_root, &self.path)?;
        let size = path.metadata().map_err(|_| SOURCE_UNREADABLE)?.len();
        check_size(size)?;
        Ok(self.view(&path, Some(size)))
    }

    /// 下载的目标:项目内还不存在的文件。
    pub(super) fn check_destination(&self) -> Result<LocalView, String> {
        self.destination().map(|path| self.view(&path, None))
    }

    fn destination(&self) -> Result<PathBuf, String> {
        let LocalScope {
            project_root,
            trust_file,
        } = &self.scope;
        check_local_destination(project_root, trust_file, &self.path)
    }

    fn view(&self, path: &Path, size: Option<u64>) -> LocalView {
        let root = self.scope.project_root.canonicalize().ok();
        let relative = root.and_then(|root| path.strip_prefix(root).ok());
        let path = relative.unwrap_or(path).to_string_lossy().into_owned();
        LocalView { path, size }
    }

    /// 重新检查并打开上传的来源。会阻塞。
    pub(super) fn open_source(&self) -> Result<File, String> {
        let path = check_local_path(&self.scope.project_root, &self.path)?;
        let (dir, name) = split(&path).ok_or(SOURCE_UNREADABLE)?;
        let opened = ProjectDir::open(&self.scope.project_root, dir)
            .and_then(|dir| dir.open_at(&name, libc::O_RDONLY))
            .and_then(|file| file.metadata().map(|metadata| (file, metadata)));
        let (file, metadata) = opened.map_err(|_| SOURCE_UNREADABLE)?;
        if !metadata.is_file() {
            return Err(SOURCE_UNREADABLE.to_string());
        }
        check_size(metadata.len())?;
        Ok(file)
    }

    /// 重新检查下载的目标并打开它的上级目录;还没有创建任何文件。会阻塞。
    pub(in crate::extensions::ssh) fn open_destination(&self) -> Result<Destination, String> {
        let path = self.destination()?;
        let (dir, name) = split(&path).ok_or(TARGET_UNAVAILABLE)?;
        let dir = ProjectDir::open(&self.scope.project_root, dir)
            .ok()
            .filter(|dir| {
                path_of(&dir.0).is_ok_and(|path| !is_trust_dir(&self.scope.trust_file, &path))
            })
            .ok_or(TARGET_UNAVAILABLE)?;
        Ok(Destination { dir, name })
    }
}

fn check_size(size: u64) -> Result<(), String> {
    if size > SFTP_TRANSFER_MAX_BYTES {
        return Err(format!(
            "本地文件太大:一次最多传 {SFTP_TRANSFER_MAX_BYTES} 字节"
        ));
    }
    Ok(())
}

/// 一个还不存在的下载目标。
pub(in crate::extensions::ssh) struct Destination {
    dir: ProjectDir,
    name: CString,
}

impl Destination {
    /// 在目标目录里独占创建一个名字猜不到、权限 0600 的临时文件。
    pub(in crate::extensions::ssh) fn create(self) -> Result<PartialFile, String> {
        let temp = CString::new(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4().simple()))
            .expect("名字里没有 NUL");
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let file = self
            .dir
            .open_at(&temp, flags)
            .map_err(|_| TARGET_UNAVAILABLE)?;
        Ok(PartialFile {
            target: self,
            temp,
            file: tokio::fs::File::from_std(file),
            temp_exists: true,
        })
    }
}

/// 正在接收内容的临时文件。没有走到 [`Self::place`] 就被丢弃时会被删掉。
pub(in crate::extensions::ssh) struct PartialFile {
    target: Destination,
    temp: CString,
    file: tokio::fs::File,
    /// 临时文件名还在。
    temp_exists: bool,
}

impl PartialFile {
    pub(in crate::extensions::ssh) async fn write(&mut self, data: &[u8]) -> Result<(), String> {
        self.file
            .write_all(data)
            .await
            .map_err(|_| WRITE_FAILED.into())
    }

    /// 等内容全部落盘。
    pub(in crate::extensions::ssh) async fn sync(&mut self) -> Result<(), String> {
        let synced = async {
            self.file.flush().await?;
            self.file.sync_all().await
        };
        synced.await.map_err(|_| WRITE_FAILED.into())
    }

    /// 以目标名字出现。用硬链接而不是改名:目标名已被占用(包括符号链接)时系统调用直接
    /// 失败,没有「检查之后、改名之前」的空隙。
    pub(in crate::extensions::ssh) fn place(mut self) -> Result<(), String> {
        if let Err(error) = self.target.dir.link(&self.temp, &self.target.name) {
            let message = if error.kind() == io::ErrorKind::AlreadyExists {
                LOCAL_TARGET_EXISTS
            } else {
                "无法把下载的内容放到本地目标位置"
            };
            return Err(self.discard(message.to_string()));
        }
        self.remove_temp().map_err(|_| {
            format!("文件已下载到目标位置,但没能删除名字以 {TEMP_PREFIX} 开头的临时文件")
        })
    }

    /// 放弃并删掉临时文件;删不掉就在 `message` 里说明。
    pub(in crate::extensions::ssh) fn discard(mut self, message: String) -> String {
        match self.remove_temp() {
            Ok(()) => message,
            Err(_) => format!("{message};本地可能留下了名字以 {TEMP_PREFIX} 开头的临时文件"),
        }
    }

    fn remove_temp(&mut self) -> io::Result<()> {
        self.target.dir.unlink(&self.temp)?;
        self.temp_exists = false;
        Ok(())
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if self.temp_exists {
            let _ = self.remove_temp();
        }
    }
}

/// 已核对在项目内的目录句柄。之后按句柄操作,目录路径上的任何一级再被换成符号链接也
/// 不影响。
struct ProjectDir(File);

impl ProjectDir {
    fn open(root: &Path, dir: &Path) -> io::Result<Self> {
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        if !contains(root, &path_of(&opened)?)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(opened))
    }

    /// 相对这个目录打开;不跟随符号链接,也不在 FIFO 上阻塞。
    fn open_at(&self, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: 句柄与以 NUL 结尾的名字在调用期间有效;带 `O_CREAT` 时需要的权限参数
        // 总是给出(不创建时被忽略)。
        let fd = unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, 0o600) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` 刚打开,没有别的所有者。
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// 给 `from` 加一个名字 `to`;`to` 已存在时失败,两边都不跟随符号链接。
    fn link(&self, from: &CStr, to: &CStr) -> io::Result<()> {
        let dir = self.0.as_raw_fd();
        // SAFETY: 句柄与两个以 NUL 结尾的名字在调用期间有效。
        check(unsafe { libc::linkat(dir, from.as_ptr(), dir, to.as_ptr(), 0) })
    }

    fn unlink(&self, name: &CStr) -> io::Result<()> {
        // SAFETY: 句柄与以 NUL 结尾的名字在调用期间有效。
        let removed = check(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) });
        match removed {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

fn check(status: libc::c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 打开的目录现在的真实路径,由内核给出,不含符号链接。
#[cfg(target_os = "macos")]
fn path_of(dir: &File) -> io::Result<PathBuf> {
    let mut buffer = [0u8; libc::PATH_MAX as usize];
    // SAFETY: `F_GETPATH` 最多写入 `PATH_MAX` 字节(含结尾的 NUL)。
    let status = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) };
    if status == -1 {
        return Err(io::Error::last_os_error());
    }
    let path = CStr::from_bytes_until_nul(&buffer).map_err(io::Error::other)?;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

#[cfg(not(target_os = "macos"))]
fn path_of(dir: &File) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

/// 已规范化的 `path` 拆成上级目录与文件名。
fn split(path: &Path) -> Option<(&Path, CString)> {
    let name = CString::new(path.file_name()?.as_bytes()).ok()?;
    Some((path.parent()?, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture {
        /// 含 `proj`(项目)、`outside` 与 `state`。
        base: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().canonicalize().unwrap();
            for name in ["proj/sub", "outside", "state"] {
                std::fs::create_dir_all(base.join(name)).unwrap();
            }
            Self { base, _dir: dir }
        }

        fn local(&self, path: &str) -> LocalFile {
            LocalFile {
                scope: LocalScope {
                    project_root: self.base.join("proj"),
                    trust_file: self.base.join("state/trust.json"),
                },
                path: path.into(),
            }
        }

        fn names(&self, dir: &str) -> Vec<String> {
            let entries = std::fs::read_dir(self.base.join(dir)).unwrap();
            let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        }
    }

    async fn partial(local: &LocalFile, content: &[u8]) -> PartialFile {
        let mut partial = local.open_destination().unwrap().create().unwrap();
        partial.write(content).await.unwrap();
        partial.sync().await.unwrap();
        partial
    }

    #[tokio::test]
    async fn a_download_appears_under_its_name_only_when_placed() {
        let f = Fixture::new();
        let partial = partial(&f.local("sub/new"), b"data").await;
        let temp = f.names("proj/sub");
        assert_eq!(temp.len(), 1);
        assert!(temp[0].starts_with(TEMP_PREFIX), "{temp:?}");
        partial.place().unwrap();
        assert_eq!(f.names("proj/sub"), ["new"]);
        let new = f.base.join("proj/sub/new");
        assert_eq!(std::fs::read(&new).unwrap(), b"data");
        let mode = new.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
    }

    #[tokio::test]
    async fn an_abandoned_download_removes_its_temporary_file() {
        let f = Fixture::new();
        drop(partial(&f.local("sub/new"), b"data").await);
        let discarded = partial(&f.local("sub/new"), b"data").await;
        assert_eq!(discarded.discard("失败".into()), "失败");
        assert!(f.names("proj/sub").is_empty());
    }

    /// 目标在传输途中冒出来:不覆盖文件,也不穿过符号链接写到别处。
    #[tokio::test]
    async fn placing_never_replaces_or_follows_something_created_meanwhile() {
        let f = Fixture::new();
        let (new, secret) = (f.base.join("proj/sub/new"), f.base.join("outside/secret"));
        let absent = f.base.join("outside/absent");
        std::fs::write(&secret, "keep").unwrap();
        let appear: [&dyn Fn(); 4] = [
            &|| std::fs::write(&new, "keep").unwrap(),
            &|| symlink(&secret, &new).unwrap(),
            &|| symlink(&absent, &new).unwrap(),
            &|| std::fs::create_dir(&new).unwrap(),
        ];
        for appear in appear {
            let partial = partial(&f.local("sub/new"), b"data").await;
            appear();
            assert_eq!(partial.place().unwrap_err(), LOCAL_TARGET_EXISTS);
            assert_eq!(f.names("proj/sub"), ["new"]);
            assert_eq!(std::fs::read(&secret).unwrap(), b"keep");
            assert!(!absent.exists());
            let _ = std::fs::remove_file(&new);
        }
    }

    /// 目录在打开之后被换成指向项目外的符号链接:仍写进原来的目录。
    #[tokio::test]
    async fn swapping_the_directory_does_not_redirect_a_download() {
        let f = Fixture::new();
        let local = f.local("sub/new");
        let partial = partial(&local, b"data").await;
        let sub = f.base.join("proj/sub");
        std::fs::rename(&sub, f.base.join("proj/moved")).unwrap();
        symlink(f.base.join("outside"), &sub).unwrap();
        partial.place().unwrap();
        assert!(f.names("outside").is_empty());
        assert_eq!(f.names("proj/moved"), ["new"]);
        // 打开之前就换掉的:重新检查时拒绝。
        assert!(local.open_destination().is_err());
    }

    #[test]
    fn a_directory_reached_through_a_link_out_of_the_project_is_refused() {
        let f = Fixture::new();
        let (root, link) = (f.base.join("proj"), f.base.join("proj/link"));
        symlink(&f.base, &link).unwrap();
        assert!(ProjectDir::open(&root, &root.join("sub")).is_ok());
        for dir in [link.join("outside"), link.clone(), f.base.join("missing")] {
            assert!(ProjectDir::open(&root, &dir).is_err(), "{dir:?}");
        }
    }

    #[test]
    fn a_source_is_read_only_from_inside_the_project() {
        let f = Fixture::new();
        std::fs::write(f.base.join("proj/a"), "data").unwrap();
        std::fs::write(f.base.join("outside/secret"), "s").unwrap();
        symlink(f.base.join("proj/a"), f.base.join("proj/inner")).unwrap();
        symlink(f.base.join("outside/secret"), f.base.join("proj/out")).unwrap();
        for path in ["a", "inner"] {
            let mut text = String::new();
            let mut source = f.local(path).open_source().unwrap();
            source.read_to_string(&mut text).unwrap();
            assert_eq!(text, "data");
            let view = f.local(path).check_source().unwrap();
            assert_eq!((view.path.as_str(), view.size), ("a", Some(4)));
        }
        for path in ["out", "../outside/secret", "sub", "missing"] {
            assert!(f.local(path).open_source().is_err(), "{path}");
        }
    }

    #[test]
    fn a_source_may_be_exactly_as_large_as_the_cap() {
        let f = Fixture::new();
        let file = File::create(f.base.join("proj/big")).unwrap();
        file.set_len(SFTP_TRANSFER_MAX_BYTES).unwrap();
        assert!(f.local("big").check_source().is_ok());
        assert!(f.local("big").open_source().is_ok());
        file.set_len(SFTP_TRANSFER_MAX_BYTES + 1).unwrap();
        assert!(f.local("big").check_source().is_err());
        assert!(f.local("big").open_source().is_err());
    }

    #[test]
    fn the_default_scope_allows_nothing() {
        let f = Fixture::new();
        std::fs::write(f.base.join("proj/a"), "x").unwrap();
        for path in [f.base.join("proj/a"), f.base.join("proj/new"), "a".into()] {
            let local = LocalFile {
                scope: LocalScope::default(),
                path,
            };
            assert!(local.check_source().is_err());
            assert!(local.check_destination().is_err());
        }
    }
}
