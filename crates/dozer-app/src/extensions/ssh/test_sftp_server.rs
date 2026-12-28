//! 测试用的 SFTP 服务端:直接读写本机真实路径(测试只给它临时目录),语义照 OpenSSH——
//! 普通 `rename` 不覆盖已有文件,覆盖要用 `posix-rename@openssh.com`。

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, Status, StatusCode, Version,
};

const POSIX_RENAME: &str = "posix-rename@openssh.com";

/// 让服务端偏离正常行为的开关。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Quirks {
    pub(super) no_posix_rename: bool,
    /// 写入一律失败(磁盘已满)。
    pub(super) writes_fail: bool,
    /// 写入请求永远不回应。
    pub(super) writes_hang: bool,
    /// `lstat` 一律说不存在(文件在查看之后才出现)。
    pub(super) lstat_finds_nothing: bool,
    /// `stat` 报告的大小,不管文件实际多大。
    pub(super) claimed_size: Option<u64>,
    /// `read` 总有数据,从不结束。
    pub(super) endless_reads: bool,
    /// 读取请求永远不回应。
    pub(super) reads_hang: bool,
    /// `read` 返回的数据比请求的长。
    pub(super) over_reads: bool,
    pub(super) listing: Listing,
    /// 第一条 channel 之后的打开请求永远不回应(连接照常)。
    pub(super) silent_after_first_channel: bool,
    /// 删除请求永远不回应。
    pub(super) remove_hangs: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(super) enum Listing {
    #[default]
    Real,
    /// 每次都有新条目,从不结束。
    Endless,
    /// 30 个条目,每个名字 300,000 字节。
    HugeNames,
}

pub(super) struct SftpServer {
    quirks: Quirks,
    files: HashMap<String, std::fs::File>,
    /// 目录句柄 → 还没发出去的条目。
    dirs: HashMap<String, Vec<File>>,
    next_handle: u32,
    /// 已编造的目录条目数。
    made_up: usize,
}

impl SftpServer {
    pub(super) fn new(quirks: Quirks) -> Self {
        Self {
            quirks,
            files: HashMap::new(),
            dirs: HashMap::new(),
            next_handle: 0,
            made_up: 0,
        }
    }

    fn handle(&mut self) -> String {
        self.next_handle += 1;
        self.next_handle.to_string()
    }

    fn file(&self, handle: &str) -> Result<&std::fs::File, StatusCode> {
        self.files.get(handle).ok_or(StatusCode::Failure)
    }
}

fn code(error: io::Error) -> StatusCode {
    match error.kind() {
        io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

fn attributes(metadata: std::fs::Metadata) -> FileAttributes {
    FileAttributes {
        size: Some(metadata.len()),
        uid: Some(metadata.uid()),
        gid: Some(metadata.gid()),
        permissions: Some(metadata.mode()),
        atime: Some(metadata.atime() as u32),
        mtime: Some(metadata.mtime() as u32),
        ..FileAttributes::empty()
    }
}

/// 两个连续的 SSH 字符串(4 字节大端长度 + 内容)。
fn two_strings(data: &[u8]) -> Option<(String, String)> {
    let one = |data: &[u8]| -> Option<(String, usize)> {
        let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let text = String::from_utf8(data.get(4..4 + len)?.to_vec()).ok()?;
        Some((text, 4 + len))
    };
    let (first, used) = one(data)?;
    let (second, _) = one(&data[used..])?;
    Some((first, second))
}

impl russh_sftp::server::Handler for SftpServer {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, StatusCode> {
        let mut version = Version::new();
        if !self.quirks.no_posix_rename {
            version.extensions.insert(POSIX_RENAME.into(), "1".into());
        }
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let file = std::fs::OpenOptions::from(pflags)
            .mode(attrs.permissions.unwrap_or(0o666))
            .open(filename)
            .map_err(code)?;
        let handle = self.handle();
        self.files.insert(handle.clone(), file);
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusCode> {
        self.files.remove(&handle);
        self.dirs.remove(&handle);
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        if self.quirks.reads_hang {
            std::future::pending::<()>().await;
        }
        if self.quirks.endless_reads {
            let data = vec![b'x'; len as usize];
            return Ok(Data { id, data });
        }
        let mut data = vec![0; len as usize];
        if self.quirks.over_reads {
            let data = vec![b'x'; len as usize + 10];
            return Ok(Data { id, data });
        }
        let read = self
            .file(&handle)?
            .read_at(&mut data, offset)
            .map_err(code)?;
        if read == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(read);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        if self.quirks.writes_hang {
            std::future::pending::<()>().await;
        }
        if self.quirks.writes_fail {
            return Err(StatusCode::Failure);
        }
        self.file(&handle)?
            .write_all_at(&data, offset)
            .map_err(code)?;
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        if self.quirks.lstat_finds_nothing {
            return Err(StatusCode::NoSuchFile);
        }
        let attrs = attributes(Path::new(&path).symlink_metadata().map_err(code)?);
        Ok(Attrs { id, attrs })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let mut attrs = attributes(Path::new(&path).metadata().map_err(code)?);
        attrs.size = self.quirks.claimed_size.or(attrs.size);
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        let attrs = attributes(self.file(&handle)?.metadata().map_err(code)?);
        Ok(Attrs { id, attrs })
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let file = self.file(&handle)?;
        if let Some(mode) = attrs.permissions {
            file.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))
                .map_err(code)?;
        }
        if attrs.uid.is_some() || attrs.gid.is_some() {
            std::os::unix::fs::fchown(file, attrs.uid, attrs.gid).map_err(code)?;
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        let mut entries = vec![
            File::new(".", FileAttributes::dummy()),
            File::new("..", FileAttributes::dummy()),
        ];
        for entry in std::fs::read_dir(path).map_err(code)? {
            let entry = entry.map_err(code)?;
            // `DirEntry::metadata` 不跟随符号链接,与 OpenSSH 的 readdir 一致。
            let attrs = attributes(entry.metadata().map_err(code)?);
            entries.push(File::new(entry.file_name().to_string_lossy(), attrs));
        }
        let handle = self.handle();
        self.dirs.insert(handle.clone(), entries);
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
        let made_up = |name: String| File::new(name, FileAttributes::empty());
        let sent = self.made_up;
        match self.quirks.listing {
            Listing::Real => {}
            Listing::Endless => {
                self.made_up += 100;
                let files = (sent..self.made_up).map(|i| made_up(format!("{i:09}")));
                let files = files.collect();
                return Ok(Name { id, files });
            }
            Listing::HugeNames if sent == 30 => return Err(StatusCode::Eof),
            Listing::HugeNames => {
                self.made_up += 1;
                let files = vec![made_up(format!("{sent:03}{}", "\u{4e2d}".repeat(99_999)))];
                return Ok(Name { id, files });
            }
        }
        let left = self.dirs.get_mut(&handle).ok_or(StatusCode::Failure)?;
        if left.is_empty() {
            return Err(StatusCode::Eof);
        }
        let files = left.drain(..left.len().min(100)).collect();
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusCode> {
        if self.quirks.remove_hangs {
            std::future::pending::<()>().await;
        }
        std::fs::remove_file(filename).map_err(code)?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        std::fs::create_dir(path).map_err(code)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        std::fs::remove_dir(path).map_err(code)?;
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let real = Path::new(&path).canonicalize().map_err(code)?;
        let files = vec![File::dummy(real.to_string_lossy())];
        Ok(Name { id, files })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, StatusCode> {
        if Path::new(&newpath).symlink_metadata().is_ok() {
            return Err(StatusCode::Failure);
        }
        std::fs::rename(oldpath, newpath).map_err(code)?;
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, StatusCode> {
        if request != POSIX_RENAME || self.quirks.no_posix_rename {
            return Err(StatusCode::OpUnsupported);
        }
        let (from, to) = two_strings(&data).ok_or(StatusCode::BadMessage)?;
        std::fs::rename(from, to).map_err(code)?;
        Ok(ok(id).into())
    }
}
