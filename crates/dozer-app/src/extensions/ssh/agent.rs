//! 外部 agent 操作 SSH 主机:主机查找、审批门禁、执行调度(存活核对、同主机限流、
//! 连接超时),以及在已连接的会话上执行一条命令、截断输出、校验本地路径。
//!
//! 命令全文只出现在审批框的 `detail` 里;命令与凭据一律不进日志、Toast、错误消息。

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, CapabilityStatus,
};
use dozer_core::sync::LockRecover;
use dozer_panel_ssh::{
    EXEC_TIMEOUT_DEFAULT_SECS, EXEC_TIMEOUT_MAX_SECS, ExecParams, OUTPUT_CAP_BYTES,
    OUTPUT_HEAD_BYTES, PER_HOST_INFLIGHT,
};
use russh::ChannelMsg;
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::key_file::KeyLoadError;
use super::trust::host_fingerprint;
use super::{AuthMethod, Credential, SSH_OWNER, SshError, SshHost, handshake_with, t};
use crate::approval::{
    ApprovalAsk, ApprovalSummary, Decision, GateContext, RememberOffer, sanitize_line,
};

/// 握手(连接 + 主机密钥校验 + 认证)的上限;命令自己的超时从开 channel 才算起,
/// 不可达的主机否则要等操作系统的 TCP 超时。
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// 用户批准的那台主机已不是现在这台(或它的私钥文件被换过)。
const HOST_CHANGED: &str = "主机配置在等待审批期间被修改";

/// 主机查找失败。候选是 `(id, name)`,方便 agent 改用 id 重试。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HostLookupError {
    /// 没有匹配;候选为该项目的全部主机。
    NotFound { candidates: Vec<(String, String)> },
    /// 多台主机同名;候选只含重名的那几台。
    Ambiguous { candidates: Vec<(String, String)> },
}

impl HostLookupError {
    /// 给 agent 看的中文说明,列出候选(id + 名称)。
    pub(crate) fn message(&self) -> String {
        let (head, candidates) = match self {
            HostLookupError::NotFound { candidates } => ("找不到这台主机。可用主机", candidates),
            HostLookupError::Ambiguous { candidates } => {
                ("有多台主机重名,请改用 id 指定。候选", candidates)
            }
        };
        let list = candidates
            .iter()
            .map(|(id, name)| format!("id={id} 名称={name}"))
            .collect::<Vec<_>>()
            .join("; ");
        if list.is_empty() {
            format!("{head}:(该项目没有配置任何 SSH 主机)")
        } else {
            format!("{head}:{list}")
        }
    }
}

/// 先按 `id` 精确匹配;否则按 `name` 精确匹配,唯一才返回。
pub(crate) fn resolve_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
) -> Result<&'a SshHost, HostLookupError> {
    if let Some(h) = hosts.iter().find(|h| h.id == key) {
        return Ok(h);
    }
    let pair = |h: &SshHost| (h.id.clone(), h.name.clone());
    let named: Vec<&SshHost> = hosts.iter().filter(|h| h.name == key).collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(HostLookupError::NotFound {
            candidates: hosts.iter().map(pair).collect(),
        }),
        many => Err(HostLookupError::Ambiguous {
            candidates: many.iter().map(|h| pair(h)).collect(),
        }),
    }
}

/// 这次请求作用于哪台主机。`bound` 是用户已看过的那台:指纹含 `id`,所以这是按 id
/// 重新取并核对,主机没了或被改过都匹配不上;绝不退回按名称查找。
fn target_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
    bound: Option<&str>,
) -> Result<&'a SshHost, String> {
    match bound {
        Some(bound) => hosts
            .iter()
            .find(|h| host_fingerprint(h) == bound)
            .ok_or_else(|| HOST_CHANGED.to_string()),
        None => resolve_host(hosts, key).map_err(|e| e.message()),
    }
}

/// 解析失败只说明需要什么,不回显参数内容(里面有命令)。
fn exec_params(request: &CapabilityRequest) -> Result<ExecParams, String> {
    serde_json::from_value(request.args.clone()).map_err(|_| {
        "ssh_exec 参数无法解析:需要字符串 host 与 command,可选整数 timeout_secs".to_string()
    })
}

/// `ssh_*` 工具共用的审批门禁(登记在 `approval::GATES`)。
pub(crate) fn decide(ctx: &GateContext<'_>) -> Decision {
    let hosts = ctx.workspace.map(|ws| ws.ssh.hosts());
    let trust_available = ctx
        .workspace
        .is_some_and(|ws| ws.ssh.agent_trust_available());
    decide_for(ctx.request, hosts, trust_available, ctx.locale, ctx.bound)
}

/// [`decide`] 的纯逻辑;`hosts` 为 `None` 表示项目尚未载入;`trust_available`
/// 为假(见 `WorkspaceState::agent_trust_available`),或主机的私钥不允许放行时,从不放行,也不提供「不再询问」。
pub(super) fn decide_for(
    request: &CapabilityRequest,
    hosts: Option<&[SshHost]>,
    trust_available: bool,
    locale: &str,
    bound: Option<&str>,
) -> Decision {
    let Some(hosts) = hosts else {
        return Decision::Fail(
            CapabilityErrorClass::ProjectUnavailable,
            "项目尚未载入".into(),
        );
    };
    let target = exec_params(request)
        .and_then(|params| target_host(hosts, &params.host, bound).map(|host| (params, host)));
    let (params, host) = match target {
        Ok(target) => target,
        Err(message) => return Decision::Fail(CapabilityErrorClass::InvalidParams, message),
    };
    let trust_available = trust_available && host.key_allows_trust();
    if trust_available && host.agent_auto_approve {
        return Decision::Auto;
    }
    let fingerprint = host_fingerprint(host);
    let mut fields = vec![
        (t("agent.field_host", "Host", locale), host.name.clone()),
        (
            t("agent.field_address", "Address", locale),
            format!("{}@{}:{}", host.username, host.host, host.port),
        ),
    ];
    if let AuthMethod::PrivateKey { key_path } = &host.auth {
        // 先列真正会用的文件;配置的路径不同(经过符号链接)时也列出来。
        match &host.resolved_key {
            Some(key) => {
                fields.push((
                    t("agent.field_key_file", "Private key file", locale),
                    key.path.clone(),
                ));
                if key.path != *key_path {
                    fields.push((
                        t("agent.field_key_configured", "Configured key path", locale),
                        key_path.clone(),
                    ));
                }
            }
            None => fields.push((
                t(
                    "agent.field_key_unresolved",
                    "Private key file (not found, the command will fail)",
                    locale,
                ),
                key_path.clone(),
            )),
        }
    }
    fields.push((
        t("agent.field_agent", "Agent", locale),
        actor_label(request, locale),
    ));
    Decision::Ask(Box::new(ApprovalAsk {
        panel: "ssh",
        summary: ApprovalSummary {
            title: crate::i18n::panel_text_args(
                SSH_OWNER,
                "agent.exec_title",
                "Run a command on {host}",
                locale,
                &[("host", &host.name)],
            ),
            fields,
            detail: Some(params.command),
        },
        remember: trust_available.then(|| RememberOffer {
            label: t(
                "agent.remember",
                "Approve and stop asking for this host",
                locale,
            ),
            on_remember: crate::app::Message::Ssh(super::Message::AgentAutoApprove {
                project_id: request.project_id,
                host_id: host.id.clone(),
                fingerprint: fingerprint.clone(),
            }),
        }),
        bound: Some(fingerprint),
    }))
}

/// 请求指向的主机 id(审计日志用);解析不到为 `None`。
pub(crate) fn request_host_id(request: &CapabilityRequest, hosts: &[SshHost]) -> Option<String> {
    let key = request.args.get("host")?.as_str()?;
    resolve_host(hosts, key).ok().map(|host| host.id.clone())
}

fn actor_label(request: &CapabilityRequest, locale: &str) -> String {
    request
        .actor
        .clone()
        .unwrap_or_else(|| t("agent.unknown", "unknown", locale))
}

/// 免确认放行一条命令后给用户看的提示。
pub(crate) struct AutoRunNotice {
    pub(crate) host_id: String,
    /// Toast 去重键:同一台主机合并成一条。
    pub(crate) key: String,
    pub(crate) text: dozer_model::LocalizedText,
}

/// 只说谁、在哪台主机上,不含命令文本。不是 `ssh_exec` 或主机解析不到时为 `None`。
pub(crate) fn auto_run_notice(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    locale: &str,
    bound: Option<&str>,
) -> Option<AutoRunNotice> {
    if request.capability != dozer_panel_ssh::EXEC.decl.name {
        return None;
    }
    let params = exec_params(request).ok()?;
    let host = target_host(hosts, &params.host, bound).ok()?;
    Some(AutoRunNotice {
        host_id: host.id.clone(),
        key: format!("ssh-agent-auto-run:{}", host.id),
        text: crate::i18n::panel_keyed_args(
            SSH_OWNER,
            "agent.auto_ran",
            "{agent} ran a command on {host}",
            &[
                ("agent", &sanitize_line(&actor_label(request, locale))),
                ("host", &sanitize_line(&host.name)),
            ],
        ),
    })
}

/// `exec` 超时秒数:缺省 60,限制在 1..=600。
pub(crate) fn clamp_timeout_secs(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(EXEC_TIMEOUT_DEFAULT_SECS)
        .clamp(1, EXEC_TIMEOUT_MAX_SECS)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CappedOutput {
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) omitted_bytes: usize,
}

fn is_utf8_continuation(b: u8) -> bool {
    b & 0b1100_0000 == 0b1000_0000
}

/// 超过 `OUTPUT_CAP_BYTES` 时保留开头 `OUTPUT_HEAD_BYTES` 与结尾
/// `OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES` 字节,中间换成一行省略标记。
///
/// 切点向内移到 UTF-8 字符边界,所以不会劈开多字节字符;`omitted_bytes` 是实际
/// 省略的字节数(`>= len - OUTPUT_CAP_BYTES`,纯 ASCII 时恰好相等)。解码为有损
/// 转换,非法 UTF-8 变成 U+FFFD,不会 panic。
#[cfg(test)]
fn cap_output(bytes: &[u8]) -> CappedOutput {
    cap_output_with_dropped(bytes, 0)
}

/// 同 [`cap_output`],但收集阶段已从 `bytes` 中间(保留的头尾之间)丢掉了
/// `already_dropped` 字节,一并计入省略数。
fn cap_output_with_dropped(bytes: &[u8], already_dropped: usize) -> CappedOutput {
    if bytes.len() <= OUTPUT_CAP_BYTES {
        return CappedOutput {
            text: String::from_utf8_lossy(bytes).into_owned(),
            truncated: false,
            omitted_bytes: 0,
        };
    }
    let mut head_end = OUTPUT_HEAD_BYTES;
    while head_end > 0 && is_utf8_continuation(bytes[head_end]) {
        head_end -= 1;
    }
    let mut tail_start = bytes.len() - (OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES);
    while tail_start < bytes.len() && is_utf8_continuation(bytes[tail_start]) {
        tail_start += 1;
    }
    let omitted_bytes = tail_start - head_end + already_dropped;
    let text = format!(
        "{}\n…省略 {} 字节…\n{}",
        String::from_utf8_lossy(&bytes[..head_end]),
        omitted_bytes,
        String::from_utf8_lossy(&bytes[tail_start..]),
    );
    CappedOutput {
        text,
        truncated: true,
        omitted_bytes,
    }
}

/// 单路输出在内存里的上限。
const STREAM_BUFFER_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 收集一路输出,内存有界。超过上限时丢弃中间部分而不是停止收集——日志类输出的结尾
/// 往往更重要,所以头尾都必须是真实的头尾,省略字节数也保持精确。
#[derive(Default)]
struct StreamBuffer {
    bytes: Vec<u8>,
    dropped: usize,
}

impl StreamBuffer {
    fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > STREAM_BUFFER_MAX_BYTES {
            // 头尾各留 `OUTPUT_CAP_BYTES`,都比 `cap_output` 最终要的多,因此它的
            // 切点总落在连续的真实数据里,字符边界判断不受拼接影响。
            let cut = OUTPUT_CAP_BYTES..self.bytes.len() - OUTPUT_CAP_BYTES;
            self.dropped += cut.len();
            self.bytes.drain(cut);
        }
    }

    fn finish(&self) -> CappedOutput {
        cap_output_with_dropped(&self.bytes, self.dropped)
    }
}

/// 一次远端命令执行的结果;序列化后就是 `ssh_exec` 工具的返回值。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ExecOutcome {
    /// 超时、被信号终止或服务端没有上报时为 `None`。
    pub(crate) exit_code: Option<u32>,
    /// 终止命令的信号名,不带 `SIG` 前缀(如 `KILL`)。
    pub(crate) signal: Option<String>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    /// 任一路输出被截断即为真。
    pub(crate) truncated: bool,
    pub(crate) timed_out: bool,
    pub(crate) duration_ms: u64,
}

/// 在已连接的会话上执行一条命令:不申请 PTY,stdin 立即 EOF。
///
/// `timeout_secs` 覆盖开 channel 到命令结束的全过程;到期只关闭 channel(连接留给
/// 调用方),返回已收到的输出与 `timed_out: true`。服务端拒绝执行、或连接在命令结束前
/// 断开时返回 `Err`,不伪装成正常结束。
pub(crate) async fn run_exec<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    command: &str,
    timeout_secs: u32,
) -> Result<ExecOutcome, SshError> {
    let start = Instant::now();
    let mut stdout = StreamBuffer::default();
    let mut stderr = StreamBuffer::default();
    let mut exit_code = None;
    let mut signal = None;
    // 放在计时块外面,超时后才能关闭它。
    let mut opened = None;

    let run = async {
        let channel = opened.insert(handle.channel_open_session().await?);
        channel.exec(true, command).await?;
        channel.eof().await?;
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Data { data }) => stdout.push(&data),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => stderr.push(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => exit_code = Some(exit_status),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    signal = Some(match signal_name {
                        russh::Sig::Custom(name) => name,
                        known => format!("{known:?}"),
                    });
                }
                Some(ChannelMsg::Failure) => return Err(russh::Error::RequestDenied),
                Some(ChannelMsg::Close) => return Ok(()),
                // 没有 Close 就断流 = 连接断了;已拿到退出结果的话仍算执行完。
                None if exit_code.is_some() || signal.is_some() => return Ok(()),
                None => return Err(russh::Error::Disconnect),
                Some(_) => {}
            }
        }
    };
    let finished = tokio::time::timeout(Duration::from_secs(timeout_secs.into()), run).await;

    let timed_out = finished.is_err();
    // 正常收到 Close 时 russh 已回应关闭;超时与被拒绝都要主动关,否则远端 channel 会留着。
    if !matches!(finished, Ok(Ok(())))
        && let Some(channel) = &opened
    {
        // 会话任务可能正堵在往本 channel 投递数据上,关闭请求不能无限等。
        let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    }
    if let Ok(result) = finished {
        result?;
    }

    let (stdout, stderr) = (stdout.finish(), stderr.finish());
    Ok(ExecOutcome {
        exit_code: if timed_out { None } else { exit_code },
        signal,
        truncated: stdout.truncated || stderr.truncated,
        stdout: stdout.text,
        stderr: stderr.text,
        timed_out,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

/// 一次性执行失败的原因。
#[derive(Debug)]
pub(crate) enum ExecError {
    ConnectTimeout,
    /// 私钥文件已不是载入主机时解析到的那个;没有发起连接。
    HostChanged,
    Ssh(SshError),
}

/// 握手(含主机密钥校验与认证)后执行一条命令;连接随返回关闭。`connect_timeout`
/// 只管握手,命令的时限是 `timeout_secs`。
pub(crate) async fn ssh_exec_once(
    host: SshHost,
    password: Option<String>,
    command: String,
    timeout_secs: u32,
    connect_timeout: Duration,
) -> Result<ExecOutcome, ExecError> {
    let connect = async {
        let credential = load_credential(&host, password).await?;
        handshake_with(&host, || Ok(credential))
            .await
            .map_err(ExecError::Ssh)
    };
    let handle = tokio::time::timeout(connect_timeout, connect)
        .await
        .map_err(|_| ExecError::ConnectTimeout)??;
    run_exec(&handle, &command, timeout_secs)
        .await
        .map_err(ExecError::Ssh)
}

/// 连接之前取好凭据。私钥只从载入主机时解析到的文件读,绝不按 `key_path` 重新找。
async fn load_credential(
    host: &SshHost,
    password: Option<String>,
) -> Result<Credential, ExecError> {
    if host.auth == AuthMethod::Password {
        return Ok(Credential::Password(password.unwrap_or_default()));
    }
    let key = host.resolved_key.clone().ok_or(ExecError::HostChanged)?;
    match tokio::task::spawn_blocking(move || key.load(password.as_deref())).await {
        Ok(Ok(key)) => Ok(Credential::Key(key)),
        Ok(Err(KeyLoadError::Ssh(error))) => Err(ExecError::Ssh(error)),
        Ok(Err(KeyLoadError::Changed)) | Err(_) => Err(ExecError::HostChanged),
    }
}

/// 同一台主机同时在途的调用上限(`PER_HOST_INFLIGHT`),超出的按先后排队,避免打满
/// 远端 `sshd` 的 `MaxStartups`。每台主机一个信号量,条目数以配置过的主机数为界。
#[derive(Default)]
pub(crate) struct HostLimiter {
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
}

/// 占用中的一个名额,drop 时归还。
pub(crate) struct HostSlot {
    _permit: OwnedSemaphorePermit,
}

impl HostLimiter {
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

/// 进程级限流器:上限针对远端主机,与哪个项目、哪个面板发起无关;执行又跑在脱离
/// `App` 的后台任务里,所以用静态量而不是挂在 `App` 上逐层传。
pub(crate) fn host_limiter() -> &'static HostLimiter {
    static LIMITER: LazyLock<HostLimiter> = LazyLock::new(HostLimiter::default);
    &LIMITER
}

/// 一条已放行、主机已确定的 `ssh_exec`。含命令全文,故不实现 `Debug`。
pub(crate) struct ExecJob {
    request_id: String,
    host: SshHost,
    command: String,
    timeout_secs: u32,
}

impl ExecJob {
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.host.id
    }

    #[cfg(test)]
    pub(super) fn host(&self) -> &SshHost {
        &self.host
    }
}

/// 确定在哪台主机上执行什么;`bound` 见 [`target_host`]。`Err` 是给 agent 的说明
/// (参数类错误)。
pub(crate) fn prepare_exec(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    bound: Option<&str>,
) -> Result<ExecJob, String> {
    let params = exec_params(request)?;
    let mut host = target_host(hosts, &params.host, bound)?.clone();
    if let AuthMethod::PrivateKey { key_path } = &mut host.auth {
        let Some(key) = &host.resolved_key else {
            return Err(
                "找不到这台主机的私钥文件:请让用户在 Dozer 的 SSH 面板里改成已存在文件的绝对路径"
                    .to_string(),
            );
        };
        // 任务从此只认解析到的文件,配置的路径不再起作用。
        key_path.clone_from(&key.path);
    }
    Ok(ExecJob {
        request_id: request.request_id.clone(),
        host,
        command: params.command,
        timeout_secs: clamp_timeout_secs(params.timeout_secs),
    })
}

/// 执行一条已放行的命令:排到名额 → 核对请求仍在等待 → 读钥匙串 → 再核对 → 执行。
///
/// 不能执行一个已无人等待的请求,而两处等待都可能很久:排队(以及 agent 取消后审批框
/// 最多 2 秒才撤掉)之后核对一次,免得为作废的请求弹钥匙串授权框;授权框本身又可能
/// 停留几分钟,所以拿到口令后、握手前再核对一次。任一次查询结果不是 `Running`(含
/// 查询失败)就返回 `None`:不执行,也没有结果可报。
pub(crate) async fn run_exec_job<Q, QF, QE, P, E, EF>(
    job: ExecJob,
    limiter: &HostLimiter,
    query: Q,
    password: P,
    exec: E,
) -> Option<CapabilityResult>
where
    Q: Fn() -> QF,
    QF: Future<Output = Result<CapabilityResult, QE>>,
    P: FnOnce() -> Option<String> + Send + 'static,
    E: FnOnce(SshHost, Option<String>, String, u32) -> EF,
    EF: Future<Output = Result<ExecOutcome, ExecError>>,
{
    let _slot = limiter.acquire(&job.host.id).await;
    if !is_running(query().await) {
        return None;
    }
    // 读钥匙串可能弹系统授权框并阻塞,不能占住异步线程。
    let password = tokio::task::spawn_blocking(password).await.ok().flatten();
    if !is_running(query().await) {
        drop(password);
        return None;
    }
    let outcome = exec(job.host, password, job.command, job.timeout_secs).await;
    Some(exec_result(&job.request_id, outcome))
}

fn is_running<E>(answer: Result<CapabilityResult, E>) -> bool {
    matches!(answer, Ok(answer) if answer.status == CapabilityStatus::Running)
}

/// 执行结局 → 回给 agent 的结果。
pub(super) fn exec_result(
    request_id: &str,
    outcome: Result<ExecOutcome, ExecError>,
) -> CapabilityResult {
    let (class, message) = match outcome {
        Ok(outcome) => {
            let value = serde_json::to_value(outcome).expect("ExecOutcome 总能序列化");
            return CapabilityResult::ok(request_id, value);
        }
        Err(ExecError::ConnectTimeout) => {
            (CapabilityErrorClass::Timeout, "连接主机超时".to_string())
        }
        Err(ExecError::HostChanged) => (
            CapabilityErrorClass::InvalidParams,
            HOST_CHANGED.to_string(),
        ),
        Err(ExecError::Ssh(error)) => {
            let message = host_key_message(&error).unwrap_or_else(|| match error {
                SshError::AuthFailed => {
                    "认证失败:请让用户在 Dozer 的 SSH 面板里检查这台主机的密码或私钥".to_string()
                }
                other => {
                    format!("SSH 连接或执行出错({other});命令若已发出,可能已在主机上执行")
                }
            });
            (CapabilityErrorClass::Internal, message)
        }
    };
    CapabilityResult::failed(request_id, class, message)
}

/// 校验 agent 给的本地路径:相对路径按项目根解析;符号链接与 `..` 解析后必须仍在
/// 项目根内,且是已存在的普通文件(首版只传单个文件)。返回规范化后的路径。
#[allow(dead_code)] // wired in by Task 7(SFTP 上传/下载)
pub(crate) fn check_local_path(project_root: &Path, local_path: &Path) -> Result<PathBuf, String> {
    let root = project_root
        .canonicalize()
        .map_err(|_| "项目目录不可用".to_string())?;
    let joined = if local_path.is_absolute() {
        local_path.to_path_buf()
    } else {
        root.join(local_path)
    };
    let canon = joined
        .canonicalize()
        .map_err(|_| "本地路径不存在或无法访问".to_string())?;
    if !canon.starts_with(&root) {
        return Err("本地路径必须在项目目录内".to_string());
    }
    if !canon.is_file() {
        return Err("本地路径必须是文件(暂不支持目录)".to_string());
    }
    Ok(canon)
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
    use super::*;
    use crate::extensions::ssh::key_file::ResolvedKey;
    use crate::extensions::ssh::{AuthMethod, SshError, SshHost};
    use std::path::Path;

    fn host(id: &str, name: &str) -> SshHost {
        SshHost {
            id: id.into(),
            name: name.into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            auth: AuthMethod::Password,
            agent_auto_approve: false,
            resolved_key: None,
        }
    }

    #[test]
    fn resolve_by_id_wins_over_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "b2").unwrap().name, "db");
    }

    #[test]
    fn resolve_by_exact_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "web").unwrap().id, "a1");
    }

    #[test]
    fn duplicate_names_are_ambiguous_and_list_both() {
        let hosts = vec![host("a1", "web"), host("b2", "web"), host("c3", "db")];
        let err = resolve_host(&hosts, "web").unwrap_err();
        match &err {
            HostLookupError::Ambiguous { candidates } => assert_eq!(
                candidates,
                &vec![
                    ("a1".to_string(), "web".to_string()),
                    ("b2".into(), "web".into())
                ]
            ),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("b2"));
    }

    #[test]
    fn name_equal_to_another_hosts_id_resolves_by_id() {
        let hosts = vec![host("x", "other"), host("y", "x")];
        assert_eq!(resolve_host(&hosts, "x").unwrap().id, "x");
    }

    #[test]
    fn missing_host_lists_candidates() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        let err = resolve_host(&hosts, "nope").unwrap_err();
        match &err {
            HostLookupError::NotFound { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected NotFound, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("db"));
    }

    #[test]
    fn clamp_timeout_defaults_and_bounds() {
        assert_eq!(clamp_timeout_secs(None), 60);
        assert_eq!(clamp_timeout_secs(Some(0)), 1);
        assert_eq!(clamp_timeout_secs(Some(30)), 30);
        assert_eq!(clamp_timeout_secs(Some(9999)), 600);
    }

    #[test]
    fn cap_output_keeps_head_and_tail_and_marks_the_gap() {
        let mut bytes = vec![b'a'; 16_384];
        bytes.extend(vec![b'm'; 70_000 - 16_384 - 49_152]);
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 70_000);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 70_000 - 65_536);
        let marker = format!("\n…省略 {} 字节…\n", 70_000 - 65_536);
        let (head, tail) = out.text.split_once(&marker).expect("marker present once");
        assert_eq!(head.len(), 16_384);
        assert!(head.bytes().all(|b| b == b'a'));
        assert_eq!(tail.len(), 65_536 - 16_384);
        assert!(tail.bytes().all(|b| b == b'z'));
    }

    #[test]
    fn cap_output_small_input_is_untouched() {
        let out = cap_output("hello 世界".as_bytes());
        assert_eq!(out.text, "hello 世界");
        assert!(!out.truncated);
        assert_eq!(out.omitted_bytes, 0);
        let exact = vec![b'x'; 65_536];
        assert!(!cap_output(&exact).truncated);
    }

    #[test]
    fn cap_output_never_splits_a_multibyte_char() {
        // 3 字节字符,两个切点都不会落在字符边界上。
        let s = "中".repeat(40_000);
        let out = cap_output(s.as_bytes());
        assert!(out.truncated);
        assert!(!out.text.contains('\u{FFFD}'));
        assert!(out.omitted_bytes >= s.len() - 65_536);
        assert!(out.omitted_bytes < s.len());
    }

    #[test]
    fn cap_output_replaces_invalid_utf8() {
        let mut bytes = vec![0xFF, 0xFE, b'a'];
        let out = cap_output(&bytes);
        assert!(out.text.contains('\u{FFFD}'));
        bytes = vec![0xFF; 200_000];
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert!(out.text.contains('\u{FFFD}'));
    }

    fn root_with_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), "x").unwrap();
        (dir, root)
    }

    #[test]
    fn local_path_inside_root_is_ok() {
        let (_d, root) = root_with_file();
        let canon = root.canonicalize().unwrap().join("sub/a.txt");
        assert_eq!(
            check_local_path(&root, Path::new("sub/a.txt")).unwrap(),
            canon
        );
        assert_eq!(
            check_local_path(&root, &root.join("sub/a.txt")).unwrap(),
            canon
        );
    }

    #[test]
    fn local_path_with_dotdot_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        std::fs::write(d.path().join("secret.txt"), "s").unwrap();
        assert!(check_local_path(&root, Path::new("../secret.txt")).is_err());
        assert!(check_local_path(&root, Path::new("sub/../../secret.txt")).is_err());
    }

    #[test]
    fn local_path_symlink_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        let secret = d.path().join("secret.txt");
        std::fs::write(&secret, "s").unwrap();
        std::os::unix::fs::symlink(&secret, root.join("link.txt")).unwrap();
        assert!(check_local_path(&root, Path::new("link.txt")).is_err());
    }

    #[test]
    fn local_path_directory_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub")).is_err());
    }

    #[test]
    fn local_path_nonexistent_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub/missing.txt")).is_err());
    }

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

    use crate::extensions::ssh::test_server::start_and_connect;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn run_exec_returns_stdout_stderr_and_exit_code() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "echo hi", 5).await.unwrap();
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.signal, None);
        assert!(!out.truncated && !out.timed_out);

        // 同一条连接上再执行一次:两路输出不能混在一起。
        let out = run_exec(&handle, "both", 5).await.unwrap();
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
        assert_eq!(out.exit_code, Some(0));
    }

    #[tokio::test]
    async fn run_exec_reports_nonzero_exit_code() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "fail", 5).await.unwrap();
        assert_eq!(out.exit_code, Some(3));
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr, "boom\n");
    }

    #[tokio::test]
    async fn run_exec_closes_stdin_so_a_cat_does_not_hang() {
        let (_port, handle) = start_and_connect().await;
        let start = Instant::now();
        let out = run_exec(&handle, "cat", 30).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
    }

    #[tokio::test]
    async fn run_exec_times_out_and_marks_timed_out() {
        let (_port, handle) = start_and_connect().await;
        let start = Instant::now();
        let out = run_exec(&handle, "sleep", 1).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(out.timed_out);
        assert_eq!(out.exit_code, None);
        assert!(out.duration_ms >= 1_000);
        // 超时只关 channel,连接仍可用。
        let again = run_exec(&handle, "echo hi", 5).await.unwrap();
        assert_eq!(again.stdout, "hi\n");
    }

    #[tokio::test]
    async fn run_exec_timeout_keeps_the_output_so_far() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "partial", 1).await.unwrap();
        assert!(out.timed_out);
        assert_eq!(out.stdout, "so far\n");
        assert_eq!(out.exit_code, None);
    }

    #[tokio::test]
    async fn run_exec_caps_huge_output_and_marks_truncated() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "big", 5).await.unwrap();
        assert!(out.truncated);
        assert_eq!(out.exit_code, Some(0));
        let marker = format!("\n…省略 {} 字节…\n", 200_000 - OUTPUT_CAP_BYTES);
        assert!(out.stdout.contains(&marker));
        assert_eq!(out.stdout.len(), OUTPUT_CAP_BYTES + marker.len());
    }

    #[tokio::test]
    async fn run_exec_survives_invalid_utf8_output() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "badutf8", 5).await.unwrap();
        assert_eq!(out.stdout, "fo\u{FFFD}\u{FFFD}o");
        assert_eq!(out.exit_code, Some(0));
    }

    #[tokio::test]
    async fn run_exec_reports_the_signal_that_killed_the_command() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "killed", 5).await.unwrap();
        assert_eq!(out.signal.as_deref(), Some("KILL"));
        assert_eq!(out.exit_code, None);
    }

    #[tokio::test]
    async fn run_exec_errors_when_refused_or_disconnected() {
        // 这两种情况都不能伪装成"正常结束、没有输出"。
        for command in ["refuse", "drop"] {
            let (_port, handle) = start_and_connect().await;
            let res = run_exec(&handle, command, 5).await;
            assert!(matches!(res, Err(SshError::Russh(_))), "{command}: {res:?}");
        }
    }

    #[test]
    fn exec_outcome_serializes_with_the_agent_facing_field_names() {
        let out = ExecOutcome {
            exit_code: Some(0),
            signal: None,
            stdout: "o".into(),
            stderr: "e".into(),
            truncated: false,
            timed_out: false,
            duration_ms: 7,
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!({
                "exit_code": 0, "signal": null, "stdout": "o", "stderr": "e",
                "truncated": false, "timed_out": false, "duration_ms": 7
            })
        );
    }

    #[test]
    fn stream_buffer_is_bounded_and_keeps_the_real_head_and_tail() {
        let chunk = vec![b'm'; 32_768];
        let mut buf = StreamBuffer::default();
        buf.push(b"HEAD");
        let mut total = 4;
        for _ in 0..400 {
            buf.push(&chunk);
            total += chunk.len();
            assert!(buf.bytes.len() <= STREAM_BUFFER_MAX_BYTES);
        }
        buf.push(b"TAIL");
        total += 4;
        assert!(total > 2 * STREAM_BUFFER_MAX_BYTES);
        let out = buf.finish();
        assert!(out.truncated);
        assert!(out.text.starts_with("HEAD") && out.text.ends_with("TAIL"));
        assert_eq!(out.omitted_bytes, total - OUTPUT_CAP_BYTES);
        assert!(
            out.text
                .contains(&format!("…省略 {} 字节…", out.omitted_bytes))
        );
    }

    #[test]
    fn stream_buffer_never_splits_a_multibyte_char_when_dropping() {
        let mut buf = StreamBuffer::default();
        let chunk = "中".repeat(10_000);
        for _ in 0..200 {
            buf.push(chunk.as_bytes());
        }
        assert!(buf.dropped > 0);
        assert!(!buf.finish().text.contains('\u{FFFD}'));
    }

    // ---- 审批门禁 ----

    use dozer_core::protocol::CapabilityConcurrency;
    use std::cell::{Cell, RefCell};

    const COMMAND: &str = "rm -rf /srv/cache && echo done-marker";

    fn exec_request(host: &str) -> CapabilityRequest {
        CapabilityRequest {
            request_id: format!("req-{host}"),
            project_id: 7,
            capability: "ssh_exec".into(),
            args: serde_json::json!({ "host": host, "command": COMMAND }),
            deadline_ms: u64::MAX,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: true,
            actor: Some("Claude".into()),
        }
    }

    fn auto_host(id: &str, name: &str) -> SshHost {
        SshHost {
            agent_auto_approve: true,
            ..host(id, name)
        }
    }

    fn expect_ask(decision: Decision) -> ApprovalAsk {
        match decision {
            Decision::Ask(ask) => *ask,
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    fn ask_for(hosts: &[SshHost], key: &str) -> ApprovalAsk {
        expect_ask(decide_for(
            &exec_request(key),
            Some(hosts),
            true,
            "zh-CN",
            None,
        ))
    }

    #[test]
    fn decide_asks_by_default() {
        ask_for(&[host("a1", "web")], "web");
    }

    #[test]
    fn decide_auto_when_the_host_is_flagged() {
        let hosts = [auto_host("a1", "web"), host("b2", "db")];
        let decide = |key| decide_for(&exec_request(key), Some(&hosts), true, "zh-CN", None);
        assert!(matches!(decide("web"), Decision::Auto));
        assert!(matches!(decide("db"), Decision::Ask(_)));
    }

    #[test]
    fn decide_never_auto_approves_without_a_usable_trust_store() {
        let hosts = [auto_host("a1", "web")];
        let ask = expect_ask(decide_for(
            &exec_request("web"),
            Some(&hosts),
            false,
            "zh-CN",
            None,
        ));
        assert!(ask.remember.is_none());
    }

    #[test]
    fn decide_fails_with_candidates_for_an_ambiguous_host() {
        // 即使重名的都已放行也不猜。
        let hosts = [auto_host("a1", "web"), auto_host("b2", "web")];
        match decide_for(&exec_request("web"), Some(&hosts), true, "zh-CN", None) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(
                    message.contains("a1") && message.contains("b2"),
                    "{message}"
                )
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn decide_fails_when_the_project_is_not_loaded() {
        let request = exec_request("web");
        match decide(&GateContext {
            request: &request,
            workspace: None,
            locale: "zh-CN",
            bound: None,
        }) {
            Decision::Fail(CapabilityErrorClass::ProjectUnavailable, message) => {
                assert_eq!(message, "项目尚未载入")
            }
            other => panic!("expected ProjectUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn decide_fails_on_malformed_args_without_echoing_them() {
        let mut request = exec_request("web");
        request.args = serde_json::json!({ "command": COMMAND });
        match decide_for(
            &request,
            Some(&[auto_host("a1", "web")]),
            true,
            "zh-CN",
            None,
        ) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(!message.contains("done-marker"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn ask_summary_shows_the_whole_command_and_the_host() {
        let long = format!("{COMMAND}\n{}", "x".repeat(5_000));
        let mut request = exec_request("web");
        request.args["command"] = long.clone().into();
        let hosts = [host("a1", "web")];
        let ask = expect_ask(decide_for(&request, Some(&hosts), true, "zh-CN", None));
        assert_eq!(ask.panel, "ssh");
        assert_eq!(ask.summary.title, "在 web 上执行命令");
        let values: Vec<&str> = ask.summary.fields.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(values, ["web", "u@h:22", "Claude"]);
        assert_eq!(ask.summary.detail.as_deref(), Some(long.as_str()));

        request.actor = None;
        let ask = expect_ask(decide_for(&request, Some(&hosts), true, "zh-CN", None));
        assert_eq!(ask.summary.fields[2].1, "未知");
    }

    #[test]
    fn ask_offers_remember_that_targets_this_host() {
        let ask = ask_for(&[host("z9", "db"), host("a1", "web")], "web");
        let offer = ask.remember.expect("remember offer");
        assert_eq!(offer.label, "批准并对这台主机不再询问");
        match offer.on_remember {
            crate::app::Message::Ssh(crate::extensions::ssh::Message::AgentAutoApprove {
                project_id,
                host_id,
                fingerprint,
            }) => {
                assert_eq!(project_id, 7);
                assert_eq!(host_id, "a1");
                assert_eq!(Some(fingerprint), ask.bound);
            }
            other => panic!("unexpected message {other:?}"),
        }
    }

    // ---- 执行绑定展示过的主机 ----

    fn prepare_error(hosts: &[SshHost], bound: Option<&str>) -> String {
        match prepare_exec(&exec_request("web"), hosts, bound) {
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

    fn key_host(key_path: &str) -> SshHost {
        SshHost {
            auth: AuthMethod::PrivateKey {
                key_path: key_path.into(),
            },
            resolved_key: Some(ResolvedKey::fake(key_path)),
            ..host("a1", "web")
        }
    }

    #[test]
    fn a_key_swapped_while_an_approval_waits_makes_the_execution_fail_as_changed() {
        let bound = ask_for(&[key_host("/keys/deploy")], "web").bound.unwrap();
        assert!(
            prepare_exec(
                &exec_request("web"),
                &[key_host("/keys/deploy")],
                Some(&bound)
            )
            .is_ok()
        );
        assert_eq!(
            prepare_error(&[key_host("/keys/admin")], Some(&bound)),
            "主机配置在等待审批期间被修改"
        );
    }

    #[test]
    fn the_approval_dialog_lists_the_key_file_for_key_auth_hosts() {
        let field = |h: SshHost| {
            let fields = ask_for(&[h], "web").summary.fields;
            fields.into_iter().find(|(label, _)| label == "私钥文件")
        };
        let (_, path) = field(key_host("/keys/deploy")).expect("key file field");
        assert_eq!(path, "/keys/deploy");
        assert!(field(host("a1", "web")).is_none());
    }

    #[test]
    fn exec_follows_the_shown_host_not_the_name() {
        let bound = ask_for(&[host("a1", "web")], "web").bound.unwrap();
        // 等待期间 a1 改名,另一台主机占用了原来的名字。
        let hosts = [host("b2", "web"), host("a1", "renamed")];
        let job = prepare_exec(&exec_request("web"), &hosts, Some(&bound)).expect("job");
        assert_eq!(job.host.id, "a1");
    }

    #[test]
    fn a_waiting_request_is_not_auto_approved_by_another_hosts_flag() {
        let bound = ask_for(&[host("a1", "web")], "web").bound.unwrap();
        // 名字现在指向已放行的 b2,但用户看到的是 a1。
        let hosts = [auto_host("b2", "web"), host("a1", "renamed")];
        let again = decide_for(
            &exec_request("web"),
            Some(&hosts),
            true,
            "zh-CN",
            Some(&bound),
        );
        assert!(matches!(again, Decision::Ask(_)), "{again:?}");
    }

    #[test]
    fn the_binding_has_no_key_path() {
        let mut h = host("a1", "web");
        h.auth = AuthMethod::PrivateKey {
            key_path: "/home/me/id_secret".into(),
        };
        let bound = ask_for(&[h], "web").bound.unwrap();
        assert!(!bound.contains("id_secret"), "{bound}");
    }

    // ---- 执行调度 ----

    fn job(timeout_secs: Option<u32>) -> ExecJob {
        let mut request = exec_request("web");
        request.args["timeout_secs"] = timeout_secs.into();
        prepare_exec(&request, &[host("a1", "web")], None).expect("job")
    }

    fn outcome() -> ExecOutcome {
        ExecOutcome {
            exit_code: Some(0),
            signal: None,
            stdout: "o".into(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            duration_ms: 1,
        }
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
            Err("daemon 断开".to_string()),
        ];
        for gone in answers {
            let ran = Cell::new(false);
            let result = run_exec_job(
                job(None),
                &HostLimiter::default(),
                async || gone.clone(),
                || panic!("the keychain must not be read for a dead request"),
                async |_, _, _, _| {
                    ran.set(true);
                    Ok(outcome())
                },
            )
            .await;
            assert!(result.is_none());
            assert!(!ran.get(), "a dead request must not execute");
        }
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
        let result = run_exec_job(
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
            async |_, _, _, _| {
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
        let result = run_exec_job(
            job(Some(30)),
            &HostLimiter::default(),
            async || answer(CapabilityStatus::Running),
            || Some("s3cret".to_string()),
            async |host: SshHost, password, command, secs| {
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
        assert_eq!(result.value, Some(serde_json::to_value(outcome()).unwrap()));
    }

    #[tokio::test]
    async fn exec_clamps_the_timeout_before_running() {
        for (requested, expected) in [(Some(0), 1), (None, 60), (Some(9999), 600)] {
            let used = Cell::new(0);
            run_exec_job(
                job(requested),
                &HostLimiter::default(),
                async || answer(CapabilityStatus::Running),
                || None,
                async |_, _, _, secs| {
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
        let mapped = |error: ExecError| {
            let result = exec_result("r1", Err(error));
            assert_eq!(result.request_id, "r1");
            let error = result.error.expect("error");
            (error.class, error.message)
        };
        let (_, m) = mapped(ExecError::Ssh(SshError::UnknownHostKey {
            fingerprint: "SHA256:abc".into(),
            key_bytes: vec![1],
        }));
        assert!(m.starts_with("host_key_unverified"), "{m}");
        let (_, m) = mapped(ExecError::Ssh(SshError::KeyChanged {
            fingerprint: "SHA256:def".into(),
        }));
        assert!(m.starts_with("host_key_changed"), "{m}");
        let (class, m) = mapped(ExecError::Ssh(SshError::AuthFailed));
        assert_eq!(class, CapabilityErrorClass::Internal);
        assert!(m.starts_with("认证失败"), "{m}");
        assert_eq!(
            mapped(ExecError::ConnectTimeout),
            (CapabilityErrorClass::Timeout, "连接主机超时".to_string())
        );
        let (class, m) = mapped(ExecError::Ssh(russh::Error::Disconnect.into()));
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
        let start = Instant::now();
        let result = ssh_exec_once(target, None, "echo hi".into(), 60, limit).await;
        assert!(
            matches!(result, Err(ExecError::ConnectTimeout)),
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
        run_exec_job(
            job(None),
            &limiter,
            async || {
                assert!(acquires_soon(&limiter, "a1").await.is_none());
                answer(CapabilityStatus::Running)
            },
            || None,
            async |_, _, _, _| {
                assert!(acquires_soon(&limiter, "a1").await.is_none());
                Ok(outcome())
            },
        )
        .await
        .expect("a result");
        assert!(acquires_soon(&limiter, "a1").await.is_some());
    }

    // ---- 自动放行的提示 ----

    #[test]
    fn auto_approved_calls_use_a_keyed_toast_without_the_command_text() {
        let hosts = [auto_host("a1", "web"), auto_host("b2", "db")];
        let notice =
            |key: &str| auto_run_notice(&exec_request(key), &hosts, "zh-CN", None).expect("notice");
        let web = notice("web");
        assert_eq!(
            crate::i18n::render_localized(&web.text, "zh-CN"),
            "Claude 在 web 上执行了一条命令"
        );
        assert!(!format!("{:?}{}", web.text, web.key).contains("done-marker"));
        assert_eq!(web.host_id, "a1");
        // 同一台主机合并,不同主机分开。
        assert_eq!(web.key, notice("a1").key);
        assert_ne!(web.key, notice("db").key);
        assert_eq!(
            request_host_id(&exec_request("web"), &hosts).as_deref(),
            Some("a1")
        );
        assert_eq!(request_host_id(&exec_request("nope"), &hosts), None);
        // 其它能力不产生这条提示。
        let mut other = exec_request("web");
        other.capability = "git_log_selection".into();
        assert!(auto_run_notice(&other, &hosts, "zh-CN", None).is_none());
    }

    // ---- 「批准并不再询问」之后重新判定其余待审请求 ----

    #[test]
    fn remembering_a_host_releases_its_other_waiting_requests_only() {
        use crate::approval::{
            ApprovalChoice, ApprovalOutcome, ApprovalQueue, Enqueued, newly_auto,
        };
        let mut hosts = vec![host("a1", "web"), host("b2", "db")];
        let mut queue = ApprovalQueue::default();
        let now = Instant::now();
        // 同一台主机一条按名称、一条按 id;中间夹着另一台主机的请求。
        let ids: Vec<_> = [("r1", "web"), ("r2", "db"), ("r3", "a1")]
            .into_iter()
            .map(|(request_id, key)| {
                let request = CapabilityRequest {
                    request_id: request_id.into(),
                    ..exec_request(key)
                };
                let ask = ask_for(&hosts, key);
                match queue.enqueue(now, 7, request, ask) {
                    Enqueued::Queued(id) => id,
                    other => panic!("not queued: {other:?}"),
                }
            })
            .collect();
        let released = |queue: &ApprovalQueue, hosts: &[SshHost]| {
            newly_auto(queue.iter(), |pending| {
                let bound = pending.ask.bound.as_deref();
                Some(decide_for(
                    &pending.request,
                    Some(hosts),
                    true,
                    "zh-CN",
                    bound,
                ))
            })
        };
        assert!(released(&queue, &hosts).is_empty());

        let first = queue
            .resolve(now, 0, ids[0], ApprovalChoice::ApproveAndRemember)
            .expect("resolved");
        assert_eq!(first.outcome, ApprovalOutcome::Approved { remember: true });
        hosts[0].agent_auto_approve = true; // `AgentAutoApprove` 的效果
        assert_eq!(released(&queue, &hosts), [ids[2]]);
        assert!(queue.iter().any(|pending| pending.id == ids[1]));
    }
}
