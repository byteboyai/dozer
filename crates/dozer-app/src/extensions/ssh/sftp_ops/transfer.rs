//! agent 的上传与下载:只传一个普通文件,从不覆盖,大小与总时长都有上限。

use std::time::Instant;

use dozer_panel_ssh::SFTP_TRANSFER_MAX_BYTES;

use super::*;
use crate::extensions::ssh::agent::{Destination, PartialFile};

/// 一次传输的上限。
#[derive(Debug, Clone, Copy)]
pub(in crate::extensions::ssh) struct TransferLimits {
    max_bytes: u64,
    /// 从第一个请求到内容传完。
    total: Duration,
    /// 失败后删除远端的半截文件,不计入 `total`。
    cleanup: Duration,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            max_bytes: SFTP_TRANSFER_MAX_BYTES,
            total: Duration::from_secs(300),
            cleanup: CLEANUP_TIMEOUT,
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub(in crate::extensions::ssh) struct TransferOutcome {
    pub(in crate::extensions::ssh) bytes: u64,
}

/// 把已打开的本地文件传成一个新的远端文件;不创建上级目录。
pub(in crate::extensions::ssh) async fn upload_file(
    sftp: &SftpSession,
    source: std::fs::File,
    remote_path: &str,
    limits: TransferLimits,
) -> Result<TransferOutcome, String> {
    let started = Instant::now();
    match sftp.symlink_metadata(remote_path).await {
        Ok(_) => {
            return Err(
                "远端目标已存在,没有上传;请先用 ssh_sftp_remove 删除它(需要单独审批),或换一个路径"
                    .to_string(),
            );
        }
        Err(error) if has_status(&error, StatusCode::NoSuchFile) => {}
        Err(error) => return Err(describe(error)),
    }
    // 独占创建:查看之后才冒出来的文件也不会被覆盖。创建失败时它可能是别人的文件,不清理。
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    let file = sftp
        .open_with_flags(remote_path, flags)
        .await
        .map_err(|error| match error {
            SftpError::Status(status) if status.status_code == StatusCode::Failure => {
                "服务器拒绝新建这个文件;它可能刚被别人创建".to_string()
            }
            SftpError::Status(_) => describe(error),
            _ => partial_left(describe(error)),
        })?;
    let source = tokio::fs::File::from_std(source);
    let written = write_all(file, source, limits.max_bytes, None);
    match within(limits.total.saturating_sub(started.elapsed()), written).await {
        Ok(bytes) => Ok(TransferOutcome { bytes }),
        Err(message) if remove_leftover(sftp, remote_path, limits.cleanup).await => Err(message),
        Err(message) => Err(partial_left(message)),
    }
}

fn partial_left(message: String) -> String {
    format!("{message};远端可能留下了不完整的文件")
}

/// 把一个远端文件下载成 `target`;内容完整到齐之前,目标名字不会出现。
pub(in crate::extensions::ssh) async fn download_file(
    sftp: &RawSftpSession,
    remote_path: &str,
    target: Destination,
    limits: TransferLimits,
) -> Result<TransferOutcome, String> {
    let started = Instant::now();
    let attrs = sftp.stat(remote_path).await.map_err(describe)?.attrs;
    // 设备与 FIFO 读起来没有尽头;服务端没说类型时也不冒险。
    if attrs.file_type() != FileType::File {
        return Err("远端路径不是普通文件,没有下载".to_string());
    }
    let declared = attrs.size.unwrap_or(0);
    if declared > limits.max_bytes {
        return Err(too_big(limits.max_bytes));
    }
    let file = sftp
        .open(remote_path, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(describe)?
        .handle;
    let mut partial = target.create()?;
    let received = receive(sftp, &file, &mut partial, limits.max_bytes, declared);
    match within(limits.total.saturating_sub(started.elapsed()), received).await {
        Ok(bytes) => partial.place().map(|()| TransferOutcome { bytes }),
        Err(message) => Err(partial.discard(message)),
    }
}

/// 把打开的远端文件从头读到尾,写进 `partial` 并落盘;返回字节数。
async fn receive(
    sftp: &RawSftpSession,
    file: &str,
    partial: &mut PartialFile,
    max_bytes: u64,
    declared: u64,
) -> Result<u64, String> {
    let mut total = 0;
    loop {
        let data = read_chunk(sftp, file, total, READ_CHUNK_BYTES).await?;
        if data.is_empty() {
            break;
        }
        // 不信服务端声明的大小,只数实际收到的。
        if total + data.len() as u64 > max_bytes {
            return Err(too_big(max_bytes));
        }
        partial.write(&data).await?;
        total += data.len() as u64;
    }
    if total < declared {
        return Err("远端文件没有传完整:收到的内容比它声明的大小短".to_string());
    }
    partial.sync().await?;
    Ok(total)
}

pub(super) fn too_big(max_bytes: u64) -> String {
    format!("文件太大:一次最多传 {max_bytes} 字节")
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Remote, soon};
    use super::*;
    use crate::extensions::ssh::agent::{LocalFile, LocalScope};
    use crate::extensions::ssh::test_sftp_server::Quirks;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    const SMALL: TransferLimits = TransferLimits {
        max_bytes: 1_000_000,
        total: Duration::from_secs(5),
        cleanup: Duration::from_millis(500),
    };
    const HURRIED: TransferLimits = TransferLimits {
        total: Duration::from_millis(500),
        ..SMALL
    };

    /// 本机一端的项目目录。
    struct Project {
        root: PathBuf,
        dir: tempfile::TempDir,
    }

    impl Project {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap().join("proj");
            std::fs::create_dir(&root).unwrap();
            Self { root, dir }
        }

        fn target(&self, path: &str) -> Destination {
            let scope = LocalScope {
                project_root: self.root.clone(),
                trust_file: self.dir.path().join("state/trust.json"),
            };
            let path = path.into();
            LocalFile { scope, path }.open_destination().unwrap()
        }

        fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.root).unwrap();
            let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
            names.collect()
        }
    }

    async fn upload(
        remote: &Remote,
        content: &[u8],
        path: &Path,
        limits: TransferLimits,
    ) -> Result<u64, String> {
        let local = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(local.path(), content).unwrap();
        let source = std::fs::File::open(local.path()).unwrap();
        let path = path.to_str().unwrap();
        let outcome = soon(upload_file(&remote.sftp, source, path, limits)).await;
        outcome.map(|outcome| outcome.bytes)
    }

    async fn download(
        remote: &Remote,
        path: &Path,
        target: Destination,
        limits: TransferLimits,
    ) -> Result<u64, String> {
        let sftp = remote.raw().await;
        let outcome = soon(download_file(sftp, path.to_str().unwrap(), target, limits)).await;
        outcome.map(|outcome| outcome.bytes)
    }

    fn binary(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[tokio::test]
    async fn a_file_survives_a_round_trip_unchanged() {
        let remote = Remote::new().await;
        let project = Project::new();
        for (index, len) in [0, 1, 131_072, 700_001].into_iter().enumerate() {
            let (content, name) = (binary(len), format!("f{index}"));
            let path = remote.root.join(&name);
            assert_eq!(
                upload(&remote, &content, &path, SMALL).await,
                Ok(len as u64)
            );
            assert_eq!(std::fs::read(&path).unwrap(), content);
            let target = project.target(&name);
            assert_eq!(
                download(&remote, &path, target, SMALL).await,
                Ok(len as u64)
            );
            assert_eq!(std::fs::read(project.root.join(&name)).unwrap(), content);
        }
        assert_eq!(project.names().len(), 4);
    }

    #[tokio::test]
    async fn upload_never_overwrites_an_existing_remote_file() {
        let remote = Remote::new().await;
        let path = remote.file("f", "old");
        let link = remote.root.join("link");
        symlink(remote.root.join("absent"), &link).unwrap();
        for target in [&path, &link, &remote.root] {
            let error = upload(&remote, b"new", target, SMALL).await.unwrap_err();
            assert!(error.contains("ssh_sftp_remove"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(remote.names(), ["f", "link"]);
    }

    /// 查看之后才冒出来的文件:独占创建失败,而且不能把它当成自己的半截文件删掉。
    #[tokio::test]
    async fn upload_leaves_a_file_that_appeared_after_the_check_alone() {
        let remote = Remote::with(Quirks {
            lstat_finds_nothing: true,
            ..Quirks::default()
        })
        .await;
        let path = remote.file("f", "old");
        assert!(upload(&remote, b"new", &path, SMALL).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    }

    #[tokio::test]
    async fn upload_does_not_create_parent_directories() {
        let remote = Remote::new().await;
        let nested = remote.root.join("no/such");
        assert!(upload(&remote, b"x", &nested, SMALL).await.is_err());
        assert!(remote.names().is_empty());
    }

    #[tokio::test]
    async fn upload_cleans_up_a_partial_remote_file_when_the_stream_fails() {
        let fails = Quirks {
            writes_fail: true,
            ..Quirks::default()
        };
        let hangs = Quirks {
            writes_hang: true,
            remove_hangs: true,
            ..Quirks::default()
        };
        for (quirks, limits, left) in [(fails, SMALL, false), (hangs, HURRIED, true)] {
            let remote = Remote::with(quirks).await;
            let path = remote.root.join("f");
            let content = binary(300_000);
            let error = upload(&remote, &content, &path, limits).await.unwrap_err();
            assert!(!error.contains(remote.root.to_str().unwrap()), "{error}");
            // 清理不掉时要说出来。
            assert_eq!(error.contains("远端可能留下了"), left, "{error}");
            assert_eq!(remote.names().len(), usize::from(left), "{quirks:?}");
        }
    }

    #[tokio::test]
    async fn upload_stops_at_the_cap_when_the_local_file_grows() {
        let remote = Remote::new().await;
        let limits = TransferLimits {
            max_bytes: 1_000,
            ..SMALL
        };
        let path = remote.root.join("f");
        assert!(
            upload(&remote, &binary(1_001), &path, limits)
                .await
                .is_err()
        );
        assert!(remote.names().is_empty());
        let sent = upload(&remote, &binary(1_000), &path, limits).await;
        assert_eq!(sent, Ok(1_000));
    }

    #[tokio::test]
    async fn download_never_overwrites_an_existing_local_file() {
        let remote = Remote::new().await;
        let path = remote.file("f", "remote");
        let project = Project::new();
        // 开始之后才冒出来的;开始之前就有的由 `check_local_destination` 拒绝。
        let target = project.target("f");
        std::fs::write(project.root.join("f"), "mine").unwrap();
        let error = download(&remote, &path, target, SMALL).await.unwrap_err();
        assert!(error.contains("已存在"), "{error}");
        assert_eq!(project.names(), ["f"]);
        let kept = std::fs::read_to_string(project.root.join("f")).unwrap();
        assert_eq!(kept, "mine");
    }

    #[tokio::test]
    async fn download_writes_atomically_and_cleans_the_temp_file_on_failure() {
        let over = Quirks {
            over_reads: true,
            ..Quirks::default()
        };
        let hangs = Quirks {
            reads_hang: true,
            ..Quirks::default()
        };
        // 比声明的短:当成传完会留下一个悄悄残缺的文件。
        let short = Quirks {
            claimed_size: Some(1_000),
            ..Quirks::default()
        };
        for (quirks, limits) in [(over, SMALL), (hangs, HURRIED), (short, SMALL)] {
            let remote = Remote::with(quirks).await;
            let path = remote.file("f", binary(999));
            let project = Project::new();
            let target = project.target("f");
            let error = download(&remote, &path, target, limits).await.unwrap_err();
            assert!(!error.contains(project.root.to_str().unwrap()), "{error}");
            assert!(project.names().is_empty(), "{quirks:?}");
        }
    }

    #[tokio::test]
    async fn download_enforces_the_size_cap_even_if_the_server_lies_about_size() {
        // 声明就超限:不创建任何文件。
        let honest = Quirks {
            claimed_size: Some(SMALL.max_bytes + 1),
            ..Quirks::default()
        };
        // 声明很小,数据却没完没了。
        let liar = Quirks {
            claimed_size: Some(10),
            endless_reads: true,
            ..Quirks::default()
        };
        for quirks in [honest, liar] {
            let remote = Remote::with(quirks).await;
            let path = remote.file("f", "x");
            let project = Project::new();
            let target = project.target("f");
            let error = download(&remote, &path, target, SMALL).await.unwrap_err();
            assert!(error.contains("太大"), "{quirks:?}: {error}");
            assert!(project.names().is_empty(), "{quirks:?}");
        }
        // 正好到上限的可以。
        let remote = Remote::new().await;
        let path = remote.file("f", binary(SMALL.max_bytes as usize));
        let project = Project::new();
        let got = download(&remote, &path, project.target("f"), SMALL).await;
        assert_eq!(got, Ok(SMALL.max_bytes));
    }

    #[tokio::test]
    async fn only_a_regular_remote_file_can_be_downloaded() {
        let remote = Remote::new().await;
        let socket = remote.root.join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        for path in [&remote.root, &socket, &remote.root.join("missing")] {
            let project = Project::new();
            let target = project.target("f");
            assert!(download(&remote, path, target, SMALL).await.is_err());
            assert!(project.names().is_empty());
        }
    }

    #[test]
    fn real_limits_match_the_documented_ones() {
        let limits = TransferLimits::default();
        assert_eq!(limits.max_bytes, 64 * 1024 * 1024);
        assert_eq!(limits.total, Duration::from_secs(300));
        assert_eq!(limits.cleanup, Duration::from_secs(5));
    }
}
