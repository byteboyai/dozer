//! 「清除站点数据」的收尾:登记 scope、下次启动在 CEF 打开 profile 之前删掉它的目录。
//!
//! 当场清理(`clear_scope_storage`)只能清到有 cookie 的站点;没有 cookie 又没访问过的站点,
//! localStorage / IndexedDB 要等 bytehost 提供销毁 context 的接口。在那之前用这个办法:
//! 登记 `<state>/browser/cef/pending-wipe.json`,下次启动、CEF 还没碰 profile 时整目录删掉。
//! 计划与取舍见 `docs/superpowers/plans/2026-12-10-cef-c4-pending-wipe.md`。
//!
//! 纯文件系统逻辑,不依赖 CEF。删除不可逆,所以:只认 `global` 与 `project-p<数字>` 两种目录名,
//! 目标必须是 profiles 的直接子目录且不是符号链接;登记文件损坏时什么都不删。

use std::path::Path;

/// 一次 `apply` 的结果,由调用方写日志。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ApplyReport {
    /// 已删除(或本来就不存在)的 scope 目录名。
    pub(crate) wiped: Vec<String>,
    /// 形状不合法或目标不安全而丢弃的登记项(没有删任何东西)。
    pub(crate) dropped: Vec<String>,
    /// 删除失败、保留到下次重试的登记项。
    pub(crate) kept: Vec<String>,
    /// 另一个 Dozer 正在使用这份 profile,整批跳过。
    pub(crate) skipped_in_use: bool,
    /// 登记文件损坏:原样保留,什么都没删。
    pub(crate) corrupt: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct QueueFile {
    scopes: Vec<String>,
}

/// `Ok(None)`:没有登记文件。`Err`:读不了或不是合法 JSON(损坏是证据,不是许可)。
fn read_queue(queue_file: &Path) -> std::io::Result<Option<QueueFile>> {
    match std::fs::read_to_string(queue_file) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 临时文件 + rename;没有剩余登记项时直接删掉文件。
fn write_queue(queue_file: &Path, queue: &QueueFile) -> std::io::Result<()> {
    if queue.scopes.is_empty() {
        return match std::fs::remove_file(queue_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(parent) = queue_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = queue_file.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec(queue).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, queue_file)
}

/// (登记文件, profiles 根目录),都在 `<state>/browser/cef/` 下。
pub(crate) fn paths(data_root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let cef = data_root.join("browser/cef");
    (cef.join("pending-wipe.json"), cef.join("profiles"))
}

/// 面板 scope(`None` = 首页 Global,`Some(id)` = 项目 `p<id>`)对应的 profile 目录名。
pub(crate) fn segment_for_panel_scope(project_id: Option<i64>) -> String {
    use bytehost_browser_cef::core::ProfileScope;
    match project_id {
        None => ProfileScope::Global.storage_segment(),
        Some(id) => ProfileScope::project(format!("p{id}"))
            .expect("p<数字> 是合法的项目 key")
            .storage_segment(),
    }
}

/// 登记一个 scope 目录名(`ProfileScope::storage_segment()` 的结果)。重复登记只留一条。
/// 已有的登记文件损坏时拒绝覆盖。
pub(crate) fn queue(queue_file: &Path, segment: &str) -> std::io::Result<()> {
    let mut queue = read_queue(queue_file)?.unwrap_or_default();
    if !queue.scopes.iter().any(|s| s == segment) {
        queue.scopes.push(segment.to_owned());
    }
    write_queue(queue_file, &queue)
}

/// 只认 `global` 与 `project-p<数字>`(`ProfileScope::storage_segment` 对 Dozer 的两种 scope 的输出)。
fn is_scope_segment(segment: &str) -> bool {
    segment == "global"
        || segment
            .strip_prefix("project-p")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// Chromium 在 user-data 根目录里留一个指向 `<host>-<pid>` 的符号链接 `SingletonLock`。
/// 它指向的进程还活着,说明另一个 Dozer 正在用这份 profile。
fn profile_in_use(profiles_root: &Path, is_alive: &impl Fn(u32) -> bool) -> bool {
    std::fs::read_link(profiles_root.join("SingletonLock"))
        .ok()
        .and_then(|target| {
            target
                .to_string_lossy()
                .rsplit('-')
                .next()
                .and_then(|pid| pid.parse::<u32>().ok())
        })
        .is_some_and(is_alive)
}

/// 生产用的存活判断:`kill -0` 不发信号,只检查进程在不在。
pub(crate) fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// 在 CEF 打开 profile 之前执行登记的删除。`is_alive` 判断 pid 是否还活着(测试里注入)。
pub(crate) fn apply(
    queue_file: &Path,
    profiles_root: &Path,
    is_alive: impl Fn(u32) -> bool,
) -> ApplyReport {
    let mut report = ApplyReport::default();
    let queue = match read_queue(queue_file) {
        Ok(Some(queue)) if !queue.scopes.is_empty() => queue,
        Ok(_) => return report,
        Err(_) => {
            report.corrupt = true;
            return report;
        }
    };
    if profile_in_use(profiles_root, &is_alive) {
        report.skipped_in_use = true;
        return report;
    }
    let mut remaining = QueueFile::default();
    for segment in queue.scopes {
        if !is_scope_segment(&segment) {
            report.dropped.push(segment);
            continue;
        }
        let target = profiles_root.join(&segment);
        match std::fs::symlink_metadata(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => report.wiped.push(segment),
            Err(_) => {
                remaining.scopes.push(segment.clone());
                report.kept.push(segment);
            }
            // 符号链接或普通文件:不是 CEF 建的 scope 目录,不碰。
            Ok(meta) if !meta.is_dir() => report.dropped.push(segment),
            Ok(_) => match std::fs::remove_dir_all(&target) {
                Ok(()) => report.wiped.push(segment),
                Err(_) => {
                    remaining.scopes.push(segment.clone());
                    report.kept.push(segment);
                }
            },
        }
    }
    // 写回失败只会让已处理的项下次再走一遍(都是幂等的),不影响启动。
    let _ = write_queue(queue_file, &remaining);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        queue_file: std::path::PathBuf,
        profiles: std::path::PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let cef = dir.path().join("browser/cef");
        let profiles = cef.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        Fixture {
            queue_file: cef.join("pending-wipe.json"),
            profiles,
            _dir: dir,
        }
    }

    fn scope_dir(f: &Fixture, name: &str) -> std::path::PathBuf {
        let dir = f.profiles.join(name);
        std::fs::create_dir_all(dir.join("cache/Local Storage")).unwrap();
        std::fs::write(dir.join("cache/Local Storage/data"), b"x").unwrap();
        dir
    }

    fn queued(f: &Fixture) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(&f.queue_file) else {
            return Vec::new();
        };
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    fn never_alive(_: u32) -> bool {
        false
    }

    #[test]
    fn queueing_twice_keeps_one_entry_and_distinct_scopes_both() {
        let f = fixture();
        queue(&f.queue_file, "project-p7").unwrap();
        queue(&f.queue_file, "project-p7").unwrap();
        queue(&f.queue_file, "global").unwrap();
        assert_eq!(queued(&f), vec!["project-p7", "global"]);
    }

    #[test]
    fn apply_deletes_only_the_queued_scope_and_empties_the_queue() {
        let f = fixture();
        let p7 = scope_dir(&f, "project-p7");
        let p8 = scope_dir(&f, "project-p8");
        let system = scope_dir(&f, "system");
        let marker = f.profiles.join(".dozer-profile.json");
        std::fs::write(&marker, b"{}").unwrap();
        queue(&f.queue_file, "project-p7").unwrap();

        let report = apply(&f.queue_file, &f.profiles, never_alive);

        assert_eq!(report.wiped, vec!["project-p7"]);
        assert!(!p7.exists());
        assert!(p8.exists() && system.exists() && marker.exists());
        assert!(queued(&f).is_empty());
    }

    #[test]
    fn apply_refuses_shapes_that_are_not_a_scope_directory() {
        let f = fixture();
        let system = scope_dir(&f, "system");
        let outside = f._dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        for bad in [
            "system",
            "",
            "..",
            "../outside",
            "project-p7/..",
            "project-p",
            "project-px",
            "global/cache",
        ] {
            queue(&f.queue_file, bad).unwrap();
        }
        let report = apply(&f.queue_file, &f.profiles, never_alive);
        assert!(report.wiped.is_empty());
        assert_eq!(report.dropped.len(), 8);
        assert!(system.exists() && outside.exists());
        assert!(queued(&f).is_empty());
    }

    #[test]
    fn apply_does_not_follow_a_symlinked_scope_directory() {
        let f = fixture();
        let outside = f._dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, f.profiles.join("project-p7")).unwrap();
        queue(&f.queue_file, "project-p7").unwrap();

        let report = apply(&f.queue_file, &f.profiles, never_alive);

        assert_eq!(report.dropped, vec!["project-p7"]);
        assert!(outside.join("keep").exists());
    }

    #[test]
    fn a_missing_directory_counts_as_done() {
        let f = fixture();
        queue(&f.queue_file, "global").unwrap();
        let report = apply(&f.queue_file, &f.profiles, never_alive);
        assert_eq!(report.wiped, vec!["global"]);
        assert!(queued(&f).is_empty());
    }

    #[test]
    fn a_directory_that_cannot_be_deleted_stays_queued_for_next_time() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let p7 = scope_dir(&f, "project-p7");
        let locked = p7.join("cache");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        queue(&f.queue_file, "project-p7").unwrap();

        let report = apply(&f.queue_file, &f.profiles, never_alive);

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(report.kept, vec!["project-p7"]);
        assert_eq!(queued(&f), vec!["project-p7"]);
    }

    #[test]
    fn a_corrupt_queue_file_deletes_nothing_and_is_left_alone() {
        let f = fixture();
        let p7 = scope_dir(&f, "project-p7");
        std::fs::write(&f.queue_file, b"{not json").unwrap();

        let report = apply(&f.queue_file, &f.profiles, never_alive);

        assert!(report.corrupt);
        assert!(p7.exists());
        assert_eq!(std::fs::read(&f.queue_file).unwrap(), b"{not json");
    }

    #[test]
    fn a_profile_in_use_by_a_live_process_is_not_touched() {
        let f = fixture();
        let p7 = scope_dir(&f, "project-p7");
        std::os::unix::fs::symlink("myhost-4242", f.profiles.join("SingletonLock")).unwrap();
        queue(&f.queue_file, "project-p7").unwrap();

        let report = apply(&f.queue_file, &f.profiles, |pid| pid == 4242);

        assert!(report.skipped_in_use);
        assert!(p7.exists());
        assert_eq!(queued(&f), vec!["project-p7"]);
    }

    /// 登记的名字必须和 bytehost 实际建出来的目录名一致,否则「登记了却删不到」会悄悄发生。
    #[test]
    fn segments_match_the_directories_the_runtime_creates() {
        use bytehost_browser_cef::runtime::profile_dir_for;
        let data = Path::new("/tmp/dozer-data");
        for (project_id, expected) in [(None, "global"), (Some(7), "project-p7")] {
            let segment = segment_for_panel_scope(project_id);
            assert_eq!(segment, expected);
            assert!(is_scope_segment(&segment));
            let (_, profiles_root) = paths(data);
            let scope = match project_id {
                None => bytehost_browser_cef::core::ProfileScope::Global,
                Some(id) => {
                    bytehost_browser_cef::core::ProfileScope::project(format!("p{id}")).unwrap()
                }
            };
            assert_eq!(profile_dir_for(data, &scope), profiles_root.join(&segment));
        }
    }

    #[test]
    fn this_process_counts_as_alive_and_an_unused_pid_does_not() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(4_000_000));
    }

    #[test]
    fn a_stale_singleton_lock_does_not_block_the_wipe() {
        let f = fixture();
        let p7 = scope_dir(&f, "project-p7");
        std::os::unix::fs::symlink("myhost-4242", f.profiles.join("SingletonLock")).unwrap();
        queue(&f.queue_file, "project-p7").unwrap();

        let report = apply(&f.queue_file, &f.profiles, never_alive);

        assert!(!report.skipped_in_use);
        assert!(!p7.exists());
    }
}
