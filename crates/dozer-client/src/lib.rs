#[cfg(test)]
use dozer_core::protocol::encode_line;
mod session_stream;
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytehost_apps::proto::{AppReply, AppRequest};
use dozer_core::protocol::{
    AgentKind, BookmarkInfo, BookmarkScope, CapabilityRequest, CapabilityResult, CategoryInfo,
    CategoryMoveDirection, CodeHealthReportInfo, CommitReview, CommitVerdict, ConversationSummary,
    GroupCancelScope, GroupInfo, GroupMessageInfo, GroupSummaryState, LocalePreference,
    LocaleSnapshot, LocaleWriteOutcome, LocateReport, PreviewCommand, PreviewContext, ProjectInfo,
    ProjectWorkInterval, Reply, Request, RequirementItem, RequirementReview, SessionInfo,
    SessionSummaryPayload, TaskExecutionInfo, TodoInfo, TurnRecord, UsagePayload, WorkInterval,
    decode_line,
};
use dozer_services::{
    BookmarkService, BoxFuture, CodeHealthService, ContextService, ConversationRows,
    ConversationService, EditHistoryService, GroupChatService, LocaleService, MemoryService,
    PreciseEdit, ProjectService, ServiceError, ServiceErrorKind, SessionService, SessionSpec,
    SummaryService, TodoService, TranscriptService, UsageRows, UsageService,
};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// client→server 单帧上限;请求编码后超过即拒绝,不发半个帧。
const MAX_CLIENT_FRAME_BYTES: usize = 12 * 1024 * 1024;
/// server→client 单帧上限。
const MAX_SERVER_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// 连接建立上限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// 单次写入上限。
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
/// 普通 RPC 总期限。
const OPERATION_TIMEOUT: Duration = Duration::from_secs(10);
/// 旧的长操作(同步 Todo 处理)独立政策;新异步入口不应使用它。
const LONG_OPERATION_TIMEOUT: Duration = Duration::from_secs(600);
/// Attach/订阅首帧握手期限。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

fn operation_timeout(request: &Request) -> Duration {
    match request {
        Request::ProcessTodoNow { .. } => LONG_OPERATION_TIMEOUT,
        Request::RunBrowserV2 { request } => {
            let now = dozer_core::browser_use::now_ms();
            Duration::from_millis(request.deadline_ms.saturating_sub(now) + 1_000)
        }
        // The daemon answers by the request's own deadline; give it a second of
        // slack instead of the generic 10s (a `browser_wait` or a full-page
        // capture legitimately outlives it).
        Request::RunCapability { request } => {
            let now = dozer_core::browser_use::now_ms();
            Duration::from_millis(request.deadline_ms.saturating_sub(now) + 1_000)
        }
        _ => OPERATION_TIMEOUT,
    }
}

fn timeout_error(message: &str) -> anyhow::Error {
    anyhow::Error::new(ServiceError::new(
        ServiceErrorKind::Unavailable,
        format!("Timeout: {message}"),
    ))
}

mod transport;
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use transport::*;

/// 会话 attach 流事件已搬到 `dozer-model`(S6c-1);这里保留旧名字作为
/// 重新导出,既有 `dozer_client::TermEvent` 调用点不动。
pub use dozer_model::SessionEvent as TermEvent;

// 应用变更事件与失败类型统一来自 `bytehost-client`(与进程内实现共用一套语义)。
pub use bytehost_client::{AppApiError, AppChange, AppHostApi};

#[derive(Clone)]
pub struct Client {
    socket: PathBuf,
    runtime_capabilities:
        std::sync::Arc<std::sync::Mutex<Option<dozer_model::RuntimeCapabilities>>>,
    /// 握手结果缓存:check_version 只在首个业务请求前真正跑一次。
    /// `VERSION_UNCHECKED`/`VERSION_COMPATIBLE`/`VERSION_OLD_DAEMON`。
    version_checked: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// 最近一次握手里守护进程报的发布版本(见 `Reply::Hello::release`);未握手或它没报为 `None`。
    daemon_release: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    daemon_fingerprint: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

const VERSION_UNCHECKED: u8 = 0;
const VERSION_COMPATIBLE: u8 = 1;
/// 放行了不认识 Hello 的旧守护进程:业务照常,但 `dozer-hook` 对这种守护
/// 进程会放弃上报(agent 状态/模型/transcript 不再更新),需要用户重启它。
const VERSION_OLD_DAEMON: u8 = 2;

/// 版本握手失败:客户端与守护进程协议版本不一致、或连到了别的产品的
/// 守护进程。给出可读文案而不是莫名其妙的反序列化错误。
#[derive(Debug)]
pub struct ClientError {
    pub kind: ClientErrorKind,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClientErrorKind {
    /// 客户端与守护进程协议版本不一致。
    ProtocolMismatch { client: u32, daemon: u32 },
    /// 连到了别的产品的守护进程(Dozer 客户端连上 diggerd,或反之)。
    ProductMismatch { client: String, daemon: String },
    /// 连不上守护进程,或守护进程对握手回了无法解释的应答。
    Unreachable(String),
}

/// Hello 应答的判定结果。放行策略见 `classify_hello_reply`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloCheck {
    /// 版本与产品都匹配,正常使用。
    Compatible,
    /// 旧守护进程(不认识 Hello,回 Reply::Error):按用户 2026-10-20 的
    /// 兼容裁决放行——常驻的同产品旧 dozerd 不能因为只升级了客户端就被
    /// 拒之门外(那会逼用户先杀守护进程,丢掉所有存活会话)。`hello_once`
    /// 对这种放行会记一条 warn。
    OldDaemonAllowed,
}

/// 判定一帧 Hello 应答:版本一致且产品相同 → Compatible;旧守护进程回的
/// Reply::Error → OldDaemonAllowed(放行,warn);其余给出对应错误。
/// 抽成独立函数是为了让"哪几种应答算放行"可单测——这是兼容裁决的
/// 落点,改动它必须连测试一起改。
pub fn classify_hello_reply(reply: &Reply) -> Result<HelloCheck, ClientErrorKind> {
    match reply {
        Reply::Hello {
            protocol, product, ..
        } => {
            if *protocol != dozer_core::protocol::PROTOCOL_VERSION {
                return Err(ClientErrorKind::ProtocolMismatch {
                    client: dozer_core::protocol::PROTOCOL_VERSION,
                    daemon: *protocol,
                });
            }
            let own = dozer_core::paths::product().name;
            if product != own {
                return Err(ClientErrorKind::ProductMismatch {
                    client: own.to_string(),
                    daemon: product.clone(),
                });
            }
            Ok(HelloCheck::Compatible)
        }
        // 旧守护进程(2026-10-20 之前)不认识 Hello,对未知请求一律回
        // Reply::Error。放行只针对这一种情形;能正常应答 Hello 的
        // 守护进程,版本/产品不一致就是不一致,不放行。
        Reply::Error { .. } => Ok(HelloCheck::OldDaemonAllowed),
        other => Err(ClientErrorKind::Unreachable(format!(
            "守护进程对握手返回了意外的应答: {other:?}"
        ))),
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ClientErrorKind::ProtocolMismatch { client, daemon } => write!(
                f,
                "协议版本不一致:客户端 {client},守护进程 {daemon}。\
                 请把 Digger/Dozer 与它的守护进程升级到同一版本"
            ),
            ClientErrorKind::ProductMismatch { client, daemon } => write!(
                f,
                "连到了别的产品的守护进程:客户端是 \"{client}\",守护进程属于 \"{daemon}\"。\
                 请检查两个产品各自的数据目录与守护进程是否匹配"
            ),
            ClientErrorKind::Unreachable(msg) => write!(f, "连不上守护进程: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// 新建会话的入参。`cols`/`rows` 与 `name`/`command`/`cwd` 都是相邻同类型,
/// 位置传反编译器看不出来,故具名(与 `SessionSpec` 同形,差别是借用的)。
#[derive(Debug, Clone, Copy)]
pub struct NewSession<'a> {
    pub name: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub cwd: &'a str,
    pub cols: u16,
    pub rows: u16,
    pub project_id: i64,
}

/// 一次精确编辑的入参。起/止行列是四个相邻 `u32`,具名后不再靠位置区分。
#[derive(Debug, Clone, Copy)]
pub struct PreciseEditRequest<'a> {
    pub project_id: i64,
    pub path: &'a str,
    /// 1-based。
    pub start_line: u32,
    /// 1-based。
    pub start_col: u32,
    /// 1-based。
    pub end_line: u32,
    /// 1-based。
    pub end_col: u32,
    pub expected_text: &'a str,
    pub new_text: &'a str,
    pub summary: &'a str,
    pub actor: &'a str,
    pub session_id: &'a str,
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            runtime_capabilities: std::sync::Arc::new(std::sync::Mutex::new(None)),
            version_checked: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
                VERSION_UNCHECKED,
            )),
            daemon_release: std::sync::Arc::new(std::sync::Mutex::new(None)),
            daemon_fingerprint: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// 本客户端连的 socket 路径。错误文案里点出来,用户才能判断是不是
    /// dozerd 没在跑。
    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket
    }

    /// 协议版本握手:与守护进程比对 PROTOCOL_VERSION 与产品名。
    ///
    /// **接入方式(复审 R2):** `roundtrip` 与 `attach` 在发第一个业务
    /// 请求前自动调用本方法(结果缓存),握手失败时业务请求直接返回对应
    /// 错误、不再发请求。
    ///
    /// **放行策略(用户 2026-10-20 裁决):** 版本号不一致、或连到了别的
    /// 产品的守护进程,一律拒绝;唯一放行的例外是**不认识 Hello 的旧
    /// 守护进程**(早于本改动、仍在运行的 dozerd,对 Hello 只回
    /// `Reply::Error`)——放行并记一条 warn,不阻断、不向用户弹错,
    /// 否则只升级客户端的用户得先杀守护进程,会丢掉所有存活会话。
    pub async fn check_version(&self) -> Result<(), ClientError> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.version_checked.load(Relaxed) != VERSION_UNCHECKED {
            return Ok(());
        }
        let result = self.hello_once().await;
        if let Ok(old) = result {
            self.version_checked.store(
                if old {
                    VERSION_OLD_DAEMON
                } else {
                    VERSION_COMPATIBLE
                },
                Relaxed,
            );
        }
        result.map(|_| ())
    }

    /// 最近一次握手是否放行了旧守护进程(尚未握手时为 false)。顶栏据此
    /// 提示"重启 dozerd":旧守护进程下 hook 上报被丢,只能靠重启恢复。
    pub fn daemon_is_outdated(&self) -> bool {
        self.version_checked
            .load(std::sync::atomic::Ordering::Relaxed)
            == VERSION_OLD_DAEMON
    }

    /// 守护进程在最近一次握手里报的发布版本(它启动时所在 `.app` 的版本)。尚未握手、旧守护进程或开发构建
    /// 都是 `None`,GUI 用它跟自己的版本比,提示"dozerd 落后,需要重启"。
    pub fn daemon_release(&self) -> Option<String> {
        self.daemon_release.lock().expect("daemon_release").clone()
    }

    /// 最近一次握手里守护进程报的源码指纹;旧守护进程为 `None`。
    pub fn daemon_fingerprint(&self) -> Option<String> {
        self.daemon_fingerprint
            .lock()
            .expect("daemon_fingerprint")
            .clone()
    }

    /// 守护进程被重新拉起后调用:丢掉握手缓存,下个业务请求重新握手。
    pub fn forget_version_check(&self) {
        *self.daemon_release.lock().expect("daemon_release") = None;
        *self.daemon_fingerprint.lock().expect("daemon_fingerprint") = None;
        *self.runtime_capabilities.lock().expect("capabilities") = None;
        self.version_checked
            .store(VERSION_UNCHECKED, std::sync::atomic::Ordering::Relaxed);
    }

    /// roundtrip/attach 用的 anyhow 包装:握手失败把 ClientError 原样
    /// 交给业务调用方(可读文案随之带出去)。
    async fn ensure_version_checked(&self) -> Result<()> {
        self.check_version().await.map_err(anyhow::Error::new)
    }

    /// `Ok(true)` = 放行了旧守护进程。
    async fn hello_once(&self) -> Result<bool, ClientError> {
        // 不走通用 roundtrip:它会把 Reply::Error 折叠成 anyhow 错误,
        // 而握手恰恰要区分"守护进程回了 Error(旧守护进程,放行)"与
        // "连不上"。
        let reply = self
            .roundtrip_keep_error(&Request::Hello {
                protocol: dozer_core::protocol::PROTOCOL_VERSION,
            })
            .await
            .map_err(|e| ClientError {
                kind: ClientErrorKind::Unreachable(e.to_string()),
            })?;
        match classify_hello_reply(&reply) {
            Ok(HelloCheck::Compatible) => {
                if let Reply::Hello {
                    release,
                    fingerprint,
                    ..
                } = &reply
                {
                    *self.daemon_release.lock().expect("daemon_release") = release.clone();
                    *self.daemon_fingerprint.lock().expect("daemon_fingerprint") =
                        fingerprint.clone();
                }
                Ok(false)
            }
            Ok(HelloCheck::OldDaemonAllowed) => {
                tracing::warn!(
                    socket = %self.socket.display(),
                    "守护进程不认识协议握手(版本过旧),按兼容策略放行;建议尽快把 dozerd 与客户端升级到同一版本"
                );
                Ok(true)
            }
            Err(kind) => Err(ClientError { kind }),
        }
    }

    /// roundtrip 的握手变体:Reply::Error 原样返回而不是折叠成错误,
    /// 让调用方区分"守护进程拒绝了这个请求"与"通信失败"。
    async fn roundtrip_keep_error(&self, req: &Request) -> Result<Reply> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(&self.socket))
            .await
            .map_err(|_| timeout_error("连接 daemon 超时"))??;
        let (r, mut w) = stream.into_split();
        let line = encode_request_checked(req)?;
        tokio::time::timeout(WRITE_TIMEOUT, w.write_all(line.as_bytes()))
            .await
            .map_err(|_| timeout_error("写入 daemon 超时"))??;
        let mut reader = FrameReader::new(BufReader::new(r));
        let line = tokio::time::timeout(
            operation_timeout(req),
            reader.next_frame(MAX_SERVER_FRAME_BYTES),
        )
        .await
        .map_err(|_| {
            timeout_error("等待 daemon 应答超时（请求可能已执行，结果未知；不会自动重发）")
        })??
        .ok_or_else(|| {
            anyhow::Error::new(ServiceError::new(
                ServiceErrorKind::Unavailable,
                "daemon 断开",
            ))
        })?;
        decode_line(&line)
    }

    async fn roundtrip(&self, req: &Request) -> Result<Reply> {
        // 复审 R2:首个业务请求前自动握手(结果缓存);失败时业务请求
        // 直接返回可读错误,不再把请求发给版本不符的守护进程。
        self.ensure_version_checked().await?;
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(&self.socket))
            .await
            .map_err(|_| timeout_error("连接 daemon 超时"))??;
        let (r, mut w) = stream.into_split();
        let line = encode_request_checked(req)?;
        tokio::time::timeout(WRITE_TIMEOUT, w.write_all(line.as_bytes()))
            .await
            .map_err(|_| timeout_error("写入 daemon 超时"))??;
        let mut reader = FrameReader::new(BufReader::new(r));
        let line = tokio::time::timeout(
            operation_timeout(req),
            reader.next_frame(MAX_SERVER_FRAME_BYTES),
        )
        .await
        .map_err(|_| {
            timeout_error("等待 daemon 应答超时（请求可能已执行，结果未知；不会自动重发）")
        })??
        .ok_or_else(|| {
            anyhow::Error::new(ServiceError::new(
                ServiceErrorKind::Unavailable,
                "daemon 断开",
            ))
        })?;
        let reply: Reply = decode_line(&line)?;
        if let Reply::Error { message } = &reply {
            return Err(anyhow::Error::new(ServiceError::new(
                if message.starts_with("Timeout:") {
                    ServiceErrorKind::Unavailable
                } else {
                    ServiceErrorKind::Rejected
                },
                format!("daemon 错误: {message}"),
            )));
        }
        Ok(reply)
    }

    pub async fn list(&self) -> Result<Vec<SessionInfo>> {
        match self.roundtrip(&Request::ListSessions).await? {
            Reply::Sessions { sessions } => Ok(sessions),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn create(&self, spec: &NewSession<'_>) -> Result<SessionInfo> {
        self.create_for_agent(spec, AgentKind::Unknown).await
    }

    pub async fn create_for_agent(
        &self,
        spec: &NewSession<'_>,
        agent: AgentKind,
    ) -> Result<SessionInfo> {
        let NewSession {
            name,
            command,
            args,
            cwd,
            cols,
            rows,
            project_id,
        } = *spec;
        match self
            .roundtrip(&Request::CreateSession {
                name: name.into(),
                command: command.into(),
                args: args.to_vec(),
                cwd: cwd.into(),
                cols,
                rows,
                project_id,
                agent,
            })
            .await?
        {
            Reply::Created { session } => Ok(session),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn write(&self, id: &str, data: &[u8]) -> Result<()> {
        match self
            .roundtrip(&Request::Write {
                session_id: id.into(),
                data_b64: B64.encode(data),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        match self
            .roundtrip(&Request::Resize {
                session_id: id.into(),
                cols,
                rows,
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn kill(&self, id: &str) -> Result<()> {
        match self
            .roundtrip(&Request::Kill {
                session_id: id.into(),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn close_with_summary(&self, id: &str) -> Result<()> {
        match self
            .roundtrip(&Request::CloseWithSummary {
                session_id: id.into(),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 请求 dozerd 对所有存活会话收尾后退出。内部等待时长与 daemon 侧
    /// 收尾耗时挂钩(最长约 60s),外层包一个 90s 超时兜底纯通信层面的
    /// 异常(进程卡死、socket 异常等),超时视为失败,不代表 daemon 一定
    /// 没停。
    pub async fn shutdown_daemon(&self) -> Result<()> {
        let outcome =
            tokio::time::timeout(Duration::from_secs(90), self.roundtrip(&Request::Shutdown)).await;
        interpret_shutdown_reply(outcome)
    }

    /// 触发某 cwd 下缺失总结会话的批量补录(项目"修复"按钮用,spec
    /// 2026-08-28)。立即返回;实际补录在 dozerd 后台完成,进度靠
    /// `get_session_summary_backfill_status` 轮询。
    pub async fn backfill_session_summaries(&self, cwd: &str) -> Result<()> {
        match self
            .roundtrip(&Request::BackfillSessionSummaries { cwd: cwd.into() })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 查询补总结进度,返回 `(completed, total)`。找不到进行中任务时回
    /// `(0, 0)`。
    pub async fn get_session_summary_backfill_status(&self, cwd: &str) -> Result<(u32, u32)> {
        match self
            .roundtrip(&Request::GetSessionSummaryBackfillStatus { cwd: cwd.into() })
            .await?
        {
            Reply::BackfillStatus { total, completed } => Ok((completed, total)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:提交单条总结任务,返回 job_id。
    pub async fn submit_summary_job(
        &self,
        conversation_id: &str,
        source_session_id: Option<&str>,
        trigger: dozer_core::protocol::SummaryTrigger,
        provider: Option<AgentKind>,
        model: Option<&str>,
        force: bool,
    ) -> Result<i64> {
        match self
            .roundtrip(&Request::SubmitSummaryJob {
                conversation_id: conversation_id.into(),
                source_session_id: source_session_id.map(|s| s.into()),
                trigger,
                provider,
                model: model.map(|s| s.into()),
                force,
            })
            .await?
        {
            Reply::SummaryJobSubmitted { job_id } => Ok(job_id),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:提交一批修复任务,返回 `(batch_id, 选中数)`。
    pub async fn submit_summary_batch(
        &self,
        cwd: &str,
        provider: Option<AgentKind>,
        model: Option<&str>,
    ) -> Result<(i64, u32)> {
        match self
            .roundtrip(&Request::SubmitSummaryBatch {
                cwd: cwd.into(),
                provider,
                model: model.map(|s| s.into()),
            })
            .await?
        {
            Reply::SummaryBatchSubmitted { batch_id, total } => Ok((batch_id, total)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:只读预览补总结批次(不创建批次/任务)。
    pub async fn preview_summary_batch(
        &self,
        cwd: &str,
    ) -> Result<dozer_core::protocol::SummaryBatchPreview> {
        match self
            .roundtrip(&Request::PreviewSummaryBatch { cwd: cwd.into() })
            .await?
        {
            Reply::SummaryBatchPreview { preview } => Ok(preview),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:查询单条任务状态。
    pub async fn get_summary_job(
        &self,
        job_id: i64,
    ) -> Result<Option<dozer_core::protocol::SummaryJobInfo>> {
        match self.roundtrip(&Request::GetSummaryJob { job_id }).await? {
            Reply::SummaryJob { job } => Ok(job),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:查询批次状态。
    pub async fn get_summary_batch(
        &self,
        batch_id: i64,
    ) -> Result<Option<dozer_core::protocol::SummaryBatchInfo>> {
        match self
            .roundtrip(&Request::GetSummaryBatch { batch_id })
            .await?
        {
            Reply::SummaryBatch { batch } => Ok(batch),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:重试失败任务,返回新 job_id。
    pub async fn retry_summary_job(&self, job_id: i64) -> Result<i64> {
        match self.roundtrip(&Request::RetrySummaryJob { job_id }).await? {
            Reply::SummaryJobSubmitted { job_id } => Ok(job_id),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:取消批次。
    pub async fn cancel_summary_batch(&self, batch_id: i64) -> Result<()> {
        match self
            .roundtrip(&Request::CancelSummaryBatch { batch_id })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:查询 summary provider 解析结果。
    pub async fn get_summary_provider(
        &self,
        ui_choice: Option<AgentKind>,
        ui_model: Option<&str>,
    ) -> Result<dozer_core::protocol::SummaryProviderInfo> {
        match self
            .roundtrip(&Request::GetSummaryProvider {
                ui_choice,
                ui_model: ui_model.map(|s| s.into()),
            })
            .await?
        {
            Reply::SummaryProvider { info } => Ok(info),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// V2:查询某 conversation 的规范总结结果。
    pub async fn get_summary_result(
        &self,
        conversation_id: &str,
    ) -> Result<Option<dozer_core::protocol::ConversationSummaryResult>> {
        match self
            .roundtrip(&Request::GetSummaryResult {
                conversation_id: conversation_id.into(),
            })
            .await?
        {
            Reply::SummaryResult { result } => Ok(result),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn open_project(&self, path: &str) -> Result<Option<ProjectInfo>> {
        match self
            .roundtrip(&Request::OpenProject { path: path.into() })
            .await?
        {
            Reply::Project { project } => Ok(project),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn rename_project(&self, id: i64, name: &str) -> Result<Option<ProjectInfo>> {
        match self
            .roundtrip(&Request::RenameProject {
                id,
                name: name.into(),
            })
            .await?
        {
            Reply::Project { project } => Ok(project),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_projects(&self) -> Result<Vec<ProjectInfo>> {
        match self.roundtrip(&Request::ListProjects).await? {
            Reply::Projects { projects } => Ok(projects),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn add_bookmark(
        &self,
        scope: BookmarkScope,
        project_id: Option<i64>,
        url: &str,
        title: &str,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::AddBookmark {
                scope,
                project_id,
                url: url.into(),
                title: title.into(),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn remove_bookmark(&self, id: i64) -> Result<()> {
        match self.roundtrip(&Request::RemoveBookmark { id }).await? {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_bookmarks(&self, project_id: Option<i64>) -> Result<Vec<BookmarkInfo>> {
        match self
            .roundtrip(&Request::ListBookmarks { project_id })
            .await?
        {
            Reply::Bookmarks { bookmarks } => Ok(bookmarks),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_locale(&self) -> Result<LocaleSnapshot> {
        match self.roundtrip(&Request::GetLocale).await? {
            Reply::Locale { snapshot } => Ok(snapshot),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn set_locale(
        &self,
        preference: LocalePreference,
        expected_revision: u64,
        system_candidates: Vec<String>,
    ) -> Result<LocaleWriteOutcome> {
        match self
            .roundtrip(&Request::SetLocale {
                preference,
                expected_revision,
                system_candidates,
            })
            .await?
        {
            Reply::LocaleWrite { outcome } => Ok(outcome),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn save_code_health_report(
        &self,
        project_id: i64,
        info: &CodeHealthReportInfo,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::SaveCodeHealthReport {
                project_id,
                report_json: info.report_json.clone(),
                total_loc: info.total_loc,
                total_functions: info.total_functions,
                critical_functions: info.critical_functions,
                overall_tier: info.overall_tier.clone(),
                schema_version: info.schema_version,
                git_head: info.git_head.clone(),
                git_branch: info.git_branch.clone(),
                git_dirty: info.git_dirty,
            })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_code_health_report(
        &self,
        project_id: i64,
    ) -> Result<Option<CodeHealthReportInfo>> {
        match self
            .roundtrip(&Request::GetCodeHealthReport { project_id })
            .await?
        {
            Reply::CodeHealthReport { report } => Ok(report),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 列出某项目最近 N 份报告快照（时间倒序）。
    pub async fn list_code_health_reports(
        &self,
        project_id: i64,
        limit: u32,
    ) -> Result<Vec<CodeHealthReportInfo>> {
        match self
            .roundtrip(&Request::ListCodeHealthReports { project_id, limit })
            .await?
        {
            Reply::CodeHealthReports { reports } => Ok(reports),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_todos(&self, project_id: i64) -> Result<Vec<TodoInfo>> {
        match self.roundtrip(&Request::ListTodos { project_id }).await? {
            Reply::Todos { todos } => Ok(todos),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn add_todo(&self, project_id: i64, text: &str) -> Result<TodoInfo> {
        self.add_todo_with_actor(project_id, text, None).await
    }

    pub async fn add_todo_as(&self, project_id: i64, text: &str, actor: &str) -> Result<TodoInfo> {
        self.add_todo_with_actor(project_id, text, Some(actor))
            .await
    }

    /// 带分类与计划日期新增(界面添加框用)。
    pub async fn add_todo_with(
        &self,
        project_id: i64,
        text: &str,
        category_id: Option<i64>,
        plan_date: Option<String>,
    ) -> Result<TodoInfo> {
        self.send_add_todo(Request::AddTodo {
            project_id,
            text: text.into(),
            actor: Some("user".into()),
            category_id,
            plan_date,
            user_requested: false,
        })
        .await
    }

    /// agent 新增(MCP 用):可指定分类,并标明是否由用户要求记录。
    pub async fn add_todo_from_agent(
        &self,
        project_id: i64,
        text: &str,
        actor: &str,
        category_id: Option<i64>,
        user_requested: bool,
    ) -> Result<TodoInfo> {
        self.send_add_todo(Request::AddTodo {
            project_id,
            text: text.into(),
            actor: Some(actor.to_owned()),
            category_id,
            plan_date: None,
            user_requested,
        })
        .await
    }

    async fn add_todo_with_actor(
        &self,
        project_id: i64,
        text: &str,
        actor: Option<&str>,
    ) -> Result<TodoInfo> {
        self.send_add_todo(Request::AddTodo {
            project_id,
            text: text.into(),
            actor: actor.map(str::to_owned),
            category_id: None,
            plan_date: None,
            user_requested: false,
        })
        .await
    }

    async fn send_add_todo(&self, request: Request) -> Result<TodoInfo> {
        match self.roundtrip(&request).await? {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn toggle_todo(&self, id: i64, done: bool) -> Result<TodoInfo> {
        self.toggle_todo_with_actor(id, done, None).await
    }

    pub async fn toggle_todo_as(&self, id: i64, done: bool, actor: &str) -> Result<TodoInfo> {
        self.toggle_todo_with_actor(id, done, Some(actor)).await
    }

    async fn toggle_todo_with_actor(
        &self,
        id: i64,
        done: bool,
        actor: Option<&str>,
    ) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::ToggleTodo {
                id,
                done,
                actor: actor.map(str::to_owned),
            })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn edit_todo_text(&self, id: i64, text: &str) -> Result<TodoInfo> {
        self.edit_todo_text_with_actor(id, text, None).await
    }

    pub async fn edit_todo_text_as(&self, id: i64, text: &str, actor: &str) -> Result<TodoInfo> {
        self.edit_todo_text_with_actor(id, text, Some(actor)).await
    }

    async fn edit_todo_text_with_actor(
        &self,
        id: i64,
        text: &str,
        actor: Option<&str>,
    ) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::EditTodoText {
                id,
                text: text.into(),
                actor: actor.map(str::to_owned),
            })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn delete_todo(&self, id: i64) -> Result<()> {
        match self
            .roundtrip(&Request::DeleteTodo {
                id,
                actor: Some("user".into()),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn reorder_todo(&self, id: i64, after_id: Option<i64>) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::ReorderTodo { id, after_id })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// `include_hidden` 只有给人看的界面才传真;agent 侧一律传假。
    pub async fn list_memories(
        &self,
        project_id: i64,
        include_hidden: bool,
    ) -> Result<Vec<dozer_core::protocol::MemoryInfo>> {
        match self
            .roundtrip(&Request::ListMemories {
                project_id,
                include_hidden,
            })
            .await?
        {
            Reply::Memories { memories } => Ok(memories),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn write_memory(
        &self,
        project_id: i64,
        write: dozer_core::protocol::MemoryWrite,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::WriteMemory {
                project_id,
                title: write.title,
                kind: write.kind,
                description: write.description,
                body: write.body,
                actor: write.actor,
                expected_ms: write.expected_ms,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// `include_hidden` 同 [`Client::list_memories`]。
    pub async fn get_memory(
        &self,
        project_id: i64,
        id: i64,
        include_hidden: bool,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::GetMemory {
                project_id,
                id,
                include_hidden,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 人对记忆做 review;`expected_ms` 含义见 `Request::ReviewMemory`。
    pub async fn review_memory(
        &self,
        project_id: i64,
        id: i64,
        action: dozer_core::protocol::ReviewAction,
        expected_ms: u64,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::ReviewMemory {
                project_id,
                id,
                action,
                expected_ms,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 让 daemon 把项目的 agent 记忆文件导入共享记忆。
    pub async fn import_agent_memories(
        &self,
        project_id: i64,
    ) -> Result<dozer_core::protocol::MemoryImportSummary> {
        match self
            .roundtrip(&Request::ImportAgentMemories { project_id })
            .await?
        {
            Reply::MemoryImport {
                imported,
                updated,
                skipped,
            } => Ok(dozer_core::protocol::MemoryImportSummary {
                imported,
                updated,
                skipped,
            }),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 项目规则文件里的规则,含与本机条目不一致的情况。
    pub async fn list_project_rules(
        &self,
        project_id: i64,
    ) -> Result<Vec<dozer_core::protocol::ProjectRule>> {
        match self
            .roundtrip(&Request::ListProjectRules { project_id })
            .await?
        {
            Reply::ProjectRules { rules } => Ok(rules),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 认领规则文件里的某条规则(新建本机记忆条目并链接)。
    pub async fn claim_project_rule(
        &self,
        project_id: i64,
        uuid: String,
        seen_hash: String,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::ClaimProjectRule {
                project_id,
                uuid,
                seen_hash,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 补回丢失的规则引用会改动哪些文件,只算不写。
    pub async fn preview_rule_references(
        &self,
        project_id: i64,
    ) -> Result<Vec<dozer_core::protocol::RuleFileChange>> {
        match self
            .roundtrip(&Request::PreviewRuleReferences { project_id })
            .await?
        {
            Reply::RulePreview { changes } => Ok(changes),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 按看过的预览补回引用。
    pub async fn restore_rule_references(
        &self,
        project_id: i64,
        expected: Vec<dozer_core::protocol::RuleFileChange>,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::RestoreRuleReferences {
                project_id,
                expected,
            })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 提升会改动哪些文件,只算不写。
    pub async fn preview_rule_promotion(
        &self,
        project_id: i64,
        id: i64,
        title: String,
        body: String,
    ) -> Result<Vec<dozer_core::protocol::RuleFileChange>> {
        match self
            .roundtrip(&Request::PreviewRulePromotion {
                project_id,
                id,
                title,
                body,
            })
            .await?
        {
            Reply::RulePreview { changes } => Ok(changes),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 提升为项目规则(已是规则则改写)。
    pub async fn promote_memory(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        title: String,
        body: String,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::PromoteMemory {
                project_id,
                id,
                expected_ms,
                title,
                body,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 从规则文件移除,回到已确认。
    pub async fn demote_memory(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        seen_hash: Option<String>,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::DemoteMemory {
                project_id,
                id,
                expected_ms,
                seen_hash,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 处理文件与条目不一致的规则。
    pub async fn resolve_rule_drift(
        &self,
        project_id: i64,
        id: i64,
        expected_ms: u64,
        seen_hash: Option<String>,
        choice: dozer_core::protocol::RuleResolution,
    ) -> Result<dozer_core::protocol::MemoryDetail> {
        match self
            .roundtrip(&Request::ResolveRuleDrift {
                project_id,
                id,
                expected_ms,
                seen_hash,
                choice,
            })
            .await?
        {
            Reply::MemoryDetail { detail } => Ok(detail),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn delete_memory(
        &self,
        project_id: i64,
        id: i64,
        actor: &str,
        expected_ms: Option<u64>,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::DeleteMemory {
                project_id,
                id,
                actor: actor.into(),
                expected_ms,
            })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn create_group(&self, project_id: i64, topic: &str) -> Result<GroupInfo> {
        match self
            .roundtrip(&Request::CreateGroup {
                project_id,
                topic: topic.into(),
            })
            .await?
        {
            Reply::Group { group } => Ok(group),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_groups(&self, project_id: i64) -> Result<Vec<GroupInfo>> {
        match self.roundtrip(&Request::ListGroups { project_id }).await? {
            Reply::Groups { groups } => Ok(groups),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn delete_group(&self, group_id: i64) -> Result<()> {
        match self.roundtrip(&Request::DeleteGroup { group_id }).await? {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn add_group_member(
        &self,
        group_id: i64,
        agent: AgentKind,
        handle: &str,
        role_prompt: &str,
    ) -> Result<GroupInfo> {
        match self
            .roundtrip(&Request::AddGroupMember {
                group_id,
                agent,
                handle: handle.into(),
                role_prompt: role_prompt.into(),
            })
            .await?
        {
            Reply::Group { group } => Ok(group),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn update_group_member(
        &self,
        member_id: i64,
        handle: &str,
        role_prompt: &str,
    ) -> Result<GroupInfo> {
        match self
            .roundtrip(&Request::UpdateGroupMember {
                member_id,
                handle: handle.into(),
                role_prompt: role_prompt.into(),
            })
            .await?
        {
            Reply::Group { group } => Ok(group),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn remove_group_member(&self, member_id: i64) -> Result<GroupInfo> {
        match self
            .roundtrip(&Request::RemoveGroupMember { member_id })
            .await?
        {
            Reply::Group { group } => Ok(group),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 返回 `(human 消息, 排队占位, 未识别的 handle)`。
    pub async fn post_group_message(
        &self,
        group_id: i64,
        text: &str,
    ) -> Result<(GroupMessageInfo, Vec<GroupMessageInfo>, Vec<String>)> {
        match self
            .roundtrip(&Request::PostGroupMessage {
                group_id,
                text: text.into(),
            })
            .await?
        {
            Reply::GroupPosted {
                human,
                placeholders,
                unknown_handles,
            } => Ok((human, placeholders, unknown_handles)),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 返回 `rev > after_rev` 的消息与新的 `latest_rev`。
    pub async fn list_group_messages(
        &self,
        group_id: i64,
        after_rev: i64,
        limit: u32,
    ) -> Result<(Vec<GroupMessageInfo>, i64)> {
        match self
            .roundtrip(&Request::ListGroupMessages {
                group_id,
                after_rev,
                limit,
            })
            .await?
        {
            Reply::GroupMessages {
                messages,
                latest_rev,
            } => Ok((messages, latest_rev)),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn cancel_group(&self, group_id: i64, scope: GroupCancelScope) -> Result<()> {
        match self
            .roundtrip(&Request::CancelGroup { group_id, scope })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn retry_group_message(&self, message_id: i64) -> Result<GroupMessageInfo> {
        match self
            .roundtrip(&Request::RetryGroupMessage { message_id })
            .await?
        {
            Reply::GroupMessage { message } => Ok(message),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn set_group_turn_taking(&self, group_id: i64, enabled: bool) -> Result<GroupInfo> {
        match self
            .roundtrip(&Request::SetGroupTurnTaking { group_id, enabled })
            .await?
        {
            Reply::Group { group } => Ok(group),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn group_summary(&self, group_id: i64) -> Result<GroupSummaryState> {
        match self
            .roundtrip(&Request::GetGroupSummary { group_id })
            .await?
        {
            Reply::GroupSummary { state } => Ok(state),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn generate_group_summary(&self, group_id: i64) -> Result<GroupSummaryState> {
        match self
            .roundtrip(&Request::GenerateGroupSummary { group_id })
            .await?
        {
            Reply::GroupSummary { state } => Ok(state),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn locate_in_file(
        &self,
        project_id: i64,
        path: &str,
        query: &str,
    ) -> Result<Vec<dozer_core::protocol::LocateMatch>> {
        match self
            .roundtrip(&Request::LocateInFile {
                project_id,
                path: path.into(),
                query: query.into(),
            })
            .await?
        {
            Reply::LocateMatches { matches } => Ok(matches),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// LocateV2:返回已知前缀 + complete/limit_reason/revision。
    pub async fn locate_in_file_v2(
        &self,
        project_id: i64,
        path: &str,
        query: &str,
    ) -> Result<LocateReport> {
        match self
            .roundtrip(&Request::LocateInFileV2 {
                project_id,
                path: path.into(),
                query: query.into(),
            })
            .await?
        {
            Reply::LocateReport { report } => Ok(report),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn apply_precise_edit(
        &self,
        edit: &PreciseEditRequest<'_>,
    ) -> Result<dozer_core::protocol::MutationOutcome> {
        let PreciseEditRequest {
            project_id,
            path,
            start_line,
            start_col,
            end_line,
            end_col,
            expected_text,
            new_text,
            summary,
            actor,
            session_id,
        } = *edit;
        match self
            .roundtrip(&Request::ApplyPreciseEdit {
                project_id,
                path: path.into(),
                start_line,
                start_col,
                end_line,
                end_col,
                expected_text: expected_text.into(),
                new_text: new_text.into(),
                summary: summary.into(),
                actor: actor.into(),
                session_id: session_id.into(),
            })
            .await?
        {
            Reply::MutationResult { outcome } => Ok(outcome),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn add_context_item(
        &self,
        project_id: i64,
        entity_kind: &str,
        entity_ref: &str,
    ) -> Result<dozer_core::protocol::ContextItemInfo> {
        match self
            .roundtrip(&Request::AddContextItem {
                project_id,
                entity_kind: entity_kind.into(),
                entity_ref: entity_ref.into(),
            })
            .await?
        {
            Reply::ContextItem { item } => Ok(item),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn remove_context_item(&self, project_id: i64, id: i64) -> Result<()> {
        match self
            .roundtrip(&Request::RemoveContextItem { project_id, id })
            .await?
        {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_context_items(
        &self,
        project_id: i64,
    ) -> Result<Vec<dozer_core::protocol::ContextItemInfo>> {
        match self
            .roundtrip(&Request::ListContextItems { project_id })
            .await?
        {
            Reply::ContextItems { items } => Ok(items),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_file_edit_history(
        &self,
        project_id: i64,
        path_filter: Option<&str>,
        limit: u32,
    ) -> Result<Vec<dozer_core::protocol::FileEditHistoryInfo>> {
        match self
            .roundtrip(&Request::ListFileEditHistory {
                project_id,
                path_filter: path_filter.map(String::from),
                limit,
            })
            .await?
        {
            Reply::FileEditHistory { entries } => Ok(entries),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn set_todo_plan_date(&self, id: i64, plan_date: Option<&str>) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::SetTodoPlanDate {
                id,
                plan_date: plan_date.map(String::from),
            })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn assign_todo_agent(&self, id: i64, agent: AgentKind) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::AssignTodoAgent { id, agent })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn set_category_auto_poll(&self, id: i64, enabled: bool) -> Result<CategoryInfo> {
        match self
            .roundtrip(&Request::SetCategoryAutoPoll { id, enabled })
            .await?
        {
            Reply::Category { category } => Ok(category),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 立即触发一次任务处理(不等轮询)。可能耗时数分钟(headless 处理
    /// 上限 10 分钟),调用方需要走异步 `handle.spawn`,不能阻塞 UI 线程。
    pub async fn process_todo_now(&self, id: i64, human_reply: Option<&str>) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::ProcessTodoNow {
                id,
                human_reply: human_reply.map(|s| s.to_string()),
            })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 异步启动一次任务执行:服务端准入后立即返回 attempt,实际执行在后台。
    /// 相同 idempotency_key + 相同输入返回原 attempt。
    pub async fn start_todo_execution(
        &self,
        id: i64,
        human_reply: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<TaskExecutionInfo> {
        match self
            .roundtrip(&Request::StartTodoExecution {
                id,
                human_reply: human_reply.map(|s| s.to_string()),
                idempotency_key: idempotency_key.map(|s| s.to_string()),
            })
            .await?
        {
            Reply::TodoExecution {
                execution: Some(execution),
            } => Ok(execution),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 查询任务最近一次执行 attempt。
    pub async fn get_todo_execution(&self, id: i64) -> Result<Option<TaskExecutionInfo>> {
        match self.roundtrip(&Request::GetTodoExecution { id }).await? {
            Reply::TodoExecution { execution } => Ok(execution),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_todo_detail(&self, id: i64) -> Result<(TodoInfo, Vec<TurnRecord>)> {
        match self.roundtrip(&Request::GetTodoDetail { id }).await? {
            Reply::TodoDetail { info, turns } => Ok((info, turns)),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 把任务原子设为某个已存储逻辑状态(待办/搁置/已完成)。见协议侧
    /// `TodoStoredStatus` 各值对应哪些 `done`/`paused`/派发记录的落盘组合。
    pub async fn set_todo_status(
        &self,
        id: i64,
        status: dozer_core::protocol::TodoStoredStatus,
    ) -> Result<TodoInfo> {
        self.set_todo_status_with_actor(id, status, None).await
    }

    pub async fn set_todo_status_as(
        &self,
        id: i64,
        status: dozer_core::protocol::TodoStoredStatus,
        actor: &str,
    ) -> Result<TodoInfo> {
        self.set_todo_status_with_actor(id, status, Some(actor))
            .await
    }

    /// 改状态并在同一次写入里往正文末尾追加 `note`。
    pub async fn set_todo_status_noted(
        &self,
        id: i64,
        status: dozer_core::protocol::TodoStoredStatus,
        actor: &str,
        note: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<TodoInfo> {
        self.send_set_todo_status(Request::SetTodoStatus {
            id,
            status,
            actor: Some(actor.to_owned()),
            note: note.map(str::to_owned),
            session_id: session_id.map(str::to_owned),
        })
        .await
    }

    async fn set_todo_status_with_actor(
        &self,
        id: i64,
        status: dozer_core::protocol::TodoStoredStatus,
        actor: Option<&str>,
    ) -> Result<TodoInfo> {
        self.send_set_todo_status(Request::SetTodoStatus {
            id,
            status,
            actor: actor.map(str::to_owned),
            note: None,
            session_id: None,
        })
        .await
    }

    pub async fn list_todo_work_intervals(&self, todo_id: i64) -> Result<Vec<WorkInterval>> {
        match self
            .roundtrip(&Request::ListTodoWorkIntervals { todo_id })
            .await?
        {
            Reply::TodoWorkIntervals { intervals } => Ok(intervals),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_project_work_intervals(
        &self,
        project_id: i64,
    ) -> Result<Vec<ProjectWorkInterval>> {
        match self
            .roundtrip(&Request::ListProjectWorkIntervals { project_id })
            .await?
        {
            Reply::ProjectWorkIntervals { intervals } => Ok(intervals),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn save_commit_reviews(
        &self,
        todo_id: i64,
        verdicts: Vec<CommitVerdict>,
        agent: &str,
        session_id: Option<&str>,
    ) -> Result<Vec<CommitReview>> {
        self.commit_reviews_reply(&Request::SaveCommitReviews {
            todo_id,
            verdicts,
            agent: agent.to_owned(),
            session_id: session_id.map(str::to_owned),
        })
        .await
    }

    pub async fn list_commit_reviews(
        &self,
        project_id: i64,
        todo_id: Option<i64>,
    ) -> Result<Vec<CommitReview>> {
        self.commit_reviews_reply(&Request::ListCommitReviews {
            project_id,
            todo_id,
        })
        .await
    }

    pub async fn save_requirement_review(
        &self,
        todo_id: i64,
        items: Vec<RequirementItem>,
        commits: Vec<String>,
        agent: &str,
        session_id: Option<&str>,
    ) -> Result<Vec<RequirementReview>> {
        self.requirement_reviews_reply(&Request::SaveRequirementReview {
            todo_id,
            items,
            commits,
            agent: agent.to_owned(),
            session_id: session_id.map(str::to_owned),
        })
        .await
    }

    pub async fn list_requirement_reviews(&self, todo_id: i64) -> Result<Vec<RequirementReview>> {
        self.requirement_reviews_reply(&Request::ListRequirementReviews { todo_id })
            .await
    }

    async fn requirement_reviews_reply(&self, request: &Request) -> Result<Vec<RequirementReview>> {
        match self.roundtrip(request).await? {
            Reply::RequirementReviews { reviews } => Ok(reviews),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    async fn commit_reviews_reply(&self, request: &Request) -> Result<Vec<CommitReview>> {
        match self.roundtrip(request).await? {
            Reply::CommitReviews { reviews } => Ok(reviews),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    async fn send_set_todo_status(&self, request: Request) -> Result<TodoInfo> {
        match self.roundtrip(&request).await? {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_categories(&self, project_id: i64) -> Result<Vec<CategoryInfo>> {
        match self
            .roundtrip(&Request::ListCategories { project_id })
            .await?
        {
            Reply::Categories { categories } => Ok(categories),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn add_category(
        &self,
        project_id: i64,
        parent_id: Option<i64>,
        name: &str,
    ) -> Result<CategoryInfo> {
        match self
            .roundtrip(&Request::AddCategory {
                project_id,
                parent_id,
                name: name.into(),
            })
            .await?
        {
            Reply::Category { category } => Ok(category),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn rename_category(&self, id: i64, name: &str) -> Result<CategoryInfo> {
        match self
            .roundtrip(&Request::RenameCategory {
                id,
                name: name.into(),
            })
            .await?
        {
            Reply::Category { category } => Ok(category),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn delete_category(&self, id: i64) -> Result<()> {
        match self.roundtrip(&Request::DeleteCategory { id }).await? {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn reparent_category(
        &self,
        id: i64,
        new_parent_id: Option<i64>,
    ) -> Result<CategoryInfo> {
        match self
            .roundtrip(&Request::ReparentCategory { id, new_parent_id })
            .await?
        {
            Reply::Category { category } => Ok(category),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn move_category_sibling(
        &self,
        id: i64,
        direction: CategoryMoveDirection,
    ) -> Result<CategoryInfo> {
        match self
            .roundtrip(&Request::MoveCategorySibling { id, direction })
            .await?
        {
            Reply::Category { category } => Ok(category),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn set_todo_category(&self, id: i64, category_id: Option<i64>) -> Result<TodoInfo> {
        match self
            .roundtrip(&Request::SetTodoCategory { id, category_id })
            .await?
        {
            Reply::Todo { todo } => Ok(todo),
            Reply::Error { message } => Err(anyhow::anyhow!(message)),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn list_conversations(
        &self,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<ConversationSummary>> {
        match self
            .roundtrip(&Request::ListConversations {
                cwd: cwd.into(),
                agent,
                limit,
                offset,
            })
            .await?
        {
            Reply::Conversations { conversations } => Ok(conversations),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_conversation_turns(
        &self,
        conversation_id: &str,
        after_turn_index: i64,
        limit: u32,
    ) -> Result<Vec<TurnRecord>> {
        match self
            .roundtrip(&Request::GetConversationTurns {
                conversation_id: conversation_id.into(),
                after_turn_index,
                limit,
            })
            .await?
        {
            Reply::ConversationTurns { turns, .. } => Ok(turns),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn backfill_project_transcripts(&self, cwd: &str) -> Result<u32> {
        Ok(self
            .backfill_project_transcripts_report(cwd)
            .await?
            .imported_files)
    }

    /// 与 [`Self::backfill_project_transcripts`] 同一请求,多带回失败明细。
    pub async fn backfill_project_transcripts_report(
        &self,
        cwd: &str,
    ) -> Result<dozer_model::BackfillReport> {
        match self
            .roundtrip(&Request::BackfillProjectTranscripts { cwd: cwd.into() })
            .await?
        {
            Reply::BackfillDone {
                imported_files,
                failed_total,
                failures,
            } => Ok(dozer_model::BackfillReport {
                imported_files,
                failed_total,
                failures,
            }),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn remove_project(&self, id: i64) -> Result<()> {
        match self.roundtrip(&Request::RemoveProject { id }).await? {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn delete_project_transcripts(&self, cwd: &str) -> Result<u32> {
        match self
            .roundtrip(&Request::DeleteProjectTranscripts { cwd: cwd.into() })
            .await?
        {
            Reply::DeletedTranscripts { conversations } => Ok(conversations),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 某 cwd 下会话列表，每行附上该会话的总结(`None` 表示该会话没有
    /// 已产出的总结，spec 2026-08-27)。
    pub async fn list_conversations_with_summaries(
        &self,
        cwd: &str,
        agent: Option<AgentKind>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<(ConversationSummary, Option<SessionSummaryPayload>)>> {
        match self
            .roundtrip(&Request::ListConversationsWithSummaries {
                cwd: cwd.into(),
                agent,
                limit,
                offset,
            })
            .await?
        {
            Reply::ConversationsWithSummaries { rows } => Ok(rows),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_usage_summary(
        &self,
        cwd: &str,
        since_ts: Option<u64>,
    ) -> Result<Vec<(ConversationSummary, UsagePayload)>> {
        match self
            .roundtrip(&Request::GetUsageSummary {
                cwd: cwd.into(),
                since_ts,
            })
            .await?
        {
            Reply::UsageSummary { rows } => Ok(rows),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn update_preview_context(
        &self,
        project_id: i64,
        context: Option<PreviewContext>,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::UpdatePreviewContext {
                project_id,
                context,
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_preview_context(&self, project_id: i64) -> Result<Option<PreviewContext>> {
        match self
            .roundtrip(&Request::GetPreviewContext { project_id })
            .await?
        {
            Reply::PreviewContext { context } => Ok(context),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn run_browser_v2(
        &self,
        request: dozer_core::browser_use::v2::BrowserRequestV2,
    ) -> Result<dozer_core::browser_use::v2::BrowserResultV2> {
        match self
            .roundtrip(&Request::RunBrowserV2 {
                request: Box::new(request),
            })
            .await?
        {
            Reply::BrowserV2Result { result } => Ok(*result),
            other => bail!("Unexpected browser v2 reply: {other:?}"),
        }
    }

    pub async fn take_pending_browser_v2(
        &self,
        project_id: i64,
    ) -> Result<Vec<dozer_core::browser_use::v2::BrowserRequestV2>> {
        self.take_pending_browser_v2_as(project_id, None).await
    }

    /// Poll as a leased GUI instance (see `CapabilityBus::take`).
    pub async fn take_pending_browser_v2_as(
        &self,
        project_id: i64,
        gui_instance: Option<&str>,
    ) -> Result<Vec<dozer_core::browser_use::v2::BrowserRequestV2>> {
        match self
            .roundtrip(&Request::TakePendingBrowserV2 {
                project_id,
                gui_instance: gui_instance.map(str::to_owned),
            })
            .await?
        {
            Reply::PendingBrowserV2 { requests } => Ok(requests),
            other => bail!("Unexpected browser v2 reply: {other:?}"),
        }
    }

    pub async fn report_browser_v2_result(
        &self,
        result: dozer_core::browser_use::v2::BrowserResultV2,
    ) -> Result<()> {
        self.report_browser_v2_result_as(result, None).await
    }

    /// Report as a leased GUI instance; a replaced instance is rejected.
    pub async fn report_browser_v2_result_as(
        &self,
        result: dozer_core::browser_use::v2::BrowserResultV2,
        gui_instance: Option<&str>,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::ReportBrowserV2Result {
                result: Box::new(result),
                gui_instance: gui_instance.map(str::to_owned),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("Unexpected browser v2 reply: {other:?}"),
        }
    }

    pub async fn query_browser_v2(
        &self,
        project_id: i64,
        request_id: String,
    ) -> Result<dozer_core::browser_use::v2::BrowserResultV2> {
        match self
            .roundtrip(&Request::QueryBrowserV2 {
                project_id,
                request_id,
            })
            .await?
        {
            Reply::BrowserV2Result { result } => Ok(*result),
            other => bail!("Unexpected browser v2 reply: {other:?}"),
        }
    }

    pub async fn cancel_browser_v2(
        &self,
        project_id: i64,
        request_id: String,
    ) -> Result<dozer_core::browser_use::v2::BrowserResultV2> {
        match self
            .roundtrip(&Request::CancelBrowserV2 {
                project_id,
                request_id,
            })
            .await?
        {
            Reply::BrowserV2Result { result } => Ok(*result),
            other => bail!("Unexpected browser v2 reply: {other:?}"),
        }
    }

    /// T13:提交一条预览命令,等待终态(app 处理或超时)。
    pub async fn run_preview_command(
        &self,
        command: PreviewCommand,
    ) -> Result<dozer_core::protocol::PreviewCommandOutcome> {
        match self
            .roundtrip(&Request::RunPreviewCommand { command })
            .await?
        {
            Reply::PreviewCommandResult { outcome } => Ok(outcome),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// T13:app 取走某项目待处理的预览命令。
    pub async fn take_pending_preview_commands(
        &self,
        project_id: i64,
    ) -> Result<Vec<PreviewCommand>> {
        match self
            .roundtrip(&Request::TakePendingPreviewCommands { project_id })
            .await?
        {
            Reply::PendingPreviewCommands { commands } => Ok(commands),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// T13:app 回报某条预览命令的终态。
    pub async fn report_preview_command_outcome(
        &self,
        outcome: dozer_core::protocol::PreviewCommandOutcome,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::ReportPreviewCommandOutcome { outcome })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 通用 C 类能力调用:提交一条能力请求,等待终态(GUI 处理或超时)。
    pub async fn run_capability(&self, request: CapabilityRequest) -> Result<CapabilityResult> {
        match self.roundtrip(&Request::RunCapability { request }).await? {
            Reply::CapabilityResult { result } => Ok(result),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// GUI 取走某项目待处理的能力请求(带租约 id)。
    pub async fn take_pending_capabilities(
        &self,
        project_id: i64,
        gui_instance: Option<&str>,
    ) -> Result<Vec<CapabilityRequest>> {
        match self
            .roundtrip(&Request::TakePendingCapabilities {
                project_id,
                gui_instance: gui_instance.map(str::to_owned),
            })
            .await?
        {
            Reply::PendingCapabilities { requests } => Ok(requests),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// GUI 回报一条能力结果(带租约 id;被顶替的实例会被拒绝)。
    pub async fn report_capability_result(
        &self,
        result: CapabilityResult,
        gui_instance: Option<&str>,
    ) -> Result<()> {
        match self
            .roundtrip(&Request::ReportCapabilityResult {
                result,
                gui_instance: gui_instance.map(str::to_owned),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 查询一条能力请求;未知 id 回 `InvalidParams`。
    pub async fn query_capability(
        &self,
        project_id: i64,
        request_id: &str,
    ) -> Result<CapabilityResult> {
        match self
            .roundtrip(&Request::QueryCapability {
                project_id,
                request_id: request_id.to_owned(),
            })
            .await?
        {
            Reply::CapabilityResult { result } => Ok(result),
            other => bail!("意外应答: {other:?}"),
        }
    }

    /// 取消一条在途能力请求;未知 id 回 `InvalidParams`。
    pub async fn cancel_capability(
        &self,
        project_id: i64,
        request_id: &str,
    ) -> Result<CapabilityResult> {
        match self
            .roundtrip(&Request::CancelCapability {
                project_id,
                request_id: request_id.to_owned(),
            })
            .await?
        {
            Reply::CapabilityResult { result } => Ok(result),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn record_session_summary(&self, id: &str, title: &str, summary: &str) -> Result<()> {
        match self
            .roundtrip(&Request::RecordSessionSummary {
                session_id: id.into(),
                title: title.into(),
                summary: summary.into(),
            })
            .await?
        {
            Reply::Ok => Ok(()),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn get_session_summary(&self, id: &str) -> Result<Option<SessionSummaryPayload>> {
        match self
            .roundtrip(&Request::GetSessionSummary {
                session_id: id.into(),
            })
            .await?
        {
            Reply::SessionSummary { summary } => Ok(summary),
            other => bail!("意外应答: {other:?}"),
        }
    }

    pub async fn attach(
        &self,
        id: &str,
        from_offset: u64,
    ) -> Result<(Vec<u8>, u64, mpsc::UnboundedReceiver<TermEvent>)> {
        // 复审 R2:attach 也是业务入口,同样先握手(缓存,只跑一次)。
        self.ensure_version_checked().await?;
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(&self.socket))
            .await
            .map_err(|_| timeout_error("连接 daemon 超时"))??;
        let (r, mut w) = stream.into_split();
        let request = encode_request_checked(&Request::Attach {
            session_id: id.into(),
            from_offset,
        })?;
        tokio::time::timeout(WRITE_TIMEOUT, w.write_all(request.as_bytes()))
            .await
            .map_err(|_| timeout_error("写入 daemon 超时"))??;
        let mut reader = FrameReader::new(BufReader::new(r));
        let first =
            tokio::time::timeout(HANDSHAKE_TIMEOUT, reader.next_frame(MAX_SERVER_FRAME_BYTES))
                .await
                .map_err(|_| timeout_error("attach 握手超时"))??
                .ok_or_else(|| anyhow!("daemon 断开"))?;
        let (snapshot, next) = match decode_line::<Reply>(&first)? {
            Reply::Attached {
                snapshot_b64,
                next_offset,
                ..
            } => (B64.decode(snapshot_b64.as_bytes())?, next_offset),
            Reply::Error { message } => bail!("attach 失败: {message}"),
            other => bail!("意外应答: {other:?}"),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let id = id.to_string();
        tokio::spawn(async move {
            let _keep_writer = w;
            loop {
                tokio::select! {
                    // consumer（rx）被 drop（例如 tab 被关闭）：没有人再消费事件，
                    // 停止读循环，随后 lines/_keep_writer 一并 drop，UnixStream
                    // 两端都关闭，daemon 侧 handle_conn 才能在下一次
                    // lines.next_line() 上收到 EOF 并退出，避免任务+FD 滞留。
                    _ = tx.closed() => {
                        tracing::debug!(session_id = %id, "attach receiver 已关闭，读任务退出");
                        break;
                    }
                    line = reader.next_frame(MAX_SERVER_FRAME_BYTES) => {
                        match line {
                            Ok(Some(line)) => {
                                let ev = match decode_line::<Reply>(&line) {
                                    Ok(Reply::Output { data_b64, .. }) => B64
                                        .decode(data_b64.as_bytes())
                                        .map(TermEvent::Output)
                                        .unwrap_or(TermEvent::Disconnected),
                                    Ok(Reply::AgentEvent { agent, state, transcript_path, .. }) => {
                                        TermEvent::Agent { agent, state, transcript_path }
                                    }
                                    Ok(Reply::Exited { code, .. }) => TermEvent::Exited(code),
                                    Ok(Reply::Error { message }) if message.contains("lagged") =>
                                        TermEvent::Lagged,
                                    _ => continue,
                                };
                                let stop = matches!(ev, TermEvent::Exited(_) | TermEvent::Disconnected);
                                if tx.send(ev).is_err() || stop {
                                    tracing::debug!(session_id = %id, "attach 读任务退出（发送失败或会话结束）");
                                    break;
                                }
                            }
                            _ => {
                                tracing::debug!(session_id = %id, "attach 读任务退出（daemon 断开）");
                                let _ = tx.send(TermEvent::Disconnected);
                                break;
                            }
                        }
                    }
                }
            }
        });
        Ok((snapshot, next, rx))
    }
}

/// `shutdown_daemon()` 的超时/协议错误/成功三分支映射,拆成纯函数是为了
/// 不用真的等 90s 或起一个假 UDS server 就能测到每条分支(`Client`::
/// `shutdown_daemon` 本身只做一次 `tokio::time::timeout` 包裹,逻辑全在
/// 这里)。
fn interpret_shutdown_reply(
    outcome: std::result::Result<Result<Reply>, tokio::time::error::Elapsed>,
) -> Result<()> {
    match outcome {
        Err(_) => Err(anyhow!("等待 dozerd 停止超时")),
        Ok(Err(e)) => Err(e),
        Ok(Ok(Reply::Ok)) => Ok(()),
        Ok(Ok(other)) => Err(anyhow!("意外应答: {other:?}")),
    }
}

/// 把 `Client` 内部的 `anyhow::Error` 归类成面板可区分的 `ServiceError`:带类型的原样返回,
/// IO 错误(连不上/读写断开)与握手的 `Unreachable`(守护进程不在/断开)归
/// `Unavailable`,其余(版本/产品不一致、意外应答、解码失败)归 `Protocol`。
pub fn into_service_error(e: anyhow::Error) -> ServiceError {
    match e.downcast::<ServiceError>() {
        Ok(se) => se,
        Err(e) if e.downcast_ref::<std::io::Error>().is_some() => {
            ServiceError::new(ServiceErrorKind::Unavailable, e.to_string())
        }
        Err(e)
            if e.downcast_ref::<ClientError>()
                .is_some_and(|ce| matches!(ce.kind, ClientErrorKind::Unreachable(_))) =>
        {
            ServiceError::new(ServiceErrorKind::Unavailable, e.to_string())
        }
        Err(e) => ServiceError::new(ServiceErrorKind::Protocol, e.to_string()),
    }
}

mod services;

#[cfg(test)]
mod operation_timeout_tests {
    use super::*;

    fn capability(deadline_ms: u64) -> CapabilityRequest {
        CapabilityRequest {
            request_id: "r1".into(),
            project_id: 1,
            capability: "browser_wait".into(),
            args: serde_json::Value::Null,
            deadline_ms,
            concurrency: dozer_core::protocol::CapabilityConcurrency::SerialPerProject,
            mutating: false,
            actor: None,
        }
    }

    /// The daemon answers by the request's own deadline; waiting only the
    /// generic 10s would abandon a long `browser_wait` or full-page capture
    /// before the daemon can classify it.
    #[test]
    fn a_long_run_capability_outlives_the_generic_timeout() {
        let deadline = dozer_core::browser_use::now_ms() + 30_000;
        let timeout = operation_timeout(&Request::RunCapability {
            request: capability(deadline),
        });
        assert!(
            timeout > Duration::from_secs(30),
            "unexpected timeout {timeout:?}"
        );
        // A short capability still does not wait the whole 10s.
        let deadline = dozer_core::browser_use::now_ms() + 2_000;
        let timeout = operation_timeout(&Request::RunCapability {
            request: capability(deadline),
        });
        assert!(timeout < Duration::from_secs(5), "unexpected {timeout:?}");
    }
}
