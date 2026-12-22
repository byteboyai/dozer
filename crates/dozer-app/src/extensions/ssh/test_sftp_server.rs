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
}

pub(super) struct SftpServer {
    quirks: Quirks,
    files: HashMap<String, std::fs::File>,
    /// 目录句柄 → 还没发出去的条目。
    dirs: HashMap<String, Vec<File>>,
    next_handle: u32,
}

impl SftpServer {
    pub(super) fn new(quirks: Quirks) -> Self {
        Self {
            quirks,
            files: HashMap::new(),
            dirs: HashMap::new(),
            next_handle: 0,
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
        let mut data = vec![0; len as usize];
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
        if self.quirks.writes_fail {
            return Err(StatusCode::Failure);
        }
        self.file(&handle)?
            .write_all_at(&data, offset)
            .map_err(code)?;
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let attrs = attributes(Path::new(&path).symlink_metadata().map_err(code)?);
        Ok(Attrs { id, attrs })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let attrs = attributes(Path::new(&path).metadata().map_err(code)?);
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
        let left = self.dirs.get_mut(&handle).ok_or(StatusCode::Failure)?;
        if left.is_empty() {
            return Err(StatusCode::Eof);
        }
        let files = left.drain(..left.len().min(100)).collect();
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusCode> {
        std::fs::remove_file(filename).map_err(code)?;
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
