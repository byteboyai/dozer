//! 「允许 agent 自动执行」的信任库:哪台主机的**哪份配置**被用户放行过。
//!
//! 存在用户级状态目录而不是项目目录:能改项目文件的 agent(或克隆来的仓库)否则
//! 可以自己批准自己。`SshHost::agent_auto_approve` 只由 [`TrustStore::apply`] 写。

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::key_file::is_inside;
use super::{AuthMethod, LOG, SshHost};

/// 版本 1 的信任是在"独立通道、登录身份"语义下授予的,现在一律作废(重新询问)。
const VERSION: u32 = 2;

/// 主机配置的指纹:信任按它记录,审批框展示的是哪台主机也按它核对
/// (`ApprovalAsk::bound`)。不含名称与凭据;私钥的配置路径与解析到的文件各以 SHA-256
/// 摘要出现——换了钥匙就是换了身份,但路径本身不进消息与日志。用 JSON 数组编码,
/// 字段内容不会互相串位。
pub(crate) fn host_fingerprint(host: &SshHost) -> String {
    let digest = |path: &str| format!("{:x}", Sha256::digest(path));
    let (auth, configured_key, resolved_key) = match &host.auth {
        AuthMethod::Password => ("password", String::new(), String::new()),
        AuthMethod::PrivateKey { key_path } => (
            "private_key",
            digest(key_path),
            match &host.resolved_key {
                Some(key) => digest(&key.path),
                None => "unresolved".to_string(),
            },
        ),
    };
    serde_json::json!([
        host.id,
        host.host,
        host.port,
        host.username,
        auth,
        configured_key,
        resolved_key
    ])
    .to_string()
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    project_id: i64,
    host_id: String,
    fingerprint: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct TrustFile {
    version: u32,
    entries: Vec<Entry>,
}

/// 读到的内容。文件不存在是 `Valid(空)`。
enum Loaded {
    Valid(Vec<Entry>),
    /// 读得出但不是合法的信任文件:全不信任,下一次显式修改时整份重写。
    Corrupt,
}

/// 信任文件的句柄。不缓存内容,每次操作都读文件。
#[derive(Debug, Clone)]
pub(crate) struct TrustStore {
    path: PathBuf,
}

impl TrustStore {
    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// 生产位置。测试一律用 [`TrustStore::at`] 指向临时目录。
    pub(crate) fn in_state_dir() -> Self {
        Self::at(dozer_core::paths::state_dir().join("ssh_agent_trust.json"))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// 信任文件确定在项目目录之外才返回自己。落在里面(如把 `$HOME` 当项目打开)时,
    /// 项目里的 agent 能伪造条目;任一路径无法规范化也按里面处理。
    ///
    /// 剩余风险:能写整个 `$HOME` 的 agent 仍可替**别的**项目伪造信任,或直接改
    /// known_hosts 与 shell 启动文件,这里挡不住。
    pub(super) fn outside_of(self, project_root: &Path) -> Option<Self> {
        // 文件可能尚不存在,取最近的已存在祖先。用 lstat 判断存在:悬空的符号链接算
        // 存在,随后规范化失败而被拒。
        let existing = self
            .path
            .ancestors()
            .find(|path| {
                !matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
            })?;
        let location = existing.canonicalize().ok()?;
        (!is_inside(project_root, &location)).then_some(self)
    }

    fn load(&self) -> io::Result<Loaded> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Loaded::Valid(Vec::new())),
            Err(e) => return Err(e),
        };
        Ok(match serde_json::from_slice::<TrustFile>(&bytes) {
            Ok(file) if file.version == VERSION => Loaded::Valid(file.entries),
            // 旧版本不是损坏:当作空的,下次授予时整份换成新版本。
            Ok(file) if file.version < VERSION => Loaded::Valid(Vec::new()),
            _ => Loaded::Corrupt,
        })
    }

    /// 供判定用:读不了或内容损坏都当作没有任何信任,且不动文件。
    fn trusted_entries(&self) -> Vec<Entry> {
        match self.load() {
            Ok(Loaded::Valid(entries)) => entries,
            Ok(Loaded::Corrupt) => {
                dozer_core::log_warn!(LOG, "SSH 自动放行信任文件已损坏,按全部不信任处理");
                Vec::new()
            }
            Err(error) => {
                dozer_core::log_warn!(LOG, %error, "读取 SSH 自动放行信任文件失败,按全部不信任处理");
                Vec::new()
            }
        }
    }

    pub(crate) fn is_trusted(&self, project_id: i64, host_id: &str, fingerprint: &str) -> bool {
        contains(&self.trusted_entries(), project_id, host_id, fingerprint)
    }

    /// 按信任库重设每台主机的 `agent_auto_approve`。该字段只在这里被写。
    pub(super) fn apply(&self, project_id: i64, hosts: &mut [SshHost]) {
        let entries = self.trusted_entries();
        for host in hosts {
            host.agent_auto_approve = host.key_allows_trust()
                && contains(&entries, project_id, &host.id, &host_fingerprint(host));
        }
    }

    /// 按用户的选择记下或清掉这台主机当前配置的信任;私钥不允许放行的
    /// ([`SshHost::key_allows_trust`])只会清掉。
    pub(super) fn record(&self, project_id: i64, host: &SshHost, trusted: bool) -> io::Result<()> {
        let trusted = trusted && host.key_allows_trust();
        self.set_trusted(project_id, &host.id, &host_fingerprint(host), trusted)
    }

    /// 一台主机最多一条记录:`trusted` 时换成这份指纹,否则不论指纹一律清掉。
    ///
    /// 不检查私钥,所以生产代码一律走 [`Self::record`]。
    pub(crate) fn set_trusted(
        &self,
        project_id: i64,
        host_id: &str,
        fingerprint: &str,
        trusted: bool,
    ) -> io::Result<()> {
        let wanted = trusted.then(|| Entry {
            project_id,
            host_id: host_id.to_string(),
            fingerprint: fingerprint.to_string(),
        });
        self.replace(project_id, host_id, wanted)
    }

    pub(crate) fn forget_host(&self, project_id: i64, host_id: &str) -> io::Result<()> {
        self.replace(project_id, host_id, None)
    }

    /// 内容不变就不写。读不了(权限、IO)时返回错误而不是覆盖,免得丢掉其它主机的记录。
    fn replace(&self, project_id: i64, host_id: &str, wanted: Option<Entry>) -> io::Result<()> {
        let (mut entries, corrupt) = match self.load()? {
            Loaded::Valid(entries) => (entries, false),
            Loaded::Corrupt => (Vec::new(), true),
        };
        let is_this_host = |e: &Entry| e.project_id == project_id && e.host_id == host_id;
        if !corrupt
            && entries
                .iter()
                .filter(|e| is_this_host(e))
                .eq(wanted.as_ref())
        {
            return Ok(());
        }
        entries.retain(|e| !is_this_host(e));
        entries.extend(wanted);
        let file = TrustFile {
            version: VERSION,
            entries,
        };
        write_private_atomic(&self.path, &serde_json::to_vec_pretty(&file)?)
    }
}

fn contains(entries: &[Entry], project_id: i64, host_id: &str, fingerprint: &str) -> bool {
    entries
        .iter()
        .any(|e| e.project_id == project_id && e.host_id == host_id && e.fingerprint == fingerprint)
}

/// 同目录临时文件(0600)写完并 fsync 后改名替换。
fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &tempfile::TempDir) -> TrustStore {
        TrustStore::at(dir.path().join("state").join("trust.json"))
    }

    #[test]
    fn a_missing_trust_file_means_nothing_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        assert!(!store.is_trusted(1, "h", "fp"));
        store.forget_host(1, "h").unwrap();
        store.set_trusted(1, "h", "fp", false).unwrap();
        assert!(!store.path.exists(), "nothing to record, nothing written");
    }

    #[test]
    fn trust_is_per_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        store.set_trusted(1, "h", "fp", true).unwrap();
        assert!(store.is_trusted(1, "h", "fp"));
        assert!(!store.is_trusted(2, "h", "fp"));
        store.set_trusted(2, "h", "fp", true).unwrap();
        store.forget_host(1, "h").unwrap();
        assert!(!store.is_trusted(1, "h", "fp"));
        assert!(store.is_trusted(2, "h", "fp"));
    }

    #[test]
    fn a_host_has_one_trusted_configuration_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        store.set_trusted(1, "h", "old", true).unwrap();
        store.set_trusted(1, "other", "fp", true).unwrap();
        store.set_trusted(1, "h", "new", true).unwrap();
        assert!(!store.is_trusted(1, "h", "old"));
        assert!(store.is_trusted(1, "h", "new"));
        // 关闭不看指纹。
        store.set_trusted(1, "h", "whatever", false).unwrap();
        assert!(!store.is_trusted(1, "h", "new"));
        assert!(store.is_trusted(1, "other", "fp"));
    }

    #[cfg(unix)]
    #[test]
    fn trust_file_is_written_atomically_with_private_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let mode = || std::fs::metadata(&store.path).unwrap().permissions().mode() & 0o777;
        store.set_trusted(1, "h", "fp", true).unwrap();
        assert_eq!(mode(), 0o600);

        // 权限被放宽过的旧文件:换成新文件(inode 变了 = 改名替换,不是原地改写)。
        std::fs::set_permissions(&store.path, std::fs::Permissions::from_mode(0o644)).unwrap();
        // 硬链接留住旧 inode,免得被复用。
        let old = dir.path().join("old");
        std::fs::hard_link(&store.path, &old).unwrap();
        store.set_trusted(1, "h2", "fp", true).unwrap();
        assert_eq!(mode(), 0o600);
        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        assert_ne!(inode(&old), inode(&store.path));

        let names: Vec<_> = std::fs::read_dir(store.path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["trust.json"], "no temporary file left behind");
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        // 目标是非空目录:读失败,改名也不可能成功。
        let target = dir.path().join("trust.json");
        std::fs::create_dir_all(target.join("x")).unwrap();
        assert!(
            TrustStore::at(target.clone())
                .set_trusted(1, "h", "fp", true)
                .is_err()
        );
        assert!(write_private_atomic(&target, b"{}").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// 版本 1 的信任是对"另开独立通道执行"给的;现在命令敲进用户终端,权限更大。
    #[test]
    fn version_1_trust_entries_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::at(dir.path().join("trust.json"));
        let old = r#"{"version":1,"entries":[{"project_id":1,"host_id":"h","fingerprint":"fp"},{"project_id":1,"host_id":"other","fingerprint":"fp"}]}"#;
        std::fs::write(&store.path, old).unwrap();
        assert!(!store.is_trusted(1, "h", "fp"));
        store.set_trusted(1, "h", "fp", true).unwrap();
        let text = std::fs::read_to_string(&store.path).unwrap();
        assert!(text.contains("\"version\": 2"), "{text}");
        assert!(!text.contains("other"), "{text}");
        assert!(store.is_trusted(1, "h", "fp"));
    }

    #[test]
    fn a_corrupt_trust_file_means_nothing_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let entry = r#"{"project_id":1,"host_id":"h","fingerprint":"fp"}"#;
        let contents = [
            "not json".to_string(),
            String::new(),
            format!("[{entry}]"),
            format!(r#"{{"version":99,"entries":[{entry}]}}"#),
            format!(r#"{{"entries":[{entry}]}}"#),
            // `.dozer/ssh_hosts.json` 若是指向信任文件的符号链接,保存主机会写成这样。
            r#"[{"id":"h","name":"n","host":"x","port":22,"username":"u","auth":"Password"}]"#
                .to_string(),
        ];
        for content in contents {
            let store = TrustStore::at(dir.path().join("trust.json"));
            std::fs::write(&store.path, &content).unwrap();
            assert!(!store.is_trusted(1, "h", "fp"), "{content}");
            assert_eq!(std::fs::read_to_string(&store.path).unwrap(), content);
            // 显式修改时重写成合法文件。
            store.set_trusted(1, "new", "fp", true).unwrap();
            assert!(store.is_trusted(1, "new", "fp"));
            assert!(!store.is_trusted(1, "h", "fp"));
            // 关闭一台主机同样会把损坏的文件换成合法的。
            std::fs::write(&store.path, &content).unwrap();
            store.forget_host(1, "h").unwrap();
            assert!(matches!(store.load(), Ok(Loaded::Valid(e)) if e.is_empty()));
        }
    }
}
