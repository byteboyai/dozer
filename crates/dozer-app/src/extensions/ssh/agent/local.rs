//! 上传与下载在本机这一端的文件:只在项目目录内打开,从不跟随符号链接,从不覆盖。
//!
//! `lookup` 里的检查针对路径,给审批前用;路径在检查之后可能被换掉,所以真正打开时先
//! 拿到上级目录的句柄,核对**这个句柄**在项目内,此后只相对它操作。

use std::ffi::{CStr, CString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dozer_panel_ssh::SFTP_TRANSFER_MAX_BYTES;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::lookup::{
    LOCAL_CHANGED, LOCAL_TARGET_EXISTS, check_local_destination, check_local_path, is_trust_dir,
};
use crate::extensions::ssh::key_file::contains;

/// 下载时的临时文件名前缀。
const TEMP_PREFIX: &str = ".dozer-tmp-";

const SOURCE_UNREADABLE: &str = "本地文件无法读取,或不是普通文件";
const TARGET_UNAVAILABLE: &str = "无法在本地目标目录里新建文件";
/// 目标所在的卷不能给文件加第二个名字(exFAT、FAT32、部分网络盘),而下载靠它保证
/// 不覆盖已有文件。
const LINK_UNSUPPORTED: &str = "目标所在的卷不支持硬链接(如 exFAT、FAT32、部分网络盘),无法保证不覆盖已有文件;请把下载目标改到项目里别的目录,或换一个文件系统";
const WRITE_FAILED: &str = "写入本地文件失败(空间不足或没有权限)";

/// agent 的本地文件只能在哪里:项目根以内,信任文件所在目录除外。默认值不允许任何文件。
#[derive(Debug, Clone, Default)]
pub(crate) struct LocalScope {
    pub(in crate::extensions::ssh) project_root: PathBuf,
    pub(in crate::extensions::ssh) trust_file: PathBuf,
}

/// (设备号, inode)。
type Identity = (u64, u64);

/// 上传的来源,已解析成一个确定的文件。agent 给的路径字符串到此为止:之后只认这里的
/// 规范化路径与 inode,否则等待审批期间把名字换个指向,传走的就不是用户看到的文件。
///
/// 剩余风险:同一个 inode 的内容仍可能被原地改写,这里不防。
#[derive(Clone)]
pub(crate) struct ResolvedSource {
    root: PathBuf,
    path: PathBuf,
    identity: Identity,
    /// 展示用;在项目根下时是相对路径。
    pub(super) shown: String,
    pub(super) size: u64,
}

/// 下载的目标,已解析成一个确定的目录加一个还不存在的文件名;理由同 [`ResolvedSource`]。
#[derive(Clone)]
pub(crate) struct ResolvedDestination {
    root: PathBuf,
    trust_file: PathBuf,
    parent: PathBuf,
    parent_identity: Identity,
    name: CString,
    pub(super) shown: String,
}

/// 本地路径检查最多等多久。项目放在卡死的网络盘上时,文件系统调用会一直不返回;
/// 检查跑在界面线程上(门禁是同步的),不能让它拖住界面。
const LOCAL_CHECK_BUDGET: Duration = Duration::from_secs(2);

pub(crate) const LOCAL_CHECK_TIMEOUT: &str =
    "本地路径检查超时(项目所在的磁盘没有及时响应),没有执行";

/// 在专门的线程上跑一次本地文件系统检查,超过 `budget` 就放弃等待。卡住的线程留在
/// 内核里,不影响界面;每次检查只占一个线程,所以不会越积越多地阻塞别的请求。
fn within<T: Send + 'static>(
    budget: Duration,
    check: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("ssh-local-check".into())
        .spawn(move || {
            let _ = tx.send(check());
        });
    if spawned.is_err() {
        return Err(LOCAL_CHECK_TIMEOUT.to_string());
    }
    rx.recv_timeout(budget)
        .unwrap_or_else(|_| Err(LOCAL_CHECK_TIMEOUT.to_string()))
}

impl LocalScope {
    /// 上传的来源:项目内已存在、大小在上限以内、没有其它硬链接的普通文件。
    pub(super) fn resolve_source(&self, requested: &Path) -> Result<ResolvedSource, String> {
        let (scope, requested) = (self.clone(), requested.to_path_buf());
        within(LOCAL_CHECK_BUDGET, move || {
            scope.resolve_source_now(&requested)
        })
    }

    fn resolve_source_now(&self, requested: &Path) -> Result<ResolvedSource, String> {
        let path = check_local_path(&self.project_root, requested)?;
        // lstat:规范化之后才换成符号链接的,在这里就不是普通文件。
        let metadata = path.symlink_metadata().map_err(|_| SOURCE_UNREADABLE)?;
        check_source(&metadata)?;
        Ok(ResolvedSource {
            root: self.project_root.clone(),
            shown: self.shown(&path),
            identity: identity(&metadata),
            size: metadata.len(),
            path,
        })
    }

    /// 下载的目标:项目内还不存在的文件。
    pub(in crate::extensions::ssh) fn resolve_destination(
        &self,
        requested: &Path,
    ) -> Result<ResolvedDestination, String> {
        let (scope, requested) = (self.clone(), requested.to_path_buf());
        within(LOCAL_CHECK_BUDGET, move || {
            scope.resolve_destination_now(&requested)
        })
    }

    fn resolve_destination_now(&self, requested: &Path) -> Result<ResolvedDestination, String> {
        let path = check_local_destination(&self.project_root, &self.trust_file, requested)?;
        let (parent, name) = split(&path).ok_or(TARGET_UNAVAILABLE)?;
        let metadata = parent.symlink_metadata().map_err(|_| TARGET_UNAVAILABLE)?;
        if !metadata.is_dir() {
            return Err(TARGET_UNAVAILABLE.to_string());
        }
        Ok(ResolvedDestination {
            root: self.project_root.clone(),
            trust_file: self.trust_file.clone(),
            parent: parent.to_path_buf(),
            parent_identity: identity(&metadata),
            name,
            shown: self.shown(&path),
        })
    }

    fn shown(&self, path: &Path) -> String {
        let root = self.project_root.canonicalize().ok();
        let relative = root.and_then(|root| path.strip_prefix(root).ok());
        relative.unwrap_or(path).to_string_lossy().into_owned()
    }
}

impl ResolvedSource {
    /// 供审批绑定比较;路径只以摘要出现,不进消息与日志。
    pub(super) fn binding(&self) -> String {
        let path = digest(self.path.as_os_str().as_bytes());
        serde_json::json!(["source", path, self.identity]).to_string()
    }

    /// 打开的必须正是解析到的那个文件,核对之前不读任何内容。会阻塞。
    pub(super) fn open(&self) -> Result<File, String> {
        let (dir, name) = split(&self.path).ok_or(SOURCE_UNREADABLE)?;
        let file = ProjectDir::open(&self.root, dir)
            .and_then(|dir| dir.open_at(&name, libc::O_RDONLY))
            .map_err(|error| reopen_failed(error, SOURCE_UNREADABLE))?;
        let metadata = file.metadata().map_err(|_| SOURCE_UNREADABLE)?;
        if identity(&metadata) != self.identity {
            return Err(LOCAL_CHANGED.to_string());
        }
        check_source(&metadata)?;
        Ok(file)
    }
}

impl ResolvedDestination {
    /// 同 [`ResolvedSource::binding`]。
    pub(super) fn binding(&self) -> String {
        let parent = digest(self.parent.as_os_str().as_bytes());
        let name = digest(self.name.as_bytes());
        serde_json::json!(["destination", parent, self.parent_identity, name]).to_string()
    }

    /// 打开的必须正是解析到的那个目录;还没有创建任何文件。会阻塞。
    pub(in crate::extensions::ssh) fn open(self) -> Result<Destination, String> {
        let unavailable = |error| reopen_failed(error, TARGET_UNAVAILABLE);
        let dir = ProjectDir::open(&self.root, &self.parent).map_err(unavailable)?;
        let metadata = dir.0.metadata().map_err(unavailable)?;
        if identity(&metadata) != self.parent_identity {
            return Err(LOCAL_CHANGED.to_string());
        }
        if is_trust_dir(&self.trust_file, &path_of(&dir.0).map_err(unavailable)?) {
            return Err(TARGET_UNAVAILABLE.to_string());
        }
        let name = self.name;
        Ok(Destination { dir, name })
    }
}

fn identity(metadata: &Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 解析时还在的东西现在打不开:没有权限就照实说,其余都是被换掉了。
fn reopen_failed(error: io::Error, denied: &str) -> String {
    let denied = (error.kind() == io::ErrorKind::PermissionDenied).then_some(denied);
    denied.unwrap_or(LOCAL_CHANGED).to_string()
}

/// 有多个硬链接的文件不传:它可能是项目外或不该外传的文件换了个名字,而路径看不出来。
fn check_source(metadata: &Metadata) -> Result<(), String> {
    if !metadata.is_file() {
        return Err(SOURCE_UNREADABLE.to_string());
    }
    if metadata.nlink() > 1 {
        return Err("本地文件有多个硬链接,不能直接上传;请先复制一份,再上传副本".to_string());
    }
    check_size(metadata.len())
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
        let mut partial = PartialFile {
            target: self,
            temp,
            file: tokio::fs::File::from_std(file),
            temp_exists: true,
        };
        // 传输之前先确认能把它放到位,免得传完整个文件才发现不行。
        if let Err(error) = partial.probe_link() {
            return Err(partial.discard(link_failure(&error).to_string()));
        }
        Ok(partial)
    }
}

/// 加硬链接失败的原因:卷不支持的单独说明,其余照旧。
fn link_failure(error: &io::Error) -> &'static str {
    let unsupported = matches!(
        error.raw_os_error(),
        Some(code) if code == libc::ENOTSUP || code == libc::EPERM || code == libc::EMLINK
    );
    if unsupported {
        LINK_UNSUPPORTED
    } else {
        "无法把下载的内容放到本地目标位置"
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

    /// 试着给临时文件加一个探测用的名字再删掉,验证这个卷支持放置所需的硬链接。
    fn probe_link(&mut self) -> io::Result<()> {
        let probe = CString::new(format!(
            "{TEMP_PREFIX}probe-{}",
            uuid::Uuid::new_v4().simple()
        ))
        .expect("名字里没有 NUL");
        self.target.dir.link(&self.temp, &probe)?;
        self.target.dir.unlink(&probe)
    }

    /// 以目标名字出现。用硬链接而不是改名:目标名已被占用(包括符号链接)时系统调用直接
    /// 失败,没有「检查之后、改名之前」的空隙。
    pub(in crate::extensions::ssh) fn place(mut self) -> Result<(), String> {
        if let Err(error) = self.target.dir.link(&self.temp, &self.target.name) {
            let message = if error.kind() == io::ErrorKind::AlreadyExists {
                LOCAL_TARGET_EXISTS
            } else {
                link_failure(&error)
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
    #[test]
    fn a_hung_local_check_gives_up_instead_of_blocking() {
        let started = std::time::Instant::now();
        let result: Result<(), String> = within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(5));
            Ok(())
        });
        assert_eq!(result.unwrap_err(), LOCAL_CHECK_TIMEOUT);
        assert!(started.elapsed() < Duration::from_secs(2));
        // 正常的检查照常返回结果与错误。
        assert_eq!(within(Duration::from_secs(5), || Ok(7)), Ok(7));
        assert_eq!(
            within(Duration::from_secs(5), || Err::<(), _>("no".to_string())),
            Err("no".to_string())
        );
    }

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

        fn scope(&self) -> LocalScope {
            LocalScope {
                project_root: self.base.join("proj"),
                trust_file: self.base.join("state/trust.json"),
            }
        }

        fn source(&self, path: &str) -> Result<ResolvedSource, String> {
            self.scope().resolve_source(Path::new(path))
        }

        fn destination(&self, path: &str) -> ResolvedDestination {
            self.scope().resolve_destination(Path::new(path)).unwrap()
        }

        fn names(&self, dir: &str) -> Vec<String> {
            let entries = std::fs::read_dir(self.base.join(dir)).unwrap();
            let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        }
    }

    async fn partial(target: ResolvedDestination, content: &[u8]) -> PartialFile {
        let mut partial = target.open().unwrap().create().unwrap();
        partial.write(content).await.unwrap();
        partial.sync().await.unwrap();
        partial
    }

    #[test]
    fn a_volume_without_hard_links_is_named_as_the_cause() {
        for code in [libc::ENOTSUP, libc::EPERM, libc::EMLINK] {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(link_failure(&error), LINK_UNSUPPORTED, "{code}");
        }
        let other = io::Error::from_raw_os_error(libc::EIO);
        assert!(!link_failure(&other).contains("硬链接"));
    }

    #[tokio::test]
    async fn the_link_probe_leaves_nothing_behind() {
        let f = Fixture::new();
        let partial = partial(f.destination("sub/new"), b"data").await;
        let names = f.names("proj/sub");
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(!names[0].contains("probe"), "{names:?}");
        drop(partial);
        assert!(f.names("proj/sub").is_empty());
    }

    #[tokio::test]
    async fn a_download_appears_under_its_name_only_when_placed() {
        let f = Fixture::new();
        let partial = partial(f.destination("sub/new"), b"data").await;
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
        drop(partial(f.destination("sub/new"), b"data").await);
        let discarded = partial(f.destination("sub/new"), b"data").await;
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
            let partial = partial(f.destination("sub/new"), b"data").await;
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
        let target = f.destination("sub/new");
        let partial = partial(target.clone(), b"data").await;
        let sub = f.base.join("proj/sub");
        std::fs::rename(&sub, f.base.join("proj/moved")).unwrap();
        symlink(f.base.join("outside"), &sub).unwrap();
        partial.place().unwrap();
        assert!(f.names("outside").is_empty());
        assert_eq!(f.names("proj/moved"), ["new"]);
        // 打开之前就换掉的:拒绝。
        assert_eq!(target.open().err().as_deref(), Some(LOCAL_CHANGED));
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
            let source = f.source(path).unwrap();
            assert_eq!((source.shown.as_str(), source.size), ("a", 4));
            source.open().unwrap().read_to_string(&mut text).unwrap();
            assert_eq!(text, "data");
        }
        for path in ["out", "../outside/secret", "sub", "missing"] {
            assert!(f.source(path).is_err(), "{path}");
        }
    }

    #[test]
    fn a_source_may_be_exactly_as_large_as_the_cap() {
        let f = Fixture::new();
        let file = File::create(f.base.join("proj/big")).unwrap();
        file.set_len(SFTP_TRANSFER_MAX_BYTES).unwrap();
        let source = f.source("big").unwrap();
        assert!(source.open().is_ok());
        file.set_len(SFTP_TRANSFER_MAX_BYTES + 1).unwrap();
        assert!(f.source("big").is_err());
        assert!(source.open().is_err());
    }

    #[test]
    fn the_default_scope_allows_nothing() {
        let f = Fixture::new();
        std::fs::write(f.base.join("proj/a"), "x").unwrap();
        for path in [f.base.join("proj/a"), f.base.join("proj/new"), "a".into()] {
            assert!(LocalScope::default().resolve_source(&path).is_err());
            assert!(LocalScope::default().resolve_destination(&path).is_err());
        }
    }
}
