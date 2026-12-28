//! 用户批准的是哪个本地文件,传的就必须是哪个:等待审批期间与执行之前的各种替换。

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, CapabilityStatus,
};

use super::action::run_action;
use super::dispatch::{HostLimiter, Job, prepare_job, run_job};
use super::gate::decide_for;
use super::lookup::{bind_terminal, join_bound, split_bound};
use super::test_support::*;
use crate::approval::Decision;
use crate::extensions::ssh::SshHost;
use crate::extensions::ssh::test_server::start_and_connect;
use crate::extensions::ssh::trust::host_fingerprint;

const CHANGED: &str = "本地文件在等待审批期间被替换或改动,没有传输";

/// 项目里有 `report.txt`、不该被传走的 `.env`,以及目录 `docs` 与 `other`。
struct Case {
    project: Project,
    remote: tempfile::TempDir,
    request: CapabilityRequest,
}

impl Case {
    fn new(capability: &str, local: &str) -> Self {
        let project = Project::new();
        for dir in ["docs", "other"] {
            std::fs::create_dir(project.root().join(dir)).unwrap();
        }
        std::fs::write(project.root().join("report.txt"), "hello").unwrap();
        std::fs::write(project.root().join(".env"), "SECRET=1").unwrap();
        let remote = tempfile::tempdir().unwrap();
        let remote_path = remote.path().join("r");
        let mut args = serde_json::json!({ "local_path": local, "remote_path": remote_path });
        if capability == "ssh_sftp_download" {
            std::fs::write(&remote_path, "remote").unwrap();
        }
        args["host"] = "web".into();
        Self {
            request: sftp_request(capability, args),
            project,
            remote,
        }
    }

    fn upload() -> Self {
        Self::new("ssh_sftp_upload", "report.txt")
    }

    fn download() -> Self {
        Self::new("ssh_sftp_download", "docs/new")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.project.root().join(name)
    }

    fn decide(&self, host: SshHost, bound: Option<&str>) -> Decision {
        let scope = &self.project.scope;
        decide_for(
            &self.request,
            Some(&[host]),
            true,
            scope,
            "zh-CN",
            bound,
            &|_| Some(1),
        )
    }

    /// 用户看过并批准时的绑定。
    fn approved(&self) -> String {
        let ask = expect_ask(self.decide(host("a1", "web"), None));
        ask.bound.expect("a binding")
    }

    fn prepare(&self, bound: &str) -> Result<Job<()>, String> {
        let hosts = [host("a1", "web")];
        let links = linked_forever(&hosts);
        prepare_job(
            &self.request,
            &hosts,
            &self.project.scope,
            Some(bound),
            0,
            &links.live,
        )
    }

    /// 没有任务就不会有连接。
    fn assert_changed(&self, bound: &str) {
        match self.prepare(bound) {
            Ok(_) => panic!("a swapped file was accepted"),
            Err(message) => assert_eq!(message, CHANGED),
        }
    }

    /// 真的执行;`before_open` 在任务准备好、连接已建立、本地文件还没打开时运行。
    async fn run(&self, job: Job<()>, before_open: impl FnOnce(&Self)) -> CapabilityResult {
        let (_port, handle) = start_and_connect().await;
        let running = async || {
            Ok::<_, String>(CapabilityResult {
                request_id: "r".into(),
                status: CapabilityStatus::Running,
                value: None,
                error: None,
            })
        };
        let run = async |_, action| {
            before_open(self);
            run_action(&handle, action).await
        };
        run_job(job, &HostLimiter::default(), running, run)
            .await
            .expect("exactly one result")
    }

    fn uploaded(&self) -> Option<String> {
        std::fs::read_to_string(self.remote.path().join("r")).ok()
    }
}

/// 趁人不注意换掉本地文件的一种办法。
type Swap = fn(&Case);

fn to_symlink(case: &Case) {
    std::fs::remove_file(case.path("report.txt")).unwrap();
    symlink(case.path(".env"), case.path("report.txt")).unwrap();
}

/// 两个文件同时存在过,所以 inode 一定不同。
fn to_other_file(case: &Case) {
    std::fs::rename(case.path(".env"), case.path("report.txt")).unwrap();
}

fn to_hard_link(case: &Case) {
    std::fs::remove_file(case.path("report.txt")).unwrap();
    std::fs::hard_link(case.path(".env"), case.path("report.txt")).unwrap();
}

fn parent_to_other_directory(case: &Case) {
    std::fs::rename(case.path("docs"), case.path("moved")).unwrap();
    std::fs::rename(case.path("other"), case.path("docs")).unwrap();
}

fn parent_to_symlink(case: &Case) {
    std::fs::rename(case.path("docs"), case.path("moved")).unwrap();
    symlink(case.path("other"), case.path("docs")).unwrap();
}

fn swapped_while_waiting(case: Case, swap: Swap) {
    let bound = case.approved();
    assert!(case.prepare(&bound).is_ok(), "nothing changed yet");
    swap(&case);
    case.assert_changed(&bound);
}

#[test]
fn an_upload_source_swapped_for_a_symlink_to_another_file_fails_before_connecting() {
    swapped_while_waiting(Case::upload(), to_symlink);
}

#[test]
fn an_upload_source_swapped_for_a_different_regular_file_fails_before_connecting() {
    swapped_while_waiting(Case::upload(), to_other_file);
}

#[test]
fn an_upload_source_swapped_for_a_hard_link_fails_before_connecting() {
    swapped_while_waiting(Case::upload(), to_hard_link);
}

#[test]
fn a_download_destination_parent_swapped_for_another_in_project_directory_fails_before_connecting()
{
    swapped_while_waiting(Case::download(), parent_to_other_directory);
}

#[test]
fn a_download_destination_parent_replaced_by_a_symlink_fails_before_connecting() {
    swapped_while_waiting(Case::download(), parent_to_symlink);
}

#[test]
fn an_upload_source_with_more_than_one_link_is_refused_before_asking() {
    let case = Case::upload();
    std::fs::hard_link(case.path("report.txt"), case.path("second")).unwrap();
    for host in [host("a1", "web"), auto_host("a1", "web")] {
        match case.decide(host, None) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(message.contains("复制"), "{message}");
                assert!(!message.contains("report"), "{message}");
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }
}

/// 评审给出的复现:以 `report.txt` 的名义批准,实际内容却来自 `.env`。
#[tokio::test]
async fn the_bytes_of_a_file_swapped_in_after_approval_never_reach_the_server() {
    let case = Case::upload();
    let bound = case.approved();
    to_symlink(&case);
    if let Ok(job) = case.prepare(&bound) {
        case.run(job, |_| {}).await;
    }
    assert_eq!(case.uploaded(), None);
}

#[tokio::test]
async fn a_source_swapped_between_prepare_and_open_is_refused_by_the_fstat_identity() {
    let second_link = |case: &Case| {
        std::fs::hard_link(case.path("report.txt"), case.path("second")).unwrap();
    };
    // 同一个 inode 多出一个链接:身份没变,只有链接数规则能拦住;其余都是身份变了。
    const MULTI_LINK: &str = "本地文件有多个硬链接,不能直接上传;请先复制一份,再上传副本";
    let swaps: [(Swap, &str); 4] = [
        (to_symlink, CHANGED),
        (to_other_file, CHANGED),
        (to_hard_link, CHANGED),
        (second_link, MULTI_LINK),
    ];
    for (swap, expected) in swaps {
        let case = Case::upload();
        let job = case.prepare(&case.approved()).unwrap();
        let result = case.run(job, swap).await;
        assert_eq!(result.error.expect("a failure").message, expected);
        assert_eq!(case.uploaded(), None);
    }
    let case = Case::upload();
    let job = case.prepare(&case.approved()).unwrap();
    assert!(case.run(job, |_| {}).await.error.is_none());
    assert_eq!(case.uploaded().as_deref(), Some("hello"));
}

#[tokio::test]
async fn a_destination_swapped_between_prepare_and_open_is_refused() {
    let swaps: [Swap; 2] = [parent_to_other_directory, parent_to_symlink];
    for swap in swaps {
        let case = Case::download();
        let job = case.prepare(&case.approved()).unwrap();
        let result = case.run(job, swap).await;
        assert_eq!(result.error.expect("a failure").message, CHANGED);
        for dir in ["moved", "docs"] {
            assert_eq!(std::fs::read_dir(case.path(dir)).unwrap().count(), 0);
        }
    }
}

#[test]
fn the_remember_re_decision_passes_the_local_part_too() {
    let cases: [(Case, Swap); 4] = [
        (Case::upload(), to_symlink),
        (Case::upload(), to_other_file),
        (Case::download(), parent_to_other_directory),
        (Case::download(), parent_to_symlink),
    ];
    for (case, swap) in cases {
        let bound = case.approved();
        let again = |case: &Case| case.decide(auto_host("a1", "web"), Some(&bound));
        assert!(matches!(again(&case), Decision::Auto));
        swap(&case);
        // 不是 `Auto`,所以继续等用户,见 `approval::newly_auto`。
        assert!(matches!(
            again(&case),
            Decision::Fail(CapabilityErrorClass::InvalidParams, _)
        ));
    }
}

#[test]
fn bound_keeps_the_host_part_separable_and_exact() {
    let mut odd = host("a1", "web");
    odd.username = "u\nv\"\\".into();
    let fingerprint = host_fingerprint(&odd);
    for local in [None, Some("[\"source\"]")] {
        let bound = join_bound(&fingerprint, local);
        assert_eq!(split_bound(&bound), (fingerprint.as_str(), local));
    }

    for case in [Case::upload(), Case::download()] {
        let bound = case.approved();
        let (shown, local) = split_bound(&bound);
        assert_eq!(shown, host_fingerprint(&host("a1", "web")));
        let local = local.expect("a local part");
        for name in ["report", "docs", "new"] {
            assert!(!bound.contains(name), "{bound}");
        }
        // 任一部分不同都不行:少了本地部分、换了本地部分、换了主机。
        assert_eq!(case.prepare(shown).err().as_deref(), Some(CHANGED));
        let other = join_bound(shown, Some("[]"));
        assert_eq!(case.prepare(&other).err().as_deref(), Some(CHANGED));
        let other = join_bound(&fingerprint, Some(local));
        let error = case.prepare(&other).err().expect("another host");
        assert_eq!(error, "主机配置在等待审批期间被修改");
    }
    // 没有本地文件的命令工具只绑定主机与终端实例。
    let bound = ask_for(&[host("a1", "web")], "web").bound.unwrap();
    assert_eq!(
        bound,
        bind_terminal(&host_fingerprint(&host("a1", "web")), 1)
    );
}

/// 扫描源码:agent 给的 `local_path` 只在 `action::parse` 里变成确定的文件,`parse` 只经
/// `parse_bound` 在询问前与准备任务时各跑一次。准备任务时必须再解析一次才能比较;之后
/// 任务里已经没有那个字符串(见 `Action` 的字段类型)。
#[test]
fn the_original_local_path_string_is_never_resolved_again_after_decide() {
    let production = |source: &'static str| source.split("#[cfg(test)]\nmod tests").next().unwrap();
    let files = [
        ("action", production(include_str!("action.rs"))),
        ("dispatch", production(include_str!("dispatch.rs"))),
        ("exec", production(include_str!("exec.rs"))),
        ("gate", production(include_str!("gate.rs"))),
        ("local", production(include_str!("local.rs"))),
        ("lookup", production(include_str!("lookup.rs"))),
        (
            "transfer",
            production(include_str!("../sftp_ops/transfer.rs")),
        ),
    ];
    let calls = |needle: &str| {
        let used = files
            .iter()
            .map(|(name, text)| (*name, text.matches(needle).count()));
        used.filter(|(_, count)| *count > 0).collect::<Vec<_>>()
    };
    assert_eq!(calls("p.local_path"), [("action", 1)]);
    assert_eq!(calls(".resolve_source("), [("action", 1)]);
    assert_eq!(calls(".resolve_destination("), [("action", 1)]);
    assert_eq!(calls("= check_local_path("), [("local", 1)]);
    assert_eq!(calls("= check_local_destination("), [("local", 1)]);
    assert_eq!(calls("parse_bound(request"), [("dispatch", 1), ("gate", 1)]);
    assert_eq!(calls("action::parse("), []);
    // 绕开 `p.local_path` 的写法:按名字直接从请求参数里取,或把请求带进任务。
    assert_eq!(calls("\"local_path\""), []);
    assert_eq!(calls(".args"), [("action", 1), ("gate", 1), ("lookup", 1)]);
    assert_eq!(calls("canonicalize("), [("local", 1), ("lookup", 5)]);
}
