//! 已放行的调用怎么执行:绑定主机、同主机限流、存活核对、读凭据、有时限的连接,
//! 以及把结局变成回给 agent 的结果。

use std::collections::HashMap;
use std::future::Future;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, CapabilityStatus,
};
use dozer_core::sync::LockRecover;
use dozer_panel_ssh::PER_HOST_INFLIGHT;
use futures::FutureExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::action::{self, Action, run_action};
use super::local::LocalScope;
use super::lookup::{HOST_CHANGED, target_host};
use crate::extensions::ssh::key_file::KeyLoadError;
use crate::extensions::ssh::{AuthMethod, Credential, SshError, SshHost, handshake_with};

/// 握手(连接 + 主机密钥校验 + 认证)的上限;命令自己的超时从开 channel 才算起,
/// 不可达的主机否则要等操作系统的 TCP 超时。
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// 一次调用失败的原因。
#[derive(Debug)]
pub(crate) enum JobError {
    ConnectTimeout,
    /// 私钥文件已不是载入主机时解析到的那个;没有发起连接。
    HostChanged,
    /// 连接、认证或打开 channel 失败;命令没有发出。
    Ssh(SshError),
    /// 执行请求发出之后才失败;命令可能已在主机上执行。
    AfterExec(SshError),
    /// 执行途中 panic(多半来自 SSH/SFTP 库)。
    Panicked,
    /// 已连上但文件操作没成功;文案直接给 agent。
    Sftp(String),
}

/// 握手(含主机密钥校验与认证)后执行一个动作;连接随返回关闭。`connect_timeout`
/// 只管握手,动作自己有时限。
pub(crate) async fn connect_and_run(
    host: SshHost,
    password: Option<String>,
    action: Action,
    connect_timeout: Duration,
) -> Result<serde_json::Value, JobError> {
    let connect = async {
        let credential = load_credential(&host, password).await?;
        handshake_with(&host, agent_client_config(), || Ok(credential))
            .await
            .map_err(JobError::Ssh)
    };
    let handle = tokio::time::timeout(connect_timeout, connect)
        .await
        .map_err(|_| JobError::ConnectTimeout)??;
    run_action(&handle, action).await
}

/// agent 发起的连接的 russh 配置:服务器停止应答时由 keepalive 在 `interval × max`
/// (约 90 秒)内断开,连接不会比任务活得更久。不设 `inactivity_timeout`:它按"没收到
/// 数据"计时,会掐断一条正常运行、暂时没有输出的长命令;命令自己的超时另有 `timeout_secs`。
fn agent_client_config() -> russh::client::Config {
    russh::client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..russh::client::Config::default()
    }
}

/// 连接之前取好凭据。私钥只从载入主机时解析到的文件读,绝不按 `key_path` 重新找。
async fn load_credential(host: &SshHost, password: Option<String>) -> Result<Credential, JobError> {
    if host.auth == AuthMethod::Password {
        return Ok(Credential::Password(password.unwrap_or_default()));
    }
    let key = host.resolved_key.clone().ok_or(JobError::HostChanged)?;
    match tokio::task::spawn_blocking(move || key.load(password.as_deref())).await {
        Ok(Ok(key)) => Ok(Credential::Key(key)),
        Ok(Err(KeyLoadError::Ssh(error))) => Err(JobError::Ssh(error)),
        Ok(Err(KeyLoadError::Changed)) | Err(_) => Err(JobError::HostChanged),
    }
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

/// 主机用私钥登录、但配置的路径没有指向一个存在的文件。
pub(crate) const KEY_NOT_FOUND: &str =
    "找不到这台主机的私钥文件:请让用户在 Dozer 的 SSH 面板里改成已存在文件的绝对路径";

/// 排队等名额期间主机配置或信任设置变了。
pub(crate) const CONFIG_CHANGED_WHILE_QUEUED: &str =
    "主机配置或信任设置在排队等待期间变了,没有执行;请重新发起调用";

/// 一次已放行、主机已确定的调用。含命令全文或文件内容,故不实现 `Debug`。
pub(crate) struct Job {
    request_id: String,
    capability: String,
    host: SshHost,
    action: Action,
    /// 放行那一刻的配置版本;[`run_job`] 在每个可能很久的等待之后核对。必填:
    /// 忘了记的调用方不该悄悄跳过核对。
    pinned_epoch: u64,
}

impl Job {
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn capability(&self) -> &str {
        &self.capability
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.host.id
    }

    #[cfg(test)]
    pub(in crate::extensions::ssh) fn host(&self) -> &SshHost {
        &self.host
    }
}

/// 确定在哪台主机上做什么;`bound` 见 [`target_host`]。`Err` 是给 agent 的说明
/// (参数类错误)。
pub(crate) fn prepare_job(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    scope: &LocalScope,
    bound: Option<&str>,
    config_epoch: u64,
) -> Result<Job, String> {
    // 本地文件在这里最后一次解析,此后只认解析结果。
    let (host_key, action) = action::parse_bound(request, scope, bound)?;
    let mut host = target_host(hosts, &host_key, bound)?.clone();
    if let AuthMethod::PrivateKey { key_path } = &mut host.auth {
        let Some(key) = &host.resolved_key else {
            return Err(KEY_NOT_FOUND.to_string());
        };
        // 任务从此只认解析到的文件,配置的路径不再起作用。
        key_path.clone_from(&key.path);
    }
    Ok(Job {
        request_id: request.request_id.clone(),
        capability: request.capability.clone(),
        host,
        action,
        pinned_epoch: config_epoch,
    })
}

/// 执行一次已放行的调用(命令与文件操作共用):排到名额 → 核对请求仍在等待 → 读钥匙串 → 再核对 → 执行。
///
/// 不能执行一个已无人等待的请求,而两处等待都可能很久:排队(以及 agent 取消后审批框
/// 最多 2 秒才撤掉)之后核对一次,免得为作废的请求弹钥匙串授权框;授权框本身又可能
/// 停留几分钟,所以拿到口令后、握手前再核对一次。任一次查询结果不是 `Running` 就返回
/// `None`:不执行,也没有结果可报。查询本身失败时同样不执行,但 agent 可能还在等,
/// 所以报一条失败。
pub(crate) async fn run_job<Q, QF, QE, P, R, RF>(
    job: Job,
    limiter: &HostLimiter,
    query: Q,
    password: P,
    run: R,
) -> Option<CapabilityResult>
where
    Q: Fn() -> QF,
    QF: Future<Output = Result<CapabilityResult, QE>>,
    P: FnOnce() -> Option<String> + Send + 'static,
    R: FnOnce(SshHost, Option<String>, Action) -> RF,
    RF: Future<Output = Result<serde_json::Value, JobError>>,
{
    let _slot = limiter.acquire(&job.host.id).await;
    // 授权是对排队前那个状态给的;下面每个可能很久的等待之后都再核对一次,
    // 配置或信任变过就不带着旧授权去连。
    if job.pinned_epoch != limiter.config_epoch() {
        return Some(config_changed(&job.request_id));
    }
    if let ControlFlow::Break(result) = check_liveness(&job.request_id, query().await) {
        return result;
    }
    // 读钥匙串可能弹系统授权框并阻塞,不能占住异步线程。
    let password = tokio::task::spawn_blocking(password).await.ok().flatten();
    if let ControlFlow::Break(result) = check_liveness(&job.request_id, query().await) {
        return result;
    }
    // 授权框停留期间用户可能删了主机、关了自动执行或改了口令:口令按 id 读,
    // 不核对就会把新口令发给旧地址。
    if job.pinned_epoch != limiter.config_epoch() {
        return Some(config_changed(&job.request_id));
    }
    let Job {
        request_id,
        host,
        action,
        ..
    } = job;
    // panic 只会结束这个后台任务,agent 就要一直等到总线超时;改成一条失败结果。连接归
    // 这个 future 所有,随它丢弃。
    let outcome = AssertUnwindSafe(async move { run(host, password, action).await })
        .catch_unwind()
        .await
        .unwrap_or(Err(JobError::Panicked));
    Some(job_result(&request_id, outcome))
}

fn config_changed(request_id: &str) -> CapabilityResult {
    CapabilityResult::failed(
        request_id,
        CapabilityErrorClass::InvalidParams,
        CONFIG_CHANGED_WHILE_QUEUED,
    )
}

/// 请求还有人等就继续;`Break` 里是 [`run_job`] 该返回的值。
fn check_liveness<E>(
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
        Err(JobError::ConnectTimeout) => {
            (CapabilityErrorClass::Timeout, "连接主机超时".to_string())
        }
        Err(JobError::HostChanged) => (
            CapabilityErrorClass::InvalidParams,
            HOST_CHANGED.to_string(),
        ),
        Err(JobError::Panicked) => (
            CapabilityErrorClass::Internal,
            "Dozer 内部错误,这次调用中止;操作可能已部分执行".to_string(),
        ),
        Err(JobError::Sftp(message)) => (CapabilityErrorClass::Internal, message),
        Err(JobError::Ssh(error)) => {
            let message = host_key_message(&error).unwrap_or_else(|| match error {
                SshError::AuthFailed => {
                    "认证失败:请让用户在 Dozer 的 SSH 面板里检查这台主机的密码或私钥".to_string()
                }
                other => format!("SSH 连接出错({other}),这次操作没有执行"),
            });
            (CapabilityErrorClass::Internal, message)
        }
        Err(JobError::AfterExec(error)) => (
            CapabilityErrorClass::Internal,
            format!("SSH 执行出错({error});命令若已发出,可能已在主机上执行"),
        ),
    };
    CapabilityResult::failed(request_id, class, message)
}

/// 主机密钥未确认/已变更时给 agent 的固定文案(带机器可读前缀);其余错误返回 `None`。
pub(crate) fn host_key_message(err: &SshError) -> Option<String> {
    match err {
        SshError::UnknownHostKey { fingerprint, .. } => Some(format!(
            "host_key_unverified: 这台主机的密钥尚未被用户确认(指纹 {fingerprint})。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并确认指纹,然后重试。"
        )),
        SshError::KeyChanged { fingerprint } => Some(format!(
            "host_key_changed: 这台主机的密钥与已记录的不一致(当前指纹 {fingerprint}),可能存在中间人风险。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并核对、确认指纹,然后重试。"
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::extensions::ssh::test_server::start_with;
    use crate::extensions::ssh::test_sftp_server::Quirks;
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    #[test]
    fn host_key_messages_have_the_expected_prefixes() {
        let unknown = SshError::UnknownHostKey {
            fingerprint: "SHA256:abc".into(),
            key_bytes: vec![1, 2, 3],
        };
        let m = host_key_message(&unknown).unwrap();
        assert!(m.starts_with("host_key_unverified: "));
        assert!(m.contains("SHA256:abc"));
        let changed = SshError::KeyChanged {
            fingerprint: "SHA256:def".into(),
        };
        assert!(
            host_key_message(&changed)
                .unwrap()
                .starts_with("host_key_changed: ")
        );
        assert!(host_key_message(&SshError::AuthFailed).is_none());
    }

    // ---- 执行绑定展示过的主机 ----

    fn prepare_error(hosts: &[SshHost], bound: Option<&str>) -> String {
        match prepare_job(
            &exec_request("web"),
            hosts,
            &LocalScope::default(),
            bound,
            0,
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

    #[test]
    fn a_key_swapped_while_an_approval_waits_makes_the_execution_fail_as_changed() {
        let bound = ask_for(&[key_host("/keys/deploy")], "web").bound.unwrap();
        assert!(
            prepare_job(
                &exec_request("web"),
                &[key_host("/keys/deploy")],
                &LocalScope::default(),
                Some(&bound),
                0
            )
            .is_ok()
        );
        assert_eq!(
            prepare_error(&[key_host("/keys/admin")], Some(&bound)),
            "主机配置在等待审批期间被修改"
        );
    }

    /// 与命令同一条路:任务里只剩解析到的文件,配置的路径不再出现。
    #[tokio::test]
    async fn sftp_uses_the_resolved_key_path_never_the_configured_one() {
        let mut target = key_host("/keys/resolved");
        target.auth = AuthMethod::PrivateKey {
            key_path: "/project/configured".into(),
        };
        let project = Project::new();
        for request in sftp_requests() {
            let job =
                prepare_job(&request, &[target.clone()], &project.scope, None, 0).expect("job");
            let resolved = AuthMethod::PrivateKey {
                key_path: "/keys/resolved".into(),
            };
            assert_eq!(job.host.auth, resolved, "{}", request.capability);

            // 解析到的文件已不在:失败,而不是退回去试配置的路径或口令。
            let limit = Duration::from_secs(5);
            let result = connect_and_run(job.host, None, job.action, limit).await;
            assert!(
                matches!(result, Err(JobError::HostChanged)),
                "{}: {result:?}",
                request.capability
            );

            let mut unresolved = target.clone();
            unresolved.resolved_key = None;
            assert!(prepare_job(&request, &[unresolved], &project.scope, None, 0).is_err());
        }
    }

    #[tokio::test]
    async fn sftp_shares_the_liveness_checks_and_the_host_limit() {
        let project = Project::new();
        for request in sftp_requests() {
            let hosts = [host("a1", "web")];
            let job = || prepare_job(&request, &hosts, &project.scope, None, 0).expect("job");
            let limiter = HostLimiter::default();
            let dead = run_job(
                job(),
                &limiter,
                async || answer(CapabilityStatus::Failed),
                || panic!("the keychain must not be read for a dead request"),
                async |_, _, _| panic!("a dead request must not run"),
            )
            .await;
            assert!(dead.is_none());
            let _two = (limiter.acquire("a1").await, limiter.acquire("a1").await);
            let done = run_job(
                job(),
                &limiter,
                async || answer(CapabilityStatus::Running),
                || None,
                async |_, _, _| {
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
                prepare_job(&request, &[host("a1", "web")], &project.scope, None, 0).expect("job"),
                &limiter,
                async || answer(CapabilityStatus::Running),
                || None,
                async |_, _, _| {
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
            )
            .expect("job"),
            &HostLimiter::default(),
            async || answer(CapabilityStatus::Running),
            || None,
            async |_, _, action| run_action(&handle, action).await,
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
            prepare_job(request.unwrap(), &hosts, &project.scope, None, 0).map(|_| ())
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
        )
        .expect("job");
        assert_eq!(job.host.id, "a1");
    }

    // ---- 执行调度 ----

    fn job(timeout_secs: Option<u32>) -> Job {
        let mut request = exec_request("web");
        request.args["timeout_secs"] = timeout_secs.into();
        prepare_job(
            &request,
            &[host("a1", "web")],
            &LocalScope::default(),
            None,
            0,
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
                || panic!("the keychain must not be read for a dead request"),
                async |_, _, _| {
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
        for failing_query in [1, 2] {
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
                move || {
                    assert_eq!(failing_query, 2, "the keychain must not be read");
                    Some("s3cret".to_string())
                },
                async |_, _, _| panic!("an unconfirmed request must not run"),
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

    /// 只有命令可能已经发出时才提醒「可能已执行」。
    #[tokio::test]
    async fn only_failures_after_the_exec_request_say_the_command_may_have_run() {
        const SUFFIX: &str = "可能已在主机上执行";
        let message = |error| job_result("r", Err(error)).error.expect("error").message;
        let exec = |command: &str| Action::Exec {
            command: command.into(),
            timeout_secs: 5,
        };

        // 刚释放的端口:连接被拒绝。
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let closed = SshHost {
            host: "127.0.0.1".into(),
            port,
            ..host("a1", "web")
        };
        let refused = connect_and_run(closed, None, exec("echo hi"), Duration::from_secs(5))
            .await
            .expect_err("nobody is listening");
        assert!(matches!(refused, JobError::Ssh(_)), "{refused:?}");
        let before = [
            refused,
            JobError::ConnectTimeout,
            JobError::Ssh(SshError::AuthFailed),
            JobError::Ssh(SshError::UnknownHostKey {
                fingerprint: "SHA256:abc".into(),
                key_bytes: vec![1],
            }),
            JobError::Ssh(SshError::KeyChanged {
                fingerprint: "SHA256:def".into(),
            }),
        ];
        for error in before {
            let message = message(error);
            assert!(!message.contains(SUFFIX), "{message}");
        }

        let (_port, handle) = start_with(Quirks::default()).await;
        let lost = run_action(&handle, exec("drop")).await;
        let lost = message(lost.expect_err("the connection drops mid-command"));
        assert!(lost.contains(SUFFIX), "{lost}");
        // 连接已断,连 channel 都打不开:这一条没有发出。
        let unsent = run_action(&handle, exec("echo hi")).await;
        let unsent = message(unsent.expect_err("the connection is gone"));
        assert!(!unsent.contains(SUFFIX), "{unsent}");
    }

    /// 系统授权框可能停留几分钟,期间 agent 已取消:用户再点允许也不能执行。
    #[tokio::test]
    async fn liveness_is_rechecked_after_the_keychain_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let limiter = HostLimiter::default();
        let keychain_reads = Arc::new(AtomicUsize::new(0));
        let queries = Cell::new(0);
        let executions = Cell::new(0);
        let reads = keychain_reads.clone();
        let result = run_job(
            job(None),
            &limiter,
            async || {
                queries.set(queries.get() + 1);
                answer(if queries.get() == 1 {
                    CapabilityStatus::Running
                } else {
                    CapabilityStatus::Failed
                })
            },
            move || {
                reads.fetch_add(1, Ordering::SeqCst);
                Some("s3cret".to_string())
            },
            async |_, _, _| {
                executions.set(executions.get() + 1);
                Ok(outcome())
            },
        )
        .await;
        assert_eq!(keychain_reads.load(Ordering::SeqCst), 1);
        assert_eq!(queries.get(), 2);
        assert_eq!(executions.get(), 0);
        assert!(result.is_none());
        // 名额已归还:三个都能立即拿到。
        let mut held = Vec::new();
        for _ in 0..PER_HOST_INFLIGHT {
            held.push(acquires_soon(&limiter, "a1").await.expect("free slot"));
        }
    }

    #[tokio::test]
    async fn exec_checks_liveness_then_reads_the_password_then_runs() {
        let seen = RefCell::new(Vec::new());
        let result = run_job(
            job(Some(30)),
            &HostLimiter::default(),
            async || answer(CapabilityStatus::Running),
            || Some("s3cret".to_string()),
            async |host: SshHost, password, action| {
                let Action::Exec {
                    command,
                    timeout_secs: secs,
                } = action
                else {
                    panic!("expected a command")
                };
                seen.borrow_mut().push((host.id, password, command, secs));
                Ok(outcome())
            },
        )
        .await
        .expect("a result");
        assert_eq!(
            seen.into_inner(),
            [(
                "a1".to_string(),
                Some("s3cret".to_string()),
                COMMAND.to_string(),
                30
            )]
        );
        assert_eq!(result.request_id, "req-web");
        assert_eq!(result.status, CapabilityStatus::Ok);
        assert_eq!(result.value, Some(outcome()));
    }

    #[tokio::test]
    async fn exec_clamps_the_timeout_before_running() {
        for (requested, expected) in [(Some(0), 1), (None, 60), (Some(9999), 600)] {
            let used = Cell::new(0);
            run_job(
                job(requested),
                &HostLimiter::default(),
                async || answer(CapabilityStatus::Running),
                || None,
                async |_, _, action| {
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
    fn ssh_errors_map_to_prefixed_messages() {
        let mapped = |error: JobError| {
            let result = job_result("r1", Err(error));
            assert_eq!(result.request_id, "r1");
            let error = result.error.expect("error");
            (error.class, error.message)
        };
        let (_, m) = mapped(JobError::Ssh(SshError::UnknownHostKey {
            fingerprint: "SHA256:abc".into(),
            key_bytes: vec![1],
        }));
        assert!(m.starts_with("host_key_unverified"), "{m}");
        let (_, m) = mapped(JobError::Ssh(SshError::KeyChanged {
            fingerprint: "SHA256:def".into(),
        }));
        assert!(m.starts_with("host_key_changed"), "{m}");
        let (class, m) = mapped(JobError::Ssh(SshError::AuthFailed));
        assert_eq!(class, CapabilityErrorClass::Internal);
        assert!(m.starts_with("认证失败"), "{m}");
        assert_eq!(
            mapped(JobError::ConnectTimeout),
            (CapabilityErrorClass::Timeout, "连接主机超时".to_string())
        );
        let (class, m) = mapped(JobError::Ssh(russh::Error::Disconnect.into()));
        assert_eq!(class, CapabilityErrorClass::Internal);
        assert!(m.contains(&russh::Error::Disconnect.to_string()), "{m}");
    }

    #[tokio::test]
    async fn connect_phase_is_bounded() {
        // 接受连接但从不说话;不设上限时握手会一直等下去。
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let silent = tokio::spawn(async move {
            let _conn = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let target = SshHost {
            host: "127.0.0.1".into(),
            port,
            ..host("a1", "web")
        };
        let limit = Duration::from_millis(200);
        let echo = Action::Exec {
            command: "echo hi".into(),
            timeout_secs: 60,
        };
        let start = Instant::now();
        let result = connect_and_run(target, None, echo, limit).await;
        assert!(
            matches!(result, Err(JobError::ConnectTimeout)),
            "{result:?}"
        );
        assert!(start.elapsed() >= limit);
        assert!(start.elapsed() < Duration::from_secs(5));
        silent.abort();
    }

    async fn acquires_soon(limiter: &HostLimiter, host_id: &str) -> Option<HostSlot> {
        tokio::time::timeout(Duration::from_millis(50), limiter.acquire(host_id))
            .await
            .ok()
    }

    #[test]
    fn agent_connections_use_keepalive_but_not_an_inactivity_timeout() {
        let config = agent_client_config();
        assert_eq!(config.keepalive_interval, Some(Duration::from_secs(30)));
        assert_eq!(config.keepalive_max, 3);
        assert!(config.inactivity_timeout.is_none());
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
                    || None,
                    |_, _, _| async { panic!("must not run") },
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
    async fn a_change_while_the_keychain_prompt_is_open_stops_the_call() {
        let limiter = Arc::new(HostLimiter::default());
        let changer = limiter.clone();
        let result = run_job(
            job(None),
            &limiter,
            || async { answer(CapabilityStatus::Running) },
            // 授权框停留期间用户删了主机或改了口令。
            move || {
                changer.note_config_changed();
                Some("new-password".to_string())
            },
            |_, _, _| async { panic!("must not run with a stale authorization") },
        )
        .await
        .expect("one failed result");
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
            || None,
            |_, _, _| async { panic!("must not run") },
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
                    || None,
                    |_, _, _| async { Ok(outcome()) },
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
            || None,
            |_, _, _| async { Ok(outcome()) },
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
            || None,
            async |_, _, _| {
                assert!(acquires_soon(&limiter, "a1").await.is_none());
                Ok(outcome())
            },
        )
        .await
        .expect("a result");
        assert!(acquires_soon(&limiter, "a1").await.is_some());
    }
}
