//! agent 的 SFTP 工具在一条已打开的 SFTP 会话上做的事:列目录、读一段文本、写一个
//! 文本文件。都不递归。
//!
//! 错误文案给 agent 看:不带路径、文件内容,也不带服务端返回的原文。

use std::collections::BinaryHeap;
use std::future::Future;
use std::time::Duration;

use dozer_panel_ssh::{SFTP_LIST_MAX_ENTRIES, SFTP_LIST_SCAN_MAX_ENTRIES};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::{File, Metadata};
use russh_sftp::client::{RawSftpSession, SftpSession};
use russh_sftp::extensions::HardlinkExtension;
use russh_sftp::protocol::{self, FileAttributes, FileType, OpenFlags, Packet, StatusCode};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::sftp::open_raw_sftp_on;

mod panel;
mod transfer;
pub(crate) use panel::Outcome;
pub(super) use panel::{TransferError, download_path, upload_path};
pub(super) use transfer::{TransferLimits, download_file, upload_file};

/// 一次列目录、读或写内容的总时限;库只限制单个请求(10 秒),慢速或故意拖延的服务端
/// 否则能长期占住这台主机的名额。
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);

/// 失败后删除没用上的远端文件,最多等多久。
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// 一次读请求的长度;服务端可以返回得更短。
const READ_CHUNK_BYTES: usize = 128 * 1024;

/// 写文件时一次从来源取多少。
const WRITE_CHUNK_BYTES: usize = 128 * 1024;

/// 列目录时最多收多少字节的名字,与 `SFTP_LIST_SCAN_MAX_ENTRIES` 先到者为准。
const SCAN_MAX_NAME_BYTES: usize = 4 * 1024 * 1024;

/// 返回的单个名字的上限。常见文件系统的名字不超过 255 字节;2,000 个这么长的名字即使
/// 每个字节都要转义(6 倍),也在客户端 12 MiB 的帧上限以内。
const NAME_MAX_BYTES: usize = 512;

/// 写文件各步的时限。其余的单个请求由库限制(10 秒)。
#[derive(Debug, Clone, Copy)]
pub(super) struct WriteLimits {
    /// 写内容。
    transfer: Duration,
    /// 打开改名用的 channel 并初始化。
    open: Duration,
    /// 失败后删除没用上的文件。
    cleanup: Duration,
}

impl Default for WriteLimits {
    fn default() -> Self {
        Self {
            transfer: TRANSFER_TIMEOUT,
            open: super::agent::OPEN_TIMEOUT,
            cleanup: CLEANUP_TIMEOUT,
        }
    }
}

const POSIX_RENAME: &str = "posix-rename@openssh.com";

/// 临时文件名里的标记,出现在 `<目标>.dozer-tmp-<随机>`。
const TEMP_MARK: &str = ".dozer-tmp-";

/// 字段顺序即排序依据:先按名称。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct RemoteEntryInfo {
    pub(super) name: String,
    /// `file` / `dir` / `symlink` / `other`;符号链接不跟随。
    pub(super) kind: &'static str,
    pub(super) size: u64,
    pub(super) modified_unix: Option<i64>,
    /// `name` 太长,只保留了开头。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) name_truncated: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct ListOutcome {
    pub(super) entries: Vec<RemoteEntryInfo>,
    /// 目录里的条目数;`total_is_lower_bound` 时只是已看到的数目。
    pub(super) total: usize,
    pub(super) total_is_lower_bound: bool,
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

/// 列目录,不递归。条目边收边丢,只留名称最小的一批,所以没完没了的目录也不会占满内存。
pub(super) async fn resolve_dir(
    sftp: &RawSftpSession,
    path: &str,
) -> Result<serde_json::Value, String> {
    let resolved = within(TRANSFER_TIMEOUT, async {
        let reply = sftp.realpath(path).await.map_err(describe)?;
        let resolved = reply
            .files
            .into_iter()
            .next()
            .ok_or_else(|| "服务端没有返回目录路径".to_string())?
            .filename;
        // 打得开目录才算数:不存在、不是目录、无权限都在这里失败。
        let handle = sftp
            .opendir(resolved.as_str())
            .await
            .map_err(describe)?
            .handle;
        let _ = sftp.close(handle).await;
        Ok(resolved)
    })
    .await?;
    Ok(serde_json::json!({ "path": resolved }))
}

pub(super) async fn list_dir(sftp: &RawSftpSession, path: &str) -> Result<ListOutcome, String> {
    within(TRANSFER_TIMEOUT, async {
        let directory = sftp.opendir(path).await.map_err(describe)?.handle;
        let mut listing = Listing::default();
        // 不等目录关闭:调用方随即断开连接。
        loop {
            match sftp.readdir(directory.as_str()).await {
                Ok(reply) if reply.files.is_empty() => break,
                Ok(reply) => {
                    if !reply.files.into_iter().all(|file| listing.add(file)) {
                        break;
                    }
                }
                Err(error) if has_status(&error, StatusCode::Eof) => break,
                Err(error) => return Err(describe(error)),
            }
        }
        Ok(listing.finish())
    })
    .await
}

/// 收到的目录条目,只保留名称最小的 `SFTP_LIST_MAX_ENTRIES` 条。
#[derive(Default)]
struct Listing {
    /// 堆顶是保留下来的里面名称最大的。
    smallest: BinaryHeap<RemoteEntryInfo>,
    total: usize,
    scanned: usize,
    name_bytes: usize,
    hit_ceiling: bool,
}

impl Listing {
    /// `false`:到了上限,这一条没有计入,也不要再收。
    fn add(&mut self, file: protocol::File) -> bool {
        // `.` 与 `..` 也计入扫描量,免得服务端只发它们而永不结束。
        self.scanned += 1;
        self.name_bytes = self.name_bytes.saturating_add(file.filename.len());
        if self.scanned > SFTP_LIST_SCAN_MAX_ENTRIES || self.name_bytes > SCAN_MAX_NAME_BYTES {
            self.hit_ceiling = true;
            return false;
        }
        if file.filename == "." || file.filename == ".." {
            return true;
        }
        self.total += 1;
        let mut name = file.filename;
        let kept = name.floor_char_boundary(NAME_MAX_BYTES);
        let name_truncated = kept < name.len();
        if name_truncated {
            name = name[..kept].to_string();
        }
        self.smallest.push(RemoteEntryInfo {
            name,
            kind: match file.attrs.file_type() {
                FileType::File => "file",
                FileType::Dir => "dir",
                FileType::Symlink => "symlink",
                FileType::Other => "other",
            },
            size: file.attrs.len(),
            modified_unix: file.attrs.mtime.map(i64::from),
            name_truncated,
        });
        if self.smallest.len() > SFTP_LIST_MAX_ENTRIES {
            self.smallest.pop();
        }
        true
    }

    fn finish(self) -> ListOutcome {
        let entries = self.smallest.into_sorted_vec();
        ListOutcome {
            truncated: self.hit_ceiling || entries.len() < self.total,
            entries,
            total: self.total,
            total_is_lower_bound: self.hit_ceiling,
        }
    }
}

/// 从 `offset` 起读最多 `max_bytes` 字节的 UTF-8 文本。
///
/// 自己循环而不用库的 `File`:服务端返回的数据比请求的长时,`File` 会 panic。
pub(super) async fn read_text(
    sftp: &RawSftpSession,
    path: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<ReadOutcome, String> {
    let max = max_bytes as usize;
    // 多读一个字节,用来判断后面还有没有。
    let wanted = max + 1;
    let bytes = within(TRANSFER_TIMEOUT, async {
        if sftp.stat(path).await.map_err(describe)?.attrs.is_dir() {
            return Err("远端路径是目录,不是文件".to_string());
        }
        let file = sftp
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(describe)?
            .handle;
        let mut bytes = Vec::new();
        while bytes.len() < wanted {
            let Some(position) = offset.checked_add(bytes.len() as u64) else {
                break;
            };
            let request = (wanted - bytes.len()).min(READ_CHUNK_BYTES);
            let data = read_chunk(sftp, &file, position, request).await?;
            if data.is_empty() {
                break;
            }
            bytes.extend_from_slice(&data);
        }
        Ok(bytes)
    })
    .await?;
    decode_window(bytes, offset, max)
}

/// 读一次,最多 `request` 字节;到了文件末尾返回空。
async fn read_chunk(
    sftp: &RawSftpSession,
    file: &str,
    position: u64,
    request: usize,
) -> Result<Vec<u8>, String> {
    match sftp.read(file, position, request as u32).await {
        Ok(reply) if reply.data.len() > request => {
            Err("服务器返回的数据超出请求的长度".to_string())
        }
        Ok(reply) => Ok(reply.data),
        Err(error) if has_status(&error, StatusCode::Eof) => Ok(Vec::new()),
        Err(error) => Err(describe(error)),
    }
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

/// 删除一个文件、一个符号链接(只删链接本身)或一个空目录,不递归。
///
/// `path` 不能以 `/` 结尾:那样服务端会跟随符号链接(见 `agent::action`)。
pub(super) async fn remove_path(sftp: &RawSftpSession, path: &str) -> Result<(), String> {
    // 最多五个请求,库给每个请求 10 秒。
    let kind = sftp.lstat(path).await.map_err(describe)?.attrs.file_type();
    let removed = match kind {
        FileType::File | FileType::Symlink => sftp.remove(path).await,
        FileType::Dir => sftp.rmdir(path).await,
        FileType::Other => return Err("目标不是文件、符号链接或目录,没有删除".to_string()),
    };
    match removed {
        Ok(_) => Ok(()),
        // SFTP 没有「目录不为空」这个状态,只能自己看一眼。
        Err(SftpError::Status(_)) if kind == FileType::Dir && has_entries(sftp, path).await => {
            Err("目录不为空,没有删除;这个工具不递归".to_string())
        }
        Err(error @ SftpError::Status(_)) => Err(describe(error)),
        Err(_) => Err("删除时连接中断或超时,目标可能已被删除,也可能没有".to_string()),
    }
}

/// 只看第一批条目;读不到时按没有处理。
async fn has_entries(sftp: &RawSftpSession, path: &str) -> bool {
    let Ok(directory) = sftp.opendir(path).await else {
        return false;
    };
    let first = sftp.readdir(directory.handle).await;
    first.is_ok_and(|reply| {
        let mut names = reply.files.iter().map(|file| file.filename.as_str());
        names.any(|name| name != "." && name != "..")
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
    limits: WriteLimits,
) -> Result<WriteOutcome, String> {
    match sftp.symlink_metadata(path).await {
        Ok(_) if !overwrite => {
            return Err("目标已存在,没有写入;要替换请把 overwrite 设为 true".to_string());
        }
        Ok(_) => replace(handle, sftp, path, content, limits).await?,
        Err(error) if has_status(&error, StatusCode::NoSuchFile) => {
            create(sftp, path, content, None, limits).await?;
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
    limits: WriteLimits,
) -> Result<(), String> {
    // 改名会替换掉符号链接本身,所以先找到它指向的文件。
    let target = sftp.canonicalize(path).await.map_err(describe)?;
    let original = sftp.metadata(target.as_str()).await.map_err(describe)?;
    if original.permissions.is_some() && original.file_type() != FileType::File {
        return Err("目标不是普通文件,没有写入".to_string());
    }
    let temp = format!("{target}{TEMP_MARK}{}", uuid::Uuid::new_v4().simple());
    create(sftp, &temp, content, Some(&original), limits).await?;
    match rename_over(handle, sftp, &temp, &target, limits.open).await {
        Ok(()) => Ok(()),
        Err(message) => Err(clean_up(sftp, &temp, message, limits.cleanup).await),
    }
}

/// 独占创建 `path` 并写满 `content`;失败时删掉写了一半的文件。`like` 是要沿用其权限与
/// 属主的原文件。
async fn create(
    sftp: &SftpSession,
    path: &str,
    content: &str,
    like: Option<&Metadata>,
    limits: WriteLimits,
) -> Result<(), String> {
    // 原文件可能只有属主能读:替它写的内容从一开始就不能让别人读到。
    let attributes = FileAttributes {
        permissions: like.map(|_| 0o600),
        ..FileAttributes::empty()
    };
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
    // 创建失败时 `path` 可能是别人的文件,不能清理。
    let file = sftp
        .open_with_flags_and_attributes(path, flags, attributes)
        .await
        .map_err(describe)?;
    let source = content.as_bytes();
    let written = write_all(file, source, content.len() as u64, like);
    match within(limits.transfer, written).await {
        Ok(_) => Ok(()),
        Err(message) => Err(clean_up(sftp, path, message, limits.cleanup).await),
    }
}

/// 把 `source` 逐块写进 `file` 并关闭它,返回写了多少字节;超过 `max_bytes` 就失败。
/// 没有时限,失败时也不清理。
async fn write_all(
    mut file: File,
    mut source: impl AsyncRead + Unpin,
    max_bytes: u64,
    like: Option<&Metadata>,
) -> Result<u64, String> {
    let failed = |_| "写入远端文件失败(空间不足、没有权限或连接中断)".to_string();
    let mut buffer = vec![0; WRITE_CHUNK_BYTES];
    let mut total = 0;
    loop {
        let read = source.read(&mut buffer).await;
        let read = read.map_err(|_| "读取本地文件失败".to_string())?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > max_bytes {
            return Err(transfer::too_big(max_bytes));
        }
        file.write_all(&buffer[..read]).await.map_err(failed)?;
    }
    if let Some(like) = like {
        copy_ownership(&file, like).await?;
    }
    file.shutdown().await.map_err(failed)?;
    Ok(total)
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

/// 尽力删掉没用上的文件;在 `limit` 内删不掉就在 `message` 里说明。
async fn clean_up(sftp: &SftpSession, path: &str, message: String, limit: Duration) -> String {
    if remove_leftover(sftp, path, limit).await {
        message
    } else {
        format!("{message};远端可能留下了不完整的文件或名字含 {TEMP_MARK} 的临时文件")
    }
}

/// 在 `limit` 内删掉自己创建的文件;返回它是否确实不在了。
async fn remove_leftover(sftp: &SftpSession, path: &str, limit: Duration) -> bool {
    match tokio::time::timeout(limit, sftp.remove_file(path)).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => has_status(&error, StatusCode::NoSuchFile),
        Err(_) => false,
    }
}

/// 把 `from` 改名为已存在的 `to`。SFTP 自带的 rename 在 OpenSSH 上拒绝覆盖,覆盖要用它的
/// 扩展;没有这个扩展的服务端再试自带的(有的允许覆盖)。绝不先删原文件。
async fn rename_over<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &SftpSession,
    from: &str,
    to: &str,
    open_limit: Duration,
) -> Result<(), String> {
    let Ok(extension) = tokio::time::timeout(open_limit, posix_rename_session(handle)).await else {
        return Err("服务器没有回应替换文件的请求,原文件没有改动".to_string());
    };
    let renamed = match extension {
        Some(session) => posix_rename(&session, from, to).await,
        None => sftp.rename(from, to).await,
    };
    renamed.map_err(|error| match error {
        SftpError::Status(_) => "服务器拒绝替换已有文件,原文件没有改动".to_string(),
        _ => "替换文件时连接中断或超时,原文件可能已被替换,也可能没有".to_string(),
    })
}

/// 高层会话不提供扩展请求,所以另开一条 channel。打不开或服务端没有这个扩展时为 `None`;
/// 自身没有时限,由调用方限制。
async fn posix_rename_session<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
) -> Option<RawSftpSession> {
    let (session, version) = open_raw_sftp_on(handle).await.ok()?;
    version.extensions.get(POSIX_RENAME)?;
    Some(session)
}

async fn posix_rename(session: &RawSftpSession, from: &str, to: &str) -> Result<(), SftpError> {
    // 参数格式与 hardlink 扩展相同:旧路径、新路径两个字符串。
    let paths = HardlinkExtension {
        oldpath: from.to_string(),
        newpath: to.to_string(),
    };
    match session.extended(POSIX_RENAME, paths.try_into()?).await? {
        Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
        Packet::Status(status) => Err(SftpError::Status(status)),
        _ => Err(SftpError::UnexpectedPacket),
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err("SFTP 传输超时".to_string()))
}

fn has_status(error: &SftpError, code: StatusCode) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == code)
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
    use crate::extensions::ssh::test_sftp_server::{self, Quirks};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    /// 不回应的服务端不必让测试等满真实时限。
    const SHORT: WriteLimits = WriteLimits {
        transfer: Duration::from_secs(5),
        open: Duration::from_millis(500),
        cleanup: Duration::from_millis(500),
    };

    pub(super) struct Remote {
        handle: russh::client::Handle<PermissiveHandler>,
        pub(super) sftp: SftpSession,
        /// 按需打开,免得占掉「第一条 channel」。
        raw: tokio::sync::OnceCell<RawSftpSession>,
        pub(super) root: PathBuf,
        _dir: tempfile::TempDir,
    }

    /// 退化成挂起时让测试失败,而不是一直等。
    pub(super) async fn soon<T>(work: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(8), work)
            .await
            .expect("must finish quickly")
    }

    impl Remote {
        pub(super) async fn raw(&self) -> &RawSftpSession {
            let open = async || open_raw_sftp_on(&self.handle).await.unwrap().0;
            self.raw.get_or_init(open).await
        }

        async fn list(&self, path: &Path) -> Result<ListOutcome, String> {
            list_dir(self.raw().await, path.to_str().unwrap()).await
        }

        pub(super) async fn new() -> Self {
            Self::with(Quirks::default()).await
        }

        pub(super) async fn with(quirks: Quirks) -> Self {
            let (_port, handle) = start_with(quirks).await;
            let dir = tempfile::tempdir().unwrap();
            Self {
                sftp: open_sftp_on(&handle).await.unwrap(),
                raw: tokio::sync::OnceCell::new(),
                handle,
                root: dir.path().canonicalize().unwrap(),
                _dir: dir,
            }
        }

        pub(super) fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let path = self.root.join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        async fn read(&self, path: &Path, offset: u64, max: u32) -> Result<ReadOutcome, String> {
            read_text(self.raw().await, path.to_str().unwrap(), offset, max).await
        }

        async fn write(&self, path: &Path, text: &str, overwrite: bool) -> Result<u64, String> {
            write_text(
                &self.handle,
                &self.sftp,
                path.to_str().unwrap(),
                text,
                overwrite,
                SHORT,
            )
            .await
            .map(|outcome| outcome.bytes_written)
        }

        pub(super) fn handle(&self) -> &russh::client::Handle<PermissiveHandler> {
            &self.handle
        }

        pub(super) fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.root).unwrap();
            let mut names: Vec<_> = entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[tokio::test]
    async fn resolve_dir_accepts_only_readable_directories() {
        let remote = Remote::new().await;
        let file = remote.file("a.txt", "x");
        let sftp = remote.raw().await;
        let root = remote.root.to_str().unwrap();
        let resolved = resolve_dir(sftp, root).await.unwrap();
        assert!(resolved["path"].as_str().unwrap().starts_with('/'));
        assert!(resolve_dir(sftp, file.to_str().unwrap()).await.is_err());
        let missing = remote.root.join("missing");
        assert!(resolve_dir(sftp, missing.to_str().unwrap()).await.is_err());
    }

    #[tokio::test]
    async fn list_dir_reports_kinds_sizes_and_times_sorted_by_name() {
        let remote = Remote::new().await;
        let file = remote.file("b.txt", "12345");
        std::fs::create_dir(remote.root.join("c")).unwrap();
        symlink(&file, remote.root.join("a")).unwrap();
        let list = remote.list(&remote.root).await.unwrap();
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
        let error = remote.list(&missing).await;
        assert_eq!(error.unwrap_err(), "远端文件或目录不存在");
    }

    #[test]
    fn list_is_capped_and_marks_truncated() {
        let list = |count: usize| {
            let mut listing = Listing::default();
            let names = [".".to_string(), "..".to_string()];
            let names = names
                .into_iter()
                .chain((0..count).rev().map(|i| format!("{i:05}")));
            for name in names {
                assert!(listing.add(protocol::File::new(name, FileAttributes::empty())));
                assert!(listing.smallest.len() <= 2_000);
            }
            listing.finish()
        };
        let full = list(2_000);
        assert_eq!((full.entries.len(), full.total), (2_000, 2_000));
        assert!(!full.truncated);
        let capped = list(2_001);
        assert_eq!((capped.entries.len(), capped.total), (2_000, 2_001));
        assert!(capped.truncated && !capped.total_is_lower_bound);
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

    async fn remove(remote: &Remote, path: &Path) -> Result<(), String> {
        soon(remove_path(remote.raw().await, path.to_str().unwrap())).await
    }

    #[tokio::test]
    async fn remove_deletes_a_file_and_an_empty_directory() {
        let remote = Remote::new().await;
        let file = remote.file("f", "x");
        let dir = remote.root.join("d");
        std::fs::create_dir(&dir).unwrap();
        remove(&remote, &file).await.unwrap();
        remove(&remote, &dir).await.unwrap();
        assert!(remote.names().is_empty());
    }

    #[tokio::test]
    async fn remove_refuses_a_non_empty_directory() {
        let remote = Remote::new().await;
        let dir = remote.root.join("d");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("inner"), "x").unwrap();
        let error = remove(&remote, &dir).await.unwrap_err();
        assert!(error.contains("目录不为空"), "{error}");
        assert!(dir.join("inner").exists());
    }

    #[tokio::test]
    async fn remove_removes_a_symlink_itself_not_its_target() {
        let remote = Remote::new().await;
        let file = remote.file("f", "keep");
        let dir = remote.root.join("d");
        std::fs::create_dir(&dir).unwrap();
        let link = remote.root.join("link");
        for target in [&file, &dir, &remote.root.join("nowhere")] {
            symlink(target, &link).unwrap();
            remove(&remote, &link).await.unwrap();
            assert_eq!(remote.names(), ["d", "f"]);
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    }

    #[tokio::test]
    async fn remove_missing_path_is_an_error() {
        let remote = Remote::new().await;
        let error = remove(&remote, &remote.root.join("no")).await;
        assert_eq!(error.unwrap_err(), "远端文件或目录不存在");
    }

    #[tokio::test]
    async fn remove_refuses_a_special_file() {
        let remote = Remote::new().await;
        let socket = remote.root.join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(remove(&remote, &socket).await.is_err());
        assert_eq!(remote.names(), ["s"]);
    }

    #[tokio::test]
    async fn overwriting_a_directory_is_refused() {
        let remote = Remote::new().await;
        let dir = remote.root.join("d");
        std::fs::create_dir(&dir).unwrap();
        assert!(remote.write(&dir, "x", true).await.is_err());
        assert_eq!(remote.names(), ["d"]);
    }

    #[tokio::test]
    async fn an_endless_directory_listing_is_cut_at_the_ceiling() {
        let remote = Remote::with(Quirks {
            listing: test_sftp_server::Listing::Endless,
            ..Quirks::default()
        })
        .await;
        let list = soon(remote.list(&remote.root)).await.unwrap();
        assert!(list.truncated && list.total_is_lower_bound);
        assert_eq!((list.entries.len(), list.total), (2_000, 20_000));
        assert_eq!(list.entries[0].name, "000000000");
    }

    #[tokio::test]
    async fn huge_names_are_capped() {
        let remote = Remote::with(Quirks {
            listing: test_sftp_server::Listing::HugeNames,
            ..Quirks::default()
        })
        .await;
        let list = soon(remote.list(&remote.root)).await.unwrap();
        // 4 MiB 名字总量先到顶:300,000 字节的名字只放得下 13 个。
        assert_eq!((list.entries.len(), list.total), (13, 13));
        assert!(list.truncated && list.total_is_lower_bound);
        for entry in &list.entries {
            assert!(entry.name_truncated);
            assert!((510..=512).contains(&entry.name.len()));
            assert!(entry.name.ends_with('中'));
        }
    }

    #[tokio::test]
    async fn a_silent_server_on_the_rename_channel_times_out_and_cleans_up() {
        for remove_hangs in [false, true] {
            let remote = Remote::with(Quirks {
                silent_after_first_channel: true,
                remove_hangs,
                ..Quirks::default()
            })
            .await;
            let path = remote.file("f", "old");
            let error = soon(remote.write(&path, "new", true)).await.unwrap_err();
            assert!(error.contains("原文件没有改动"), "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
            // 连删除也不回应时只能放弃清理,但要说明并照样按时返回。
            assert_eq!(error.contains(TEMP_MARK), remove_hangs, "{error}");
            assert_eq!(remote.names().len(), if remove_hangs { 2 } else { 1 });
        }
    }
}
