//! agent 的 SFTP 工具在一条已打开的 SFTP 会话上做的事:列目录、读一段文本、写一个
//! 文本文件。都不递归。
//!
//! 错误文案给 agent 看:不带路径、文件内容,也不带服务端返回的原文。

use std::future::Future;
use std::io::SeekFrom;
use std::time::Duration;

use dozer_panel_ssh::SFTP_LIST_MAX_ENTRIES;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::{File, Metadata};
use russh_sftp::client::{RawSftpSession, SftpSession};
use russh_sftp::extensions::HardlinkExtension;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, Packet, StatusCode};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::sftp::sftp_stream;

/// 一次列目录、读或写内容的总时限;库只限制单个请求(10 秒),慢速或故意拖延的服务端
/// 否则能长期占住这台主机的名额。
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);

const POSIX_RENAME: &str = "posix-rename@openssh.com";

/// 临时文件名里的标记,出现在 `<目标>.dozer-tmp-<随机>`。
const TEMP_MARK: &str = ".dozer-tmp-";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct RemoteEntryInfo {
    pub(super) name: String,
    /// `file` / `dir` / `symlink` / `other`;符号链接不跟随。
    pub(super) kind: &'static str,
    pub(super) size: u64,
    pub(super) modified_unix: Option<i64>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct ListOutcome {
    pub(super) entries: Vec<RemoteEntryInfo>,
    /// 目录里实际的条目数。
    pub(super) total: usize,
    pub(super) truncated: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct ReadOutcome {
    pub(super) text: String,
    pub(super) offset: u64,
    /// `text` 对应的字节数;接着读用 `offset + bytes_read`。
    pub(super) bytes_read: u64,
    pub(super) eof: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct WriteOutcome {
    pub(super) bytes_written: u64,
}

pub(super) async fn list_dir(sftp: &SftpSession, path: &str) -> Result<ListOutcome, String> {
    let entries = within_limit(async { sftp.read_dir(path).await.map_err(describe) }).await?;
    let entries = entries
        .map(|entry| {
            let metadata = entry.metadata();
            RemoteEntryInfo {
                name: entry.file_name(),
                kind: match metadata.file_type() {
                    FileType::File => "file",
                    FileType::Dir => "dir",
                    FileType::Symlink => "symlink",
                    FileType::Other => "other",
                },
                size: metadata.len(),
                modified_unix: metadata.mtime.map(i64::from),
            }
        })
        .collect();
    Ok(sort_and_cap(entries))
}

/// 按名称排序,只留前 `SFTP_LIST_MAX_ENTRIES` 条。
fn sort_and_cap(mut entries: Vec<RemoteEntryInfo>) -> ListOutcome {
    let total = entries.len();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries.truncate(SFTP_LIST_MAX_ENTRIES);
    ListOutcome {
        truncated: entries.len() < total,
        entries,
        total,
    }
}

/// 从 `offset` 起读最多 `max_bytes` 字节的 UTF-8 文本。
pub(super) async fn read_text(
    sftp: &SftpSession,
    path: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<ReadOutcome, String> {
    let bytes = within_limit(async {
        if sftp.metadata(path).await.map_err(describe)?.is_dir() {
            return Err("远端路径是目录,不是文件".to_string());
        }
        let mut file = sftp.open(path).await.map_err(describe)?;
        let read = async {
            file.seek(SeekFrom::Start(offset)).await?;
            let mut bytes = Vec::new();
            // 多读一个字节,用来判断后面还有没有。
            file.take(u64::from(max_bytes) + 1)
                .read_to_end(&mut bytes)
                .await?;
            std::io::Result::Ok(bytes)
        };
        read.await
            .map_err(|_| "读取远端文件失败(没有权限或连接中断)".to_string())
    })
    .await?;
    decode_window(bytes, offset, max_bytes as usize)
}

/// 把从 `offset` 读到的字节变成文本;`bytes` 比 `max` 长表示后面还有内容。窗口末尾切开
/// 的多字节字符退回到上一个字符边界。
fn decode_window(mut bytes: Vec<u8>, offset: u64, max: usize) -> Result<ReadOutcome, String> {
    let eof = bytes.len() <= max;
    bytes.truncate(max);
    if let Err(error) = std::str::from_utf8(&bytes) {
        // `error_len` 为空:到末尾为止都合法,只是最后一个字符不完整。
        if eof || error.error_len().is_some() {
            return Err("binary or non-UTF-8 file".to_string());
        }
        bytes.truncate(error.valid_up_to());
        if bytes.is_empty() {
            return Err("max_bytes 太小,放不下一个完整字符".to_string());
        }
    }
    Ok(ReadOutcome {
        offset,
        bytes_read: bytes.len() as u64,
        eof,
        text: String::from_utf8(bytes).expect("已校验为 UTF-8"),
    })
}

/// 写一个 UTF-8 文件。目标已存在时只有 `overwrite` 才替换;不创建上级目录。
///
/// 新文件用独占创建,所以检查之后才冒出来的同名文件也不会被覆盖。替换则先写同目录的
/// 临时文件再改名,中途失败时原文件保持原样。
pub(super) async fn write_text<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &SftpSession,
    path: &str,
    content: &str,
    overwrite: bool,
) -> Result<WriteOutcome, String> {
    match sftp.symlink_metadata(path).await {
        Ok(_) if !overwrite => {
            return Err("目标已存在,没有写入;要替换请把 overwrite 设为 true".to_string());
        }
        Ok(_) => replace(handle, sftp, path, content).await?,
        Err(error) if is_missing(&error) => {
            create(sftp, path, content, FileAttributes::empty(), None).await?;
        }
        Err(error) => return Err(describe(error)),
    }
    Ok(WriteOutcome {
        bytes_written: content.len() as u64,
    })
}

async fn replace<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &SftpSession,
    path: &str,
    content: &str,
) -> Result<(), String> {
    // 改名会替换掉符号链接本身,所以先找到它指向的文件。
    let target = sftp.canonicalize(path).await.map_err(describe)?;
    let original = sftp.metadata(target.as_str()).await.map_err(describe)?;
    if original.permissions.is_some() && original.file_type() != FileType::File {
        return Err("目标不是普通文件,没有写入".to_string());
    }
    let temp = format!("{target}{TEMP_MARK}{}", uuid::Uuid::new_v4().simple());
    // 原文件可能只有属主能读:内容写进去之前就不能让别人读到。
    let private = FileAttributes {
        permissions: Some(0o600),
        ..FileAttributes::empty()
    };
    create(sftp, &temp, content, private, Some(&original)).await?;
    match rename_over(handle, sftp, &temp, &target).await {
        Ok(()) => Ok(()),
        Err(message) => Err(clean_up(sftp, &temp, message).await),
    }
}

/// 独占创建 `path` 并写满 `content`;失败时删掉写了一半的文件。`like` 是要沿用其权限与
/// 属主的原文件。
async fn create(
    sftp: &SftpSession,
    path: &str,
    content: &str,
    attributes: FileAttributes,
    like: Option<&Metadata>,
) -> Result<(), String> {
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    // 创建失败时 `path` 可能是别人的文件,不能清理。
    let mut file = sftp
        .open_with_flags_and_attributes(path, flags, attributes)
        .await
        .map_err(describe)?;
    let written = within_limit(async {
        let failed = |_| "写入远端文件失败(空间不足、没有权限或连接中断)".to_string();
        file.write_all(content.as_bytes()).await.map_err(failed)?;
        if let Some(like) = like {
            copy_ownership(&file, like).await?;
        }
        file.shutdown().await.map_err(failed)
    })
    .await;
    match written {
        Ok(()) => Ok(()),
        Err(message) => Err(clean_up(sftp, path, message).await),
    }
}

/// 让新文件的权限与属主同 `like`。做不到就失败:悄悄改掉配置文件的属主或权限可能让
/// 用它的服务读不到它。
async fn copy_ownership(file: &File, like: &Metadata) -> Result<(), String> {
    let created = file.metadata().await.map_err(describe)?;
    let owner_differs = (created.uid, created.gid) != (like.uid, like.gid);
    let wanted = FileAttributes {
        permissions: like.permissions.map(|mode| mode & 0o7777),
        uid: like.uid.filter(|_| owner_differs),
        gid: like.gid.filter(|_| owner_differs),
        ..FileAttributes::empty()
    };
    file.set_metadata(wanted)
        .await
        .map_err(|_| "无法保留原文件的权限或属主,没有替换它".to_string())
}

/// 删掉没用上的文件;删不掉就在 `message` 里说明。
async fn clean_up(sftp: &SftpSession, path: &str, message: String) -> String {
    match sftp.remove_file(path).await {
        Ok(()) => message,
        Err(error) if is_missing(&error) => message,
        Err(_) => format!("{message};远端可能留下了不完整的文件或名字含 {TEMP_MARK} 的临时文件"),
    }
}

/// 把 `from` 改名为已存在的 `to`。SFTP 自带的 rename 在 OpenSSH 上拒绝覆盖,覆盖要用它的
/// 扩展;没有这个扩展的服务端再试自带的(有的允许覆盖)。绝不先删原文件。
async fn rename_over<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &SftpSession,
    from: &str,
    to: &str,
) -> Result<(), String> {
    let renamed = match posix_rename(handle, from, to).await {
        Some(result) => result,
        None => sftp.rename(from, to).await,
    };
    renamed.map_err(|error| match error {
        SftpError::Status(_) => "服务器拒绝替换已有文件,原文件没有改动".to_string(),
        _ => "替换文件时连接中断或超时,原文件可能已被替换,也可能没有".to_string(),
    })
}

/// `None`:服务端没有这个扩展,什么都没做。高层会话不提供扩展请求,所以另开一条
/// channel。
async fn posix_rename<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    from: &str,
    to: &str,
) -> Option<Result<(), SftpError>> {
    let raw = RawSftpSession::new(sftp_stream(handle).await.ok()?);
    let version = raw.init().await.ok()?;
    version.extensions.get(POSIX_RENAME)?;
    // 参数格式与 hardlink 扩展相同:旧路径、新路径两个字符串。
    let paths = HardlinkExtension {
        oldpath: from.to_string(),
        newpath: to.to_string(),
    };
    let data: Vec<u8> = paths.try_into().ok()?;
    Some(match raw.extended(POSIX_RENAME, data).await {
        Ok(Packet::Status(status)) if status.status_code == StatusCode::Ok => Ok(()),
        Ok(Packet::Status(status)) => Err(SftpError::Status(status)),
        Ok(_) => Err(SftpError::UnexpectedPacket),
        Err(error) => Err(error),
    })
}

async fn within_limit<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(TRANSFER_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err("SFTP 传输超时".to_string()))
}

fn is_missing(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile)
}

fn describe(error: SftpError) -> String {
    let SftpError::Status(status) = error else {
        return "SFTP 会话出错,连接可能已中断或超时".to_string();
    };
    match status.status_code {
        StatusCode::NoSuchFile => "远端文件或目录不存在".to_string(),
        StatusCode::PermissionDenied => "远端拒绝访问:没有权限".to_string(),
        code => format!("远端拒绝了这个操作(SFTP 状态:{code})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ssh::sftp::open_sftp_on;
    use crate::extensions::ssh::test_server::{PermissiveHandler, start_with};
    use crate::extensions::ssh::test_sftp_server::Quirks;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    struct Remote {
        handle: russh::client::Handle<PermissiveHandler>,
        sftp: SftpSession,
        root: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Remote {
        async fn new() -> Self {
            Self::with(Quirks::default()).await
        }

        async fn with(quirks: Quirks) -> Self {
            let (_port, handle) = start_with(quirks).await;
            let dir = tempfile::tempdir().unwrap();
            Self {
                sftp: open_sftp_on(&handle).await.unwrap(),
                handle,
                root: dir.path().canonicalize().unwrap(),
                _dir: dir,
            }
        }

        fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let path = self.root.join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        async fn read(&self, path: &Path, offset: u64, max: u32) -> Result<ReadOutcome, String> {
            read_text(&self.sftp, path.to_str().unwrap(), offset, max).await
        }

        async fn write(&self, path: &Path, text: &str, overwrite: bool) -> Result<u64, String> {
            write_text(
                &self.handle,
                &self.sftp,
                path.to_str().unwrap(),
                text,
                overwrite,
            )
            .await
            .map(|outcome| outcome.bytes_written)
        }

        fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.root).unwrap();
            let mut names: Vec<_> = entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[tokio::test]
    async fn list_dir_reports_kinds_sizes_and_times_sorted_by_name() {
        let remote = Remote::new().await;
        let file = remote.file("b.txt", "12345");
        std::fs::create_dir(remote.root.join("c")).unwrap();
        symlink(&file, remote.root.join("a")).unwrap();
        let list = list_dir(&remote.sftp, remote.root.to_str().unwrap())
            .await
            .unwrap();
        let kinds: Vec<_> = list
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect();
        assert_eq!(kinds, [("a", "symlink"), ("b.txt", "file"), ("c", "dir")]);
        assert_eq!(list.entries[1].size, 5);
        assert_eq!(
            list.entries[1].modified_unix,
            Some(file.metadata().unwrap().mtime())
        );
        assert_eq!((list.total, list.truncated), (3, false));

        let missing = remote.root.join("missing");
        let error = list_dir(&remote.sftp, missing.to_str().unwrap()).await;
        assert_eq!(error.unwrap_err(), "远端文件或目录不存在");
    }

    #[test]
    fn list_is_capped_and_marks_truncated() {
        let entries = |count: usize| -> Vec<_> {
            let entry = |i| RemoteEntryInfo {
                name: format!("{i:05}"),
                kind: "file",
                size: 0,
                modified_unix: None,
            };
            (0..count).rev().map(entry).collect()
        };
        let full = sort_and_cap(entries(2_000));
        assert_eq!((full.entries.len(), full.total), (2_000, 2_000));
        assert!(!full.truncated);
        let capped = sort_and_cap(entries(2_001));
        assert_eq!((capped.entries.len(), capped.total), (2_000, 2_001));
        assert!(capped.truncated);
        assert_eq!(capped.entries[0].name, "00000");
        assert_eq!(capped.entries[1_999].name, "01999");
    }

    #[tokio::test]
    async fn read_text_rejects_non_utf8() {
        let remote = Remote::new().await;
        for bytes in [
            &b"ok\xff\xfe"[..],
            b"\x89PNG\r\n",
            "半".as_bytes()[..2].into(),
        ] {
            let path = remote.file("bin", bytes);
            assert_eq!(
                remote.read(&path, 0, 100).await.unwrap_err(),
                "binary or non-UTF-8 file"
            );
        }
        // 非法字节恰好在窗口末尾,也不能当成被切开的字符。
        let path = remote.file("bin", b"ab\xffcd");
        assert!(remote.read(&path, 0, 3).await.is_err());
    }

    #[tokio::test]
    async fn read_text_respects_offset_and_max_bytes() {
        let remote = Remote::new().await;
        let path = remote.file("f", "0123456789");
        let read = remote.read(&path, 2, 3).await.unwrap();
        assert_eq!(read.text, "234");
        assert_eq!((read.offset, read.bytes_read, read.eof), (2, 3, false));

        // 比单个数据包大:拼起来仍然完整。
        let big: String = (0..100_000).map(|i| format!("{i:09}\n")).collect();
        let path = remote.file("big", &big);
        let read = remote.read(&path, 5, 700_000).await.unwrap();
        assert_eq!(read.text, big[5..700_005]);
        assert!(!read.eof);
    }

    #[tokio::test]
    async fn read_text_marks_eof() {
        let remote = Remote::new().await;
        let path = remote.file("f", "0123456789");
        for (offset, max, text, eof) in [
            (0, 9, "012345678", false),
            (0, 10, "0123456789", true),
            (0, 11, "0123456789", true),
            (10, 5, "", true),
            (99, 5, "", true),
        ] {
            let read = remote.read(&path, offset, max).await.unwrap();
            assert_eq!(
                (read.text.as_str(), read.eof),
                (text, eof),
                "{offset}+{max}"
            );
        }
        let empty = remote.file("empty", "");
        assert!(remote.read(&empty, 0, 1).await.unwrap().eof);
    }

    #[tokio::test]
    async fn read_text_refuses_a_directory_and_a_missing_file() {
        let remote = Remote::new().await;
        let error = remote.read(&remote.root, 0, 10).await.unwrap_err();
        assert!(error.contains("目录"), "{error}");
        let error = remote.read(&remote.root.join("no"), 0, 10).await;
        assert_eq!(error.unwrap_err(), "远端文件或目录不存在");
    }

    #[tokio::test]
    async fn a_cut_multibyte_character_steps_back_to_a_char_boundary() {
        let remote = Remote::new().await;
        let path = remote.file("f", "a中文");
        for (max, text) in [(3, "a"), (4, "a中"), (5, "a中"), (6, "a中")] {
            let read = remote.read(&path, 0, max).await.unwrap();
            assert_eq!(read.text, text);
            assert_eq!((read.bytes_read, read.eof), (text.len() as u64, false));
        }
        // 按返回值续读能拼回原文。
        let rest = remote.read(&path, 4, 10).await.unwrap();
        assert_eq!((rest.text.as_str(), rest.eof), ("文", true));
        // 一个字符都放不下:报错,而不是让 agent 原地打转。
        let error = remote.read(&path, 1, 2).await.unwrap_err();
        assert!(error.contains("max_bytes"), "{error}");
    }

    #[tokio::test]
    async fn write_text_creates_a_new_file_but_no_parent_directories() {
        let remote = Remote::new().await;
        for overwrite in [false, true] {
            let path = remote.root.join(format!("new-{overwrite}"));
            assert_eq!(remote.write(&path, "你好\n", overwrite).await, Ok(7));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "你好\n");
            let nested = remote.root.join("no/such/dir");
            assert!(remote.write(&nested, "x", overwrite).await.is_err());
        }
        assert_eq!(remote.names(), ["new-false", "new-true"]);
    }

    #[tokio::test]
    async fn write_text_refuses_to_overwrite_by_default() {
        let remote = Remote::new().await;
        let path = remote.file("f", "old");
        let dangling = remote.root.join("link");
        symlink(remote.root.join("nowhere"), &dangling).unwrap();
        for target in [&path, &dangling, &remote.root] {
            let error = remote.write(target, "new", false).await.unwrap_err();
            assert!(error.contains("overwrite"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(remote.names(), ["f", "link"]);
    }

    #[tokio::test]
    async fn write_text_overwrites_when_asked() {
        let remote = Remote::new().await;
        let path = remote.file("f", "a longer old text");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let big = "行\n".repeat(200_000);
        for text in [big.as_str(), "new", ""] {
            assert_eq!(remote.write(&path, text, true).await, Ok(text.len() as u64));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o640);
        assert_eq!(remote.names(), ["f"]);
    }

    #[tokio::test]
    async fn overwriting_through_a_symlink_keeps_the_link() {
        let remote = Remote::new().await;
        let path = remote.file("real", "old");
        let link = remote.root.join("link");
        symlink(&path, &link).unwrap();
        remote.write(&link, "new", true).await.unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[tokio::test]
    async fn a_failed_write_keeps_the_original_and_leaves_nothing_behind() {
        let no_space = Quirks {
            writes_fail: true,
            ..Quirks::default()
        };
        let no_replace = Quirks {
            no_posix_rename: true,
            ..Quirks::default()
        };
        for quirks in [no_space, no_replace] {
            let remote = Remote::with(quirks).await;
            let path = remote.file("f", "old");
            let error = remote.write(&path, "secret-text", true).await.unwrap_err();
            assert!(!error.contains("secret-text"), "{error}");
            assert!(!error.contains(remote.root.to_str().unwrap()), "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "old", "{quirks:?}");
            assert_eq!(remote.names(), ["f"], "{quirks:?}");
        }
        let remote = Remote::with(no_space).await;
        let new = remote.root.join("new");
        assert!(remote.write(&new, "x", false).await.is_err());
        assert!(remote.names().is_empty());
    }

    #[tokio::test]
    async fn overwriting_a_directory_is_refused() {
        let remote = Remote::new().await;
        let dir = remote.root.join("d");
        std::fs::create_dir(&dir).unwrap();
        assert!(remote.write(&dir, "x", true).await.is_err());
        assert_eq!(remote.names(), ["d"]);
    }
}
