//! 已放行的调用怎么执行:绑定主机与用户已建立的连接、同主机限流、存活核对,以及
//! 把结局变成回给 agent 的结果。这里从不建立连接、不读任何凭据。

use std::collections::HashMap;
use std::future::Future;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use dozer_core::sync::LockRecover;
use dozer_model::{CapabilityErrorClass, CapabilityRequest, CapabilityResult, CapabilityStatus};
use dozer_panel_ssh::PER_HOST_INFLIGHT;
use futures::FutureExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::action::{self, Action};
use super::local::LocalScope;
use super::lookup::{split_prompt, split_terminal, target_host};
use super::terminal_run::TerminalRun;
use crate::extensions::ssh::SshHost;
use crate::extensions::ssh::live::{Closable, Conn, LiveConns, PanelHandle};
use crate::extensions::ssh::trust::host_fingerprint;
use tokio::sync::watch;

/// 在现有连接上开通道、起 SFTP 子系统的上限。
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// 一次调用失败的原因。
#[derive(Debug)]
pub(crate) enum JobError {
    /// 用户关了页签或连接断了。
    ConnectionClosed,
    /// 在现有连接上开通道超时。
    OpenTimeout,
    /// 执行过程中 panic。
    Panicked,
    /// SFTP 操作失败,文案已经可以直接给 agent。
    Sftp(String),
}

/// 同一台主机同时在途的调用上限(`PER_HOST_INFLIGHT`),超出的按先后排队,避免打满
/// 远端 `sshd` 的 `MaxStartups`。每台主机一个信号量,条目数以配置过的主机数为界。
#[derive(Default)]
pub(crate) struct HostLimiter {
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// 主机配置或信任设置每变一次加一;排队等名额的调用用它发现"授权后配置变了"。
    config_epoch: AtomicU64,
}

/// 占用中的一个名额,drop 时归还。
pub(crate) struct HostSlot {
    _permit: OwnedSemaphorePermit,
}

impl HostLimiter {
    pub(crate) fn config_epoch(&self) -> u64 {
        self.config_epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn note_config_changed(&self) {
        self.config_epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) async fn acquire(&self, host_id: &str) -> HostSlot {
        let semaphore = self
            .hosts
            .lock_recover("ssh.host_limiter")
            .entry(host_id.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(PER_HOST_INFLIGHT)))
            .clone();
        HostSlot {
            _permit: semaphore
                .acquire_owned()
                .await
                .expect("the host semaphore is never closed"),
        }
    }
}

/// 主机配置(增删改、从磁盘重载)或信任设置变了:正在排队等名额的调用据此作废,
/// 不会带着排队前的授权去连一台已经不是原样的主机。
pub(crate) fn note_config_changed() {
    host_limiter().note_config_changed();
}

/// 进程级限流器:上限针对远端主机,与哪个项目、哪个面板发起无关;执行又跑在脱离
/// `App` 的后台任务里,所以用静态量而不是挂在 `App` 上逐层传。
pub(crate) fn host_limiter() -> &'static HostLimiter {
    static LIMITER: LazyLock<HostLimiter> = LazyLock::new(HostLimiter::default);
    &LIMITER
}

/// 用户没有连着这台主机;agent 没有任何办法触发连接。
pub(crate) const NOT_CONNECTED: &str =
    "[not_connected] 这台主机没有打开的连接:请让用户在 Dozer 的 SSH 面板里连接后再试";

/// 要定位的文件树不在屏幕上。
pub(crate) const NO_SFTP_TAB: &str =
    "[no_file_tab] 这台主机没有打开文件传输页签:请让用户在 SSH 面板里打开后再试";

pub(crate) const NO_COMMAND: &str = "[no_command] 这台主机上没有在进行的 agent 命令,先用 ssh_exec";

pub(crate) const CONNECTION_CLOSED: &str = "[not_connected] 连接已关闭,操作中止";

/// 排队等名额期间主机配置或信任设置变了。
pub(crate) const CONFIG_CHANGED_WHILE_QUEUED: &str =
    "主机配置或信任设置在排队等待期间变了,没有执行;请重新发起调用";

/// 一次已放行、主机已确定的调用。含命令全文或文件内容,故不实现 `Debug`。
pub(crate) struct Job<H = PanelHandle> {
    /// 确认框里给用户看过的提示符行;没有问过用户时为 `None`。
    approved_prompt: Option<String>,
    /// 借用的连接:页签任务结束时 `closed` 会报错,执行随之中止。
    conn: Conn<H>,
    request_id: String,
    capability: String,
    host: SshHost,
    action: Action,
    /// 放行那一刻的配置版本;[`run_job`] 在每个可能很久的等待之后核对。必填:
    /// 忘了记的调用方不该悄悄跳过核对。
    pinned_epoch: u64,
}

impl<H> Job<H> {
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn capability(&self) -> &str {
        &self.capability
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.host.id
    }
}

/// 确定在哪台主机上做什么;`bound` 见 [`target_host`]。`Err` 是给 agent 的说明
/// (参数类错误)。
pub(crate) fn prepare_job<H: Closable>(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    scope: &LocalScope,
    bound: Option<&str>,
    config_epoch: u64,
    live: &LiveConns<H>,
) -> Result<Job<H>, String> {
    let approved_prompt = bound.and_then(|b| split_prompt(b).1).map(str::to_string);
    let (bound, approved_terminal) = match bound.map(split_terminal) {
        Some((rest, terminal)) => (Some(rest), terminal),
        None => (None, None),
    };
    // 本地文件在这里最后一次解析,此后只认解析结果。
    let (host_key, action) = action::parse_bound(request, scope, bound)?;
    let host = target_host(hosts, &host_key, bound)?.clone();
    let fingerprint = host_fingerprint(&host);
    // 命令类要敲进终端页签;且必须还是批准时的那一个。
    if matches!(
        request.capability.as_str(),
        "ssh_exec" | "ssh_terminal_wait"
    ) {
        let current = live.terminal_instance(&host.id, &fingerprint);
        if current.is_none() || approved_terminal.is_some_and(|n| Some(n) != current) {
            return Err(NOT_CONNECTED.into());
        }
    }
    let conn = live
        .connection(&host.id, &fingerprint)
        .ok_or(NOT_CONNECTED)?;
    Ok(Job {
        approved_prompt,
        conn,
        request_id: request.request_id.clone(),
        capability: request.capability.clone(),
        host,
        action,
        pinned_epoch: config_epoch,
    })
}

/// 要在用户终端里完成的调用;不持有连接句柄。
pub(crate) struct TerminalJob {
    pub request_id: String,
    pub host_id: String,
    pub approved_prompt: Option<String>,
    /// `None` 表示只是继续等上一条命令。
    pub command: Option<String>,
    pub timeout: Duration,
    pub closed: watch::Receiver<()>,
}

impl<H> Job<H> {
    /// 命令类交给终端;SFTP 类原样退回。
    pub(crate) fn into_terminal(self) -> Result<TerminalJob, Box<Self>> {
        let (command, timeout_secs) = match &self.action {
            Action::Exec {
                command,
                timeout_secs,
            } => (Some(command.clone()), *timeout_secs),
            Action::Wait { timeout_secs } => (None, *timeout_secs),
            _ => return Err(Box::new(self)),
        };
        Ok(TerminalJob {
            request_id: self.request_id,
            host_id: self.host.id,
            approved_prompt: self.approved_prompt,
            command,
            timeout: Duration::from_secs(timeout_secs.into()),
            closed: self.conn.closed,
        })
    }
}

/// 收集途中多久问一次守护进程:调用方还在不在等。
const STILL_WAITING_EVERY: Duration = Duration::from_secs(2);

/// 收集终端里那条命令的输出。页签关掉或连接断开时立即结束。调用方不等了就放手
/// (返回 `None`,没有结果可报):终端随即空出来,已到的输出留给 `ssh_terminal_wait`。
pub(crate) async fn collect_terminal<Q, QF, QE>(
    request_id: &str,
    mut closed: watch::Receiver<()>,
    mut run: tokio::sync::OwnedMutexGuard<TerminalRun>,
    timeout: Duration,
    query: Q,
) -> Option<CapabilityResult>
where
    Q: Fn() -> QF,
    QF: Future<Output = Result<CapabilityResult, QE>>,
{
    let abandoned = async {
        loop {
            tokio::time::sleep(STILL_WAITING_EVERY).await;
            // 问不到不算放弃。
            if query()
                .await
                .is_ok_and(|answer| answer.status != CapabilityStatus::Running)
            {
                break;
            }
        }
    };
    let outcome = tokio::select! {
        biased;
        _ = closed.changed() => Err(JobError::ConnectionClosed),
        report = run.collect(timeout) => report.map_err(|_| JobError::ConnectionClosed),
        _ = abandoned => return None,
    };
    let value = outcome.map(|report| {
        serde_json::json!({
            "completed": report.completed,
            "waiting_for_input": report.waiting_for_input,
            "user_interfered": report.user_interfered,
            "output": report.output,
            "truncated": report.truncated,
            "exit_code": null,
        })
    });
    Some(job_result(request_id, value))
}

/// 执行一次已放行的调用:排到名额 → 核对请求仍在等待 → 在借来的连接上执行。
///
/// 不能执行一个已无人等待的请求,而排队可能很久(agent 取消后审批框最多 2 秒才撤掉),
/// 所以执行前再查一次;结果不是 `Running` 就返回 `None`:不执行,也没有结果可报。查询
/// 本身失败时同样不执行,但 agent 可能还在等,所以报一条失败。页签在任何时候关掉,
/// 这次调用都立即中止。
pub(crate) async fn run_job<H, Q, QF, QE, R, RF>(
    job: Job<H>,
    limiter: &HostLimiter,
    query: Q,
    run: R,
) -> Option<CapabilityResult>
where
    Q: Fn() -> QF,
    QF: Future<Output = Result<CapabilityResult, QE>>,
    R: FnOnce(Arc<H>, Action) -> RF,
    RF: Future<Output = Result<serde_json::Value, JobError>>,
{
    let _slot = limiter.acquire(&job.host.id).await;
    // 授权是对排队前那个状态给的,配置或信任变过就不带着旧授权去执行。
    if job.pinned_epoch != limiter.config_epoch() {
        return Some(config_changed(&job.request_id));
    }
    if let ControlFlow::Break(result) = check_liveness(&job.request_id, query().await) {
        return result;
    }
    if job.pinned_epoch != limiter.config_epoch() {
        return Some(config_changed(&job.request_id));
    }
    let Job {
        conn,
        request_id,
        action,
        ..
    } = job;
    let Conn { handle, mut closed } = conn;
    if closed.has_changed().is_err() {
        return Some(job_result(&request_id, Err(JobError::ConnectionClosed)));
    }
    // panic 只会结束这个后台任务,agent 就要一直等到总线超时;改成一条失败结果。
    let running = AssertUnwindSafe(async move { run(handle, action).await }).catch_unwind();
    let outcome = tokio::select! {
        biased;
        _ = closed.changed() => Err(JobError::ConnectionClosed),
        outcome = running => outcome.unwrap_or(Err(JobError::Panicked)),
    };
    Some(job_result(&request_id, outcome))
}

pub(crate) fn config_changed(request_id: &str) -> CapabilityResult {
    CapabilityResult::failed(
        request_id,
        CapabilityErrorClass::InvalidParams,
        CONFIG_CHANGED_WHILE_QUEUED,
    )
}

/// 请求还有人等就继续;`Break` 里是该返回的值(`None`:没人等,也没结果可报)。
pub(crate) fn check_liveness<E>(
    request_id: &str,
    answer: Result<CapabilityResult, E>,
) -> ControlFlow<Option<CapabilityResult>> {
    match answer {
        Ok(answer) if answer.status == CapabilityStatus::Running => ControlFlow::Continue(()),
        Ok(_) => ControlFlow::Break(None),
        Err(_) => ControlFlow::Break(Some(CapabilityResult::failed(
            request_id,
            CapabilityErrorClass::Internal,
            "无法确认请求状态,这次操作没有执行",
        ))),
    }
}

/// 执行结局 → 回给 agent 的结果。
pub(in crate::extensions::ssh) fn job_result(
    request_id: &str,
    outcome: Result<serde_json::Value, JobError>,
) -> CapabilityResult {
    let (class, message) = match outcome {
        Ok(value) => return CapabilityResult::ok(request_id, value),
        Err(JobError::ConnectionClosed) => (
            CapabilityErrorClass::InvalidParams,
            CONNECTION_CLOSED.to_string(),
        ),
        Err(JobError::OpenTimeout) => (
            CapabilityErrorClass::Timeout,
            "在现有连接上打开通道超时".to_string(),
        ),
        Err(JobError::Panicked) => (
            CapabilityErrorClass::Internal,
            "Dozer 内部错误,这次调用中止;操作可能已部分执行".to_string(),
        ),
        Err(JobError::Sftp(message)) => (CapabilityErrorClass::Internal, message),
    };
    CapabilityResult::failed(request_id, class, message)
}

#[cfg(test)]
mod tests {
    use super::super::action::run_action;
    use super::super::test_support::*;
    use super::*;
    use crate::extensions::ssh::AuthMethod;
    use crate::extensions::ssh::test_server::start_with;
    use crate::extensions::ssh::test_sftp_server::Quirks;
    use std::cell::Cell;

    // ---- 执行绑定展示过的主机 ----

    fn prepare_error(hosts: &[SshHost], bound: Option<&str>) -> String {
        match prepare_job(
            &exec_request("web"),
            hosts,
            &LocalScope::default(),
            bound,
            0,
            &linked_forever(hosts).live,
        ) {
            Ok(_) => panic!("expected a failure"),
            Err(message) => message,
        }
    }

    #[test]
    fn exec_fails_when_the_host_changed_while_waiting() {
        const CHANGED: &str = "主机配置在等待审批期间被修改";
        let shown = host("a1", "web");
        let bound = ask_for(std::slice::from_ref(&shown), "web").bound.unwrap();
        let edits: [fn(&mut SshHost); 5] = [
            |h| h.id = "other".into(),
            |h| h.host = "evil".into(),
            |h| h.port = 2222,
            |h| h.username = "root".into(),
            |h| {
                h.auth = AuthMethod::PrivateKey {
                    key_path: "/k".into(),
                }
            },
        ];
        for edit in edits {
            let mut edited = shown.clone();
            edit(&mut edited);
            assert_eq!(prepare_error(&[edited], Some(&bound)), CHANGED);
        }
        assert_eq!(prepare_error(&[], Some(&bound)), CHANGED);
    }

    #[tokio::test]
    async fn sftp_shares_the_liveness_checks_and_the_host_limit() {
        let project = Project::new();
        for request in sftp_requests() {
            let hosts = [host("a1", "web")];
            let job = || {
                prepare_job(
                    &request,
                    &hosts,
                    &project.scope,
                    None,
                    0,
                    &linked_forever(&hosts).live,
                )
                .expect("job")
            };
            let limiter = HostLimiter::default();
            let dead = run_job(
                job(),
                &limiter,
                async || answer(CapabilityStatus::Failed),
                async |_, _| panic!("a dead request must not run"),
            )
            .await;
            assert!(dead.is_none());
            let _two = (limiter.acquire("a1").await, limiter.acquire("a1").await);
            let done = run_job(
                job(),
                &limiter,
                async || answer(CapabilityStatus::Running),
                async |_, _| {
                    assert!(acquires_soon(&limiter, "a1").await.is_none());
                    Err(JobError::Sftp("文件操作失败".into()))
                },
            )
            .await
            .expect("a result");
            assert_eq!(done.error.unwrap().message, "文件操作失败");
            assert!(acquires_soon(&limiter, "a1").await.is_some());
        }
    }

    #[tokio::test]
    async fn a_panicking_job_reports_one_internal_failure_and_frees_the_slot() {
        let project = Project::new();
        let mut requests = sftp_requests().to_vec();
        requests.push(exec_request("web"));
        for request in requests {
            let limiter = HostLimiter::default();
            let _two = (limiter.acquire("a1").await, limiter.acquire("a1").await);
            let result = run_job(
                prepare_job(
                    &request,
                    &[host("a1", "web")],
                    &project.scope,
                    None,
                    0,
                    &linked_forever(&[host("a1", "web")]).live,
                )
                .expect("job"),
                &limiter,
                async || answer(CapabilityStatus::Running),
                async |_, _| {
                    tokio::task::yield_now().await;
                    panic!("payload with /secret/path")
                },
            )
            .await
            .expect("exactly one result");
            assert_eq!(result.request_id, request.request_id);
            let error = result.error.expect("a failure");
            assert_eq!(error.class, CapabilityErrorClass::Internal);
            assert!(!error.message.contains("payload"), "{}", error.message);
            assert!(acquires_soon(&limiter, "a1").await.is_some());
        }
    }

    #[tokio::test]
    async fn an_over_returning_server_fails_the_read_with_one_result() {
        let (_port, handle) = start_with(Quirks {
            over_reads: true,
            ..Quirks::default()
        })
        .await;
        let file = tempfile::NamedTempFile::new().unwrap();
        let args = serde_json::json!({ "path": file.path(), "max_bytes": 100 });
        let request = sftp_request("ssh_sftp_read", args);
        let result = run_job(
            prepare_job(
                &request,
                &[host("a1", "web")],
                &LocalScope::default(),
                None,
                0,
                &linked_forever(&[host("a1", "web")]).live,
            )
            .expect("job"),
            &HostLimiter::default(),
            async || answer(CapabilityStatus::Running),
            async |_, action| run_action(&handle, action).await,
        )
        .await
        .expect("exactly one result");
        let error = result.error.expect("a failure");
        assert_eq!(error.class, CapabilityErrorClass::Internal);
        assert_eq!(error.message, "服务器返回的数据超出请求的长度");
    }

    /// 等待审批期间本地文件变了:连接之前就失败。
    #[test]
    fn a_local_file_that_changed_while_waiting_fails_before_connecting() {
        let project = Project::new();
        let prepare = |capability| {
            let requests = sftp_requests();
            let request = requests.iter().find(|r| r.capability == capability);
            let hosts = [host("a1", "web")];
            prepare_job(
                request.unwrap(),
                &hosts,
                &project.scope,
                None,
                0,
                &linked_forever(&hosts).live,
            )
            .map(|_| ())
        };
        assert!(prepare("ssh_sftp_upload").is_ok() && prepare("ssh_sftp_download").is_ok());
        std::fs::remove_file(project.root().join(UPLOAD_SOURCE)).unwrap();
        std::fs::write(project.root().join(DOWNLOAD_TARGET), "x").unwrap();
        assert!(prepare("ssh_sftp_upload").is_err());
        assert!(prepare("ssh_sftp_download").is_err());
    }

    #[test]
    fn exec_follows_the_shown_host_not_the_name() {
        let bound = ask_for(&[host("a1", "web")], "web").bound.unwrap();
        // 等待期间 a1 改名,另一台主机占用了原来的名字。
        let hosts = [host("b2", "web"), host("a1", "renamed")];
        let job = prepare_job(
            &exec_request("web"),
            &hosts,
            &LocalScope::default(),
            Some(&bound),
            0,
            &linked_forever(&[host("a1", "web")]).live,
        )
        .expect("job");
        assert_eq!(job.host.id, "a1");
    }

    // ---- 执行调度 ----

    fn job(timeout_secs: Option<u32>) -> Job<()> {
        let mut request = exec_request("web");
        request.args["timeout_secs"] = timeout_secs.into();
        prepare_job(
            &request,
            &[host("a1", "web")],
            &LocalScope::default(),
            None,
            0,
            &linked_forever(&[host("a1", "web")]).live,
        )
        .expect("job")
    }

    fn outcome() -> serde_json::Value {
        serde_json::json!({ "exit_code": 0, "stdout": "o" })
    }

    fn answer(status: CapabilityStatus) -> Result<CapabilityResult, String> {
        Ok(CapabilityResult {
            request_id: "req-web".into(),
            status,
            value: None,
            error: None,
        })
    }

    #[tokio::test]
    async fn exec_is_dropped_when_the_request_is_no_longer_running() {
        let answers = [
            answer(CapabilityStatus::Ok),
            Ok(CapabilityResult::failed(
                "req-web",
                CapabilityErrorClass::Cancelled,
                "Cancelled",
            )),
            Ok(CapabilityResult::failed(
                "req-web",
                CapabilityErrorClass::InvalidParams,
                "unknown capability request id",
            )),
        ];
        for gone in answers {
            let ran = Cell::new(false);
            let result = run_job(
                job(None),
                &HostLimiter::default(),
                async || gone.clone(),
                async |_, _| {
                    ran.set(true);
                    Ok(outcome())
                },
            )
            .await;
            assert!(result.is_none());
            assert!(!ran.get(), "a dead request must not execute");
        }
    }

    /// 查询失败不等于请求已结束:agent 可能还在等,必须告诉它没有执行。
    #[tokio::test]
    async fn a_failed_liveness_query_reports_not_executed_once() {
        for failing_query in [1] {
            let limiter = HostLimiter::default();
            let _two = (limiter.acquire("a1").await, limiter.acquire("a1").await);
            let queries = Cell::new(0);
            let result = run_job(
                job(None),
                &limiter,
                async || {
                    queries.set(queries.get() + 1);
                    if queries.get() == failing_query {
                        Err("daemon 断开 /secret/socket".to_string())
                    } else {
                        answer(CapabilityStatus::Running)
                    }
                },
                async |_, _| panic!("an unconfirmed request must not run"),
            )
            .await
            .expect("one result");
            assert_eq!(queries.get(), failing_query);
            assert_eq!(result.request_id, "req-web");
            let error = result.error.expect("a failure");
            assert_eq!(error.class, CapabilityErrorClass::Internal);
            assert_eq!(error.message, "无法确认请求状态,这次操作没有执行");
            assert!(acquires_soon(&limiter, "a1").await.is_some());
        }
    }

    #[tokio::test]
    async fn exec_clamps_the_timeout_before_running() {
        for (requested, expected) in [(Some(0), 1), (None, 60), (Some(9999), 600)] {
            let used = Cell::new(0);
            run_job(
                job(requested),
                &HostLimiter::default(),
                async || answer(CapabilityStatus::Running),
                async |_, action| {
                    let Action::Exec {
                        timeout_secs: secs, ..
                    } = action
                    else {
                        panic!("expected a command")
                    };
                    used.set(secs);
                    Ok(outcome())
                },
            )
            .await;
            assert_eq!(used.get(), expected, "{requested:?}");
        }
    }

    #[test]
    fn job_errors_map_to_their_classes() {
        let class = |error| job_result("r", Err(error)).error.expect("error").class;
        assert_eq!(
            class(JobError::ConnectionClosed),
            CapabilityErrorClass::InvalidParams
        );
        assert_eq!(class(JobError::OpenTimeout), CapabilityErrorClass::Timeout);
        assert_eq!(class(JobError::Panicked), CapabilityErrorClass::Internal);
        assert_eq!(
            class(JobError::Sftp("x".into())),
            CapabilityErrorClass::Internal
        );
    }

    /// 连接断了,正在等终端输出的调用立即结束。
    #[tokio::test]
    async fn a_closed_connection_ends_the_terminal_wait() {
        let (_sink, run) = super::super::terminal_run::run_channel();
        let run = Arc::new(tokio::sync::Mutex::new(run))
            .try_lock_owned()
            .expect("free");
        let (alive, closed) = tokio::sync::watch::channel(());
        drop(alive);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            collect_terminal("r", closed, run, Duration::from_secs(60), || async {
                Ok::<_, ()>(CapabilityResult::running("r"))
            }),
        )
        .await
        .expect("must not hang")
        .expect("still awaited");
        assert_eq!(result.error.unwrap().message, CONNECTION_CLOSED);
    }

    /// agent 取消了调用:别再替它占着终端。
    #[tokio::test(start_paused = true)]
    async fn an_abandoned_terminal_wait_releases_the_terminal() {
        let (_sink, run) = super::super::terminal_run::run_channel();
        let run = Arc::new(tokio::sync::Mutex::new(run));
        let guard = run.clone().try_lock_owned().expect("free");
        let (_alive, closed) = tokio::sync::watch::channel(());
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            collect_terminal("r", closed, guard, Duration::from_secs(600), || async {
                Ok::<_, ()>(CapabilityResult::failed(
                    "r",
                    CapabilityErrorClass::Cancelled,
                    "Cancelled",
                ))
            }),
        )
        .await
        .expect("released early");
        assert!(result.is_none());
        assert!(run.try_lock().is_ok());
    }

    /// 页签一关,正在跑的调用立即结束。
    #[tokio::test]
    async fn job_aborts_when_the_connection_closes() {
        let mut links = linked(&[host("a1", "web")]);
        let job = prepare_job(
            &exec_request("web"),
            &[host("a1", "web")],
            &LocalScope::default(),
            None,
            0,
            &links.live,
        )
        .expect("job");
        let running = tokio::spawn(async move {
            run_job(
                job,
                &HostLimiter::default(),
                || async { answer(CapabilityStatus::Running) },
                |_, _| std::future::pending::<Result<serde_json::Value, JobError>>(),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        links.writers.clear();
        let result = tokio::time::timeout(Duration::from_secs(2), running)
            .await
            .expect("must not hang")
            .unwrap()
            .expect("one result");
        assert_eq!(result.error.unwrap().message, CONNECTION_CLOSED);
    }

    #[test]
    fn without_a_connection_no_job_is_prepared() {
        let empty = linked(&[]);
        let error = prepare_job(
            &exec_request("web"),
            &[host("a1", "web")],
            &LocalScope::default(),
            None,
            0,
            &empty.live,
        )
        .map(|_| ())
        .unwrap_err();
        assert!(error.starts_with("[not_connected]"), "{error}");
    }

    /// agent 这条路上没有拨号、读钥匙串、加载私钥的代码。
    #[test]
    fn agent_modules_never_dial() {
        let sources = [
            include_str!("../agent.rs"),
            include_str!("action.rs"),
            include_str!("dispatch.rs"),
            include_str!("exec.rs"),
            include_str!("gate.rs"),
            include_str!("local.rs"),
            include_str!("lookup.rs"),
            include_str!("terminal_guard.rs"),
            include_str!("terminal_run.rs"),
            include_str!("../../../capability_gui.rs"),
        ];
        for source in sources {
            let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for banned in [
                "keyring_password",
                "handshake",
                "russh::client::connect",
                ".load(password",
            ] {
                assert!(!code.contains(banned), "{banned}");
            }
        }
    }

    async fn acquires_soon(limiter: &HostLimiter, host_id: &str) -> Option<HostSlot> {
        tokio::time::timeout(Duration::from_millis(50), limiter.acquire(host_id))
            .await
            .ok()
    }

    #[tokio::test]
    async fn a_call_queued_across_a_config_change_fails_without_running() {
        let limiter = Arc::new(HostLimiter::default());
        let job = job(None);
        let id = job.host_id().to_string();
        let held = (
            limiter.acquire(&id).await,
            limiter.acquire(&id).await,
            limiter.acquire(&id).await,
        );
        let queued = tokio::spawn({
            let limiter = limiter.clone();
            async move {
                run_job(
                    job,
                    &limiter,
                    || async { answer(CapabilityStatus::Running) },
                    |_, _| async { panic!("must not run") },
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        limiter.note_config_changed();
        drop(held);
        let result = queued.await.unwrap().expect("one failed result");
        assert_eq!(result.status, CapabilityStatus::Failed);
        assert!(result.error.unwrap().message.contains("排队等待期间"));
    }

    #[tokio::test]
    async fn a_call_prepared_at_an_older_epoch_never_runs() {
        let limiter = HostLimiter::default();
        limiter.note_config_changed();
        // `job` 记的是 0 号版本,限流器已在 1 号。
        let result = run_job(
            job(None),
            &limiter,
            || async { answer(CapabilityStatus::Running) },
            |_, _| async { panic!("must not run") },
        )
        .await
        .expect("one failed result");
        assert_eq!(result.status, CapabilityStatus::Failed);
    }

    #[tokio::test]
    async fn a_call_queued_without_a_config_change_still_runs() {
        let limiter = Arc::new(HostLimiter::default());
        let job = job(None);
        let id = job.host_id().to_string();
        let held = (
            limiter.acquire(&id).await,
            limiter.acquire(&id).await,
            limiter.acquire(&id).await,
        );
        let queued = tokio::spawn({
            let limiter = limiter.clone();
            async move {
                run_job(
                    job,
                    &limiter,
                    || async { answer(CapabilityStatus::Running) },
                    |_, _| async { Ok(outcome()) },
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(held);
        let result = queued.await.unwrap().expect("a result");
        assert_eq!(result.status, CapabilityStatus::Ok);
    }

    #[tokio::test]
    async fn a_call_without_waiting_still_runs() {
        let limiter = HostLimiter::default();
        let job = job(None);
        let result = run_job(
            job,
            &limiter,
            || async { answer(CapabilityStatus::Running) },
            |_, _| async { Ok(outcome()) },
        )
        .await
        .expect("a result");
        assert_eq!(result.status, CapabilityStatus::Ok);
    }

    #[tokio::test]
    async fn host_limiter_allows_three_then_queues() {
        let limiter = HostLimiter::default();
        let mut held = Vec::new();
        for _ in 0..3 {
            held.push(acquires_soon(&limiter, "a").await.expect("free slot"));
        }
        assert!(acquires_soon(&limiter, "a").await.is_none());
        // 别的主机不受影响。
        assert!(acquires_soon(&limiter, "b").await.is_some());
    }

    #[tokio::test]
    async fn host_limiter_releases_on_drop() {
        let limiter = HostLimiter::default();
        let mut held = Vec::new();
        for _ in 0..3 {
            held.push(limiter.acquire("a").await);
        }
        let (waiting, ()) = tokio::join!(acquires_soon(&limiter, "a"), async {
            tokio::task::yield_now().await;
            held.pop();
        });
        assert!(waiting.is_some(), "a queued call must get the freed slot");
    }

    #[tokio::test]
    async fn exec_holds_its_slot_while_running() {
        let limiter = HostLimiter::default();
        let _two = (limiter.acquire("a1").await, limiter.acquire("a1").await);
        run_job(
            job(None),
            &limiter,
            async || {
                assert!(acquires_soon(&limiter, "a1").await.is_none());
                answer(CapabilityStatus::Running)
            },
            async |_, _| {
                assert!(acquires_soon(&limiter, "a1").await.is_none());
                Ok(outcome())
            },
        )
        .await
        .expect("a result");
        assert!(acquires_soon(&limiter, "a1").await.is_some());
    }
}
