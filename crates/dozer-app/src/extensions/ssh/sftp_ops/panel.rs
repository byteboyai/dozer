//! 面板里用户手动发起的上传与下载:可传整个目录、流式搬运,同名目标要先经用户确认
//! (`overwrite`),确认后也是先写临时文件再改名,中途失败时原文件不变。
//!
//! 与 agent 的传输([`super::transfer`])不同:不限大小与总时长,靠关页签取消。

use std::future::Future;
use std::path::Path;

use tokio::sync::watch;

use super::*;

/// 目录最多嵌套多少层;挡住软链接绕成的环。
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// `skipped`:目录里没有传的条目数(指向目录的软链接、设备与 FIFO 等)。
    Done { skipped: usize },
    /// 目标位置已有这个名字,什么都没写;用户确认后带 `overwrite` 重来。
    Conflict { name: String },
}

/// 一次传输失败的原因;界面按它给本地化文案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::extensions::ssh) enum TransferError {
    /// 名字不能当作单个文件名用(含 `/`、是 `..`,或本地名字不是 UTF-8)。
    UnsafeName(String),
    /// 目标已存在且类型对不上,或在确认之外冒了出来。
    Exists(String),
    TooDeep,
    Cancelled,
    /// 改写已有文件时保不住原来的权限或属主。
    KeepOwnership,
    Local(String),
    Remote(String),
}

fn local(error: std::io::Error) -> TransferError {
    TransferError::Local(error.to_string())
}

fn remote(error: SftpError) -> TransferError {
    TransferError::Remote(error.to_string())
}

fn safe_name(name: &str) -> Result<(), TransferError> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(TransferError::UnsafeName(name.to_string()));
    }
    Ok(())
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

fn local_name(path: &Path) -> Result<&str, TransferError> {
    let lossy = || TransferError::UnsafeName(path.to_string_lossy().into_owned());
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(lossy)?;
    safe_name(name)?;
    Ok(name)
}

fn check_cancelled(cancel: &watch::Receiver<()>) -> Result<(), TransferError> {
    cancel
        .has_changed()
        .map(|_| ())
        .map_err(|_| TransferError::Cancelled)
}

/// 做 `work`,期间发送端丢弃就放弃它。
async fn cancellable<T>(
    cancel: &mut watch::Receiver<()>,
    work: impl Future<Output = Result<T, TransferError>>,
) -> Result<T, TransferError> {
    tokio::select! {
        biased;
        _ = cancel.changed() => Err(TransferError::Cancelled),
        result = work => result,
    }
}

/// 远端这个路径现在是什么(不跟随软链接);不存在是 `None`。
async fn remote_entry(sftp: &SftpSession, path: &str) -> Result<Option<Metadata>, TransferError> {
    match sftp.symlink_metadata(path).await {
        Ok(found) => Ok(Some(found)),
        Err(error) if has_status(&error, StatusCode::NoSuchFile) => Ok(None),
        Err(error) => Err(remote(error)),
    }
}

/// 把本地文件或目录传到 `remote_dir` 下。`cancel` 的发送端丢弃即中止。
pub(in crate::extensions::ssh) async fn upload_path<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &SftpSession,
    local_path: &Path,
    remote_dir: &str,
    overwrite: bool,
    cancel: &mut watch::Receiver<()>,
) -> Result<Outcome, TransferError> {
    let name = local_name(local_path)?;
    let target = join(remote_dir, name);
    // 选中的是软链接时按它指向的东西传。
    let found = std::fs::metadata(local_path).map_err(local)?;
    if !overwrite && remote_entry(sftp, &target).await?.is_some() {
        return Ok(Outcome::Conflict {
            name: name.to_string(),
        });
    }
    let mut upload = Upload {
        handle,
        sftp,
        overwrite,
        cancel,
        skipped: 0,
    };
    if found.is_dir() {
        upload.directory(local_path, &target, 0).await?;
    } else if found.is_file() {
        upload.file(local_path, &target).await?;
    } else {
        upload.skipped += 1;
    }
    Ok(Outcome::Done {
        skipped: upload.skipped,
    })
}

struct Upload<'a, H: russh::client::Handler> {
    handle: &'a russh::client::Handle<H>,
    sftp: &'a SftpSession,
    overwrite: bool,
    cancel: &'a mut watch::Receiver<()>,
    skipped: usize,
}

impl<H: russh::client::Handler> Upload<'_, H> {
    async fn directory(
        &mut self,
        source: &Path,
        target: &str,
        depth: usize,
    ) -> Result<(), TransferError> {
        if depth >= MAX_DEPTH {
            return Err(TransferError::TooDeep);
        }
        match remote_entry(self.sftp, target).await? {
            None => self.sftp.create_dir(target).await.map_err(remote)?,
            Some(_) => {
                let followed = self.sftp.metadata(target).await.map_err(remote)?;
                if followed.file_type() != FileType::Dir {
                    return Err(TransferError::Exists(target.to_string()));
                }
            }
        }
        for entry in std::fs::read_dir(source).map_err(local)? {
            check_cancelled(self.cancel)?;
            let path = entry.map_err(local)?.path();
            let target = join(target, local_name(&path)?);
            let own = path.symlink_metadata().map_err(local)?;
            if own.is_dir() {
                Box::pin(self.directory(&path, &target, depth + 1)).await?;
            } else if path.is_file() {
                self.file(&path, &target).await?;
            } else {
                // 指向目录的软链接(可能绕成环)、断链、FIFO 等。
                self.skipped += 1;
            }
        }
        Ok(())
    }

    /// 先写同目录的临时文件,全部确认写入后再改名到位。
    async fn file(&mut self, source: &Path, target: &str) -> Result<(), TransferError> {
        let mut target = target.to_string();
        let original = match remote_entry(self.sftp, &target).await? {
            None => None,
            Some(_) if !self.overwrite => return Err(TransferError::Exists(target)),
            Some(found) => {
                // 覆盖软链接是改它指向的文件。
                if found.file_type() == FileType::Symlink {
                    target = self.sftp.canonicalize(&target).await.map_err(remote)?;
                }
                let original = self.sftp.metadata(&target).await.map_err(remote)?;
                if original.permissions.is_some() && original.file_type() != FileType::File {
                    return Err(TransferError::Exists(target));
                }
                Some(original)
            }
        };
        let source = tokio::fs::File::open(source).await.map_err(local)?;
        let temp = format!("{target}{TEMP_MARK}{}", uuid::Uuid::new_v4().simple());
        let attributes = FileAttributes {
            permissions: original.as_ref().map(|_| 0o600),
            ..FileAttributes::empty()
        };
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        let file = self
            .sftp
            .open_with_flags_and_attributes(&temp, flags, attributes)
            .await
            .map_err(remote)?;
        let written = send(source, file, original.as_ref());
        let placed = match cancellable(self.cancel, written).await {
            Ok(()) => self.place(&temp, &target, original.is_some()).await,
            Err(error) => Err(error),
        };
        if placed.is_err() {
            remove_leftover(self.sftp, &temp, CLEANUP_TIMEOUT).await;
        }
        placed
    }

    async fn place(&self, temp: &str, target: &str, replacing: bool) -> Result<(), TransferError> {
        if !replacing {
            return self.sftp.rename(temp, target).await.map_err(remote);
        }
        let open = posix_rename_session(self.handle);
        let extension = tokio::time::timeout(super::super::agent::OPEN_TIMEOUT, open)
            .await
            .map_err(|_| TransferError::Remote("timeout".to_string()))?;
        match extension {
            Some(session) => posix_rename(&session, temp, target).await,
            None => self.sftp.rename(temp, target).await,
        }
        .map_err(remote)
    }
}

/// 把 `source` 写进远端的 `file` 并关闭;`shutdown` 会等到每个写请求都被确认。
async fn send(
    mut source: tokio::fs::File,
    mut file: File,
    like: Option<&Metadata>,
) -> Result<(), TransferError> {
    let failed = |e: std::io::Error| TransferError::Remote(e.to_string());
    let mut buffer = vec![0; WRITE_CHUNK_BYTES];
    loop {
        let read = source.read(&mut buffer).await.map_err(local)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).await.map_err(failed)?;
    }
    if let Some(like) = like {
        copy_ownership(&file, like)
            .await
            .map_err(|_| TransferError::KeepOwnership)?;
    }
    file.shutdown().await.map_err(failed)
}

/// 把远端文件或目录下载到 `local_dir` 下。`sftp` 查目录,`raw` 读内容。
pub(in crate::extensions::ssh) async fn download_path(
    sftp: &SftpSession,
    raw: &RawSftpSession,
    remote_path: &str,
    local_dir: &Path,
    overwrite: bool,
    cancel: &mut watch::Receiver<()>,
) -> Result<Outcome, TransferError> {
    let remote_path = remote_path.trim_end_matches('/');
    let name = remote_path.rsplit('/').next().unwrap_or(remote_path);
    safe_name(name)?;
    let target = local_dir.join(name);
    let found = sftp.metadata(remote_path).await.map_err(remote)?;
    if !overwrite && target.symlink_metadata().is_ok() {
        return Ok(Outcome::Conflict {
            name: name.to_string(),
        });
    }
    let mut download = Download {
        sftp,
        raw,
        overwrite,
        cancel,
        skipped: 0,
    };
    match found.file_type() {
        FileType::Dir => download.directory(remote_path, &target, 0).await?,
        FileType::File => download.file(remote_path, &target).await?,
        _ => return Err(TransferError::Remote("not a regular file".to_string())),
    }
    Ok(Outcome::Done {
        skipped: download.skipped,
    })
}

struct Download<'a> {
    sftp: &'a SftpSession,
    raw: &'a RawSftpSession,
    overwrite: bool,
    cancel: &'a mut watch::Receiver<()>,
    skipped: usize,
}

/// 下载中的临时文件,丢弃时删掉(放置到位后它已经不在了)。
struct Temp(std::path::PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Download<'_> {
    async fn directory(
        &mut self,
        source: &str,
        target: &Path,
        depth: usize,
    ) -> Result<(), TransferError> {
        if depth >= MAX_DEPTH {
            return Err(TransferError::TooDeep);
        }
        match target.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(target).map_err(local)?;
            }
            // 本地的软链接哪怕指向目录也不往里写:那可能在项目之外。
            Ok(found) if found.is_dir() => {}
            Ok(_) => return Err(TransferError::Exists(local_name(target)?.to_string())),
            Err(error) => return Err(local(error)),
        }
        for entry in self.sftp.read_dir(source).await.map_err(remote)? {
            check_cancelled(self.cancel)?;
            let name = entry.file_name();
            safe_name(&name)?;
            let (source, target) = (join(source, &name), target.join(&name));
            match entry.file_type() {
                FileType::Dir => Box::pin(self.directory(&source, &target, depth + 1)).await?,
                FileType::File => self.file(&source, &target).await?,
                FileType::Symlink
                    if self
                        .sftp
                        .metadata(&source)
                        .await
                        .is_ok_and(|to| to.file_type() == FileType::File) =>
                {
                    self.file(&source, &target).await?
                }
                _ => self.skipped += 1,
            }
        }
        Ok(())
    }

    async fn file(&mut self, source: &str, target: &Path) -> Result<(), TransferError> {
        let existing = target.symlink_metadata().ok();
        let name = local_name(target)?.to_string();
        if existing
            .as_ref()
            .is_some_and(|found| !self.overwrite || found.is_dir())
        {
            return Err(TransferError::Exists(name));
        }
        let temp =
            Temp(target.with_file_name(format!("{TEMP_MARK}{}", uuid::Uuid::new_v4().simple())));
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp.0)
            .await
            .map_err(local)?;
        cancellable(self.cancel, receive_into(self.raw, source, file)).await?;
        // 覆盖普通文件时沿用它的权限。
        if let Some(found) = existing.filter(|found| found.is_file()) {
            std::fs::set_permissions(&temp.0, found.permissions()).map_err(local)?;
        }
        if self.overwrite {
            // 改名换掉的是这个名字本身,软链接指向的文件不受影响。
            return std::fs::rename(&temp.0, target).map_err(local);
        }
        // 硬链接在目标已存在时失败;不支持硬链接的卷退回「查一下再改名」。
        match std::fs::hard_link(&temp.0, target) {
            Ok(()) => Ok(()),
            Err(_) if target.symlink_metadata().is_ok() => Err(TransferError::Exists(name)),
            Err(_) => std::fs::rename(&temp.0, target).map_err(local),
        }
    }
}

/// 读完整个远端文件写进 `file` 并落盘。
async fn receive_into(
    raw: &RawSftpSession,
    source: &str,
    mut file: tokio::fs::File,
) -> Result<(), TransferError> {
    let handle = raw
        .open(source, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(remote)?
        .handle;
    let mut position = 0;
    loop {
        let data = read_chunk(raw, &handle, position, READ_CHUNK_BYTES)
            .await
            .map_err(TransferError::Remote)?;
        if data.is_empty() {
            break;
        }
        file.write_all(&data).await.map_err(local)?;
        position += data.len() as u64;
    }
    let _ = raw.close(handle).await;
    file.flush().await.map_err(local)?;
    file.sync_all().await.map_err(local)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Remote, soon};
    use super::*;
    use crate::extensions::ssh::test_sftp_server::Quirks;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    struct Local {
        dir: tempfile::TempDir,
    }

    impl Local {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
        fn file(&self, name: &str, content: &str) -> PathBuf {
            let path = self.path(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            path
        }
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    async fn up(remote: &Remote, path: &Path, overwrite: bool) -> Result<Outcome, TransferError> {
        let (_keep, mut cancel) = watch::channel(());
        let dir = remote.root.to_str().unwrap();
        soon(upload_path(
            remote.handle(),
            &remote.sftp,
            path,
            dir,
            overwrite,
            &mut cancel,
        ))
        .await
    }

    async fn down(
        remote: &Remote,
        path: &str,
        into: &Path,
        overwrite: bool,
    ) -> Result<Outcome, TransferError> {
        let (_keep, mut cancel) = watch::channel(());
        let raw = remote.raw().await;
        soon(download_path(
            &remote.sftp,
            raw,
            path,
            into,
            overwrite,
            &mut cancel,
        ))
        .await
    }

    const DONE: Result<Outcome, TransferError> = Ok(Outcome::Done { skipped: 0 });

    fn conflict(name: &str) -> Result<Outcome, TransferError> {
        Ok(Outcome::Conflict { name: name.into() })
    }

    fn text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    #[tokio::test]
    async fn upload_creates_a_new_file() {
        let (server, here) = (Remote::new().await, Local::new());
        let big = "x".repeat(400_000);
        let source = here.file("f", &big);
        assert_eq!(up(&server, &source, false).await, DONE);
        assert_eq!(read(server.root.join("f")), big);
        assert_eq!(server.names(), ["f"]);
    }

    #[tokio::test]
    async fn upload_asks_before_replacing_and_then_replaces_completely() {
        let (server, here) = (Remote::new().await, Local::new());
        let target = server.file("f", "a much longer old content");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        let source = here.file("f", "new");
        assert_eq!(up(&server, &source, false).await, conflict("f"));
        assert_eq!(read(target.clone()), "a much longer old content");
        assert_eq!(up(&server, &source, true).await, DONE);
        assert_eq!(read(target.clone()), "new");
        let mode = target.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert_eq!(server.names(), ["f"]);
    }

    #[tokio::test]
    async fn a_failed_upload_is_reported_and_keeps_the_original() {
        let quirks = Quirks {
            writes_fail: true,
            ..Quirks::default()
        };
        let (server, here) = (Remote::with(quirks).await, Local::new());
        server.file("f", "old");
        let source = here.file("f", "new");
        let failed = up(&server, &source, true).await;
        assert!(
            matches!(failed, Err(TransferError::Remote(_))),
            "{failed:?}"
        );
        assert_eq!(read(server.root.join("f")), "old");
        assert_eq!(server.names(), ["f"]);
    }

    #[tokio::test]
    async fn closing_the_tab_cancels_an_upload_without_placing_it() {
        let quirks = Quirks {
            writes_hang: true,
            ..Quirks::default()
        };
        let (server, here) = (Remote::with(quirks).await, Local::new());
        let source = here.file("f", "new");
        let (tab, mut cancel) = watch::channel(());
        let dir = server.root.to_str().unwrap();
        let running = upload_path(
            server.handle(),
            &server.sftp,
            &source,
            dir,
            false,
            &mut cancel,
        );
        let close = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(tab);
        };
        let (result, ()) = soon(async { tokio::join!(running, close) }).await;
        assert_eq!(result, Err(TransferError::Cancelled));
        // 服务端卡着,临时文件删不掉;目标名字绝不能出现。
        assert!(!server.root.join("f").exists());
    }

    #[tokio::test]
    async fn a_directory_upload_merges_only_after_confirmation_and_skips_link_loops() {
        let (server, here) = (Remote::new().await, Local::new());
        here.file("d/a", "1");
        here.file("d/sub/b", "2");
        symlink(here.path("d"), here.path("d/loop")).unwrap();
        let skipped_one = Ok(Outcome::Done { skipped: 1 });
        assert_eq!(up(&server, &here.path("d"), false).await, skipped_one);
        assert_eq!(read(server.root.join("d/sub/b")), "2");
        assert_eq!(up(&server, &here.path("d"), false).await, conflict("d"));
        here.file("d/a", "3");
        assert_eq!(up(&server, &here.path("d"), true).await, skipped_one);
        assert_eq!(read(server.root.join("d/a")), "3");
    }

    #[tokio::test]
    async fn closing_the_tab_cancels_a_download_and_removes_the_partial_file() {
        let quirks = Quirks {
            reads_hang: true,
            ..Quirks::default()
        };
        let (server, here) = (Remote::with(quirks).await, Local::new());
        let source = server.file("f", "new");
        let raw = server.raw().await;
        let (tab, mut cancel) = watch::channel(());
        let into = here.path("");
        let running = download_path(&server.sftp, raw, text(&source), &into, false, &mut cancel);
        let close = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(tab);
        };
        let (result, ()) = soon(async { tokio::join!(running, close) }).await;
        assert_eq!(result, Err(TransferError::Cancelled));
        assert_eq!(names(&into), Vec::<String>::new());
    }

    #[tokio::test]
    async fn download_asks_before_replacing_a_local_file() {
        let (server, here) = (Remote::new().await, Local::new());
        let source = server.file("f", "new");
        let into = here.path("");
        assert_eq!(down(&server, text(&source), &into, false).await, DONE);
        assert_eq!(read(here.path("f")), "new");
        std::fs::write(here.path("f"), "mine").unwrap();
        assert_eq!(
            down(&server, text(&source), &into, false).await,
            conflict("f")
        );
        assert_eq!(read(here.path("f")), "mine");
        assert_eq!(down(&server, text(&source), &into, true).await, DONE);
        assert_eq!(read(here.path("f")), "new");
        assert_eq!(names(&into), ["f"]);
    }

    #[tokio::test]
    async fn replacing_a_local_link_replaces_the_link_not_its_target() {
        let (server, here, outside) = (Remote::new().await, Local::new(), Local::new());
        let source = server.file("f", "new");
        let secret = outside.file("secret", "keep");
        symlink(&secret, here.path("f")).unwrap();
        assert_eq!(
            down(&server, text(&source), &here.path(""), true).await,
            DONE
        );
        assert_eq!(read(secret), "keep");
        assert_eq!(read(here.path("f")), "new");
    }

    #[tokio::test]
    async fn a_local_directory_link_is_never_written_through() {
        let (server, here, outside) = (Remote::new().await, Local::new(), Local::new());
        std::fs::create_dir(server.root.join("d")).unwrap();
        server.file("d/a", "new");
        symlink(outside.path(""), here.path("d")).unwrap();
        let source = server.root.join("d");
        let result = down(&server, text(&source), &here.path(""), true).await;
        assert_eq!(result, Err(TransferError::Exists("d".into())));
        assert_eq!(names(&outside.path("")), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_remote_name_that_climbs_out_is_refused() {
        let (server, here) = (Remote::new().await, Local::new());
        std::fs::create_dir(server.root.join("x")).unwrap();
        std::fs::create_dir(here.path("proj")).unwrap();
        let climbing = format!("{}/x/..", text(&server.root));
        let result = down(&server, &climbing, &here.path("proj"), true).await;
        assert_eq!(result, Err(TransferError::UnsafeName("..".into())));
        assert_eq!(names(&here.path("")), ["proj"]);
        assert_eq!(names(&here.path("proj")), Vec::<String>::new());
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            assert!(safe_name(bad).is_err(), "{bad:?}");
        }
        assert!(safe_name("..a").is_ok());
    }

    #[tokio::test]
    async fn a_directory_download_skips_links_to_directories() {
        let (server, here) = (Remote::new().await, Local::new());
        std::fs::create_dir_all(server.root.join("d/sub")).unwrap();
        server.file("d/sub/b", "2");
        symlink(server.root.join("d"), server.root.join("d/loop")).unwrap();
        symlink(server.root.join("d/sub/b"), server.root.join("d/alias")).unwrap();
        let source = server.root.join("d");
        let result = down(&server, text(&source), &here.path(""), false).await;
        assert_eq!(result, Ok(Outcome::Done { skipped: 1 }));
        assert_eq!(read(here.path("d/sub/b")), "2");
        assert_eq!(read(here.path("d/alias")), "2");
        assert_eq!(names(&here.path("d")), ["alias", "sub"]);
    }
}
