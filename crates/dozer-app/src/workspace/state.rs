//! Workspace 内核:ProjectRestore/RestorePayload/ReviewSource/ReviewView/SshOut/
//! TabBackend/SessionTab/ShellIo/`struct Workspace` + `impl Workspace`,以及
//! 项目恢复、agent 卡片刷新、git/磁盘用量轮询、review 内容等辅助函数。

use crate::app::{Message, PROJECT_PREVIEW_ID_OFFSET, PanelKind, ProjectId};
use crate::extensions::browser;
use crate::extensions::codehealth;
use crate::extensions::conversations;
use crate::extensions::database;
use crate::extensions::files;
use crate::extensions::project;
use crate::extensions::search;
use crate::extensions::ssh;
use crate::extensions::todo;
use crate::extensions::usage;
use crate::osc::OscScanner;
use crate::preview::PreviewPane;
use crate::project::FileTree;
use crate::term::term_model::TerminalModel;
use dozer_client::Client;
use dozer_core::protocol::{AgentKind, ProjectInfo, SessionInfo};
pub use dozer_panel_conversations::snapshot::ReviewView;

dozer_core::scope!(LOG, module, "shell");

/// 本进程的 GUI 实例 id(lease):进程内固定、跨进程不同。daemon 据此识别
/// "旧 GUI 被新 GUI 顶替"并拒绝旧实例迟到的 `ReportBrowserV2Result`。
pub(crate) fn gui_instance_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| format!("gui-{}", uuid::Uuid::new_v4()))
}

/// GUI 命令轮询驱动：消费当前项目的预览和 Browser Use 命令。
/// 聚焦项目由 App::update 同步，首页不请求；同一进程只启动一次。
pub(crate) fn spawn_gui_command_poller(
    io: &ShellIo,
    project: std::sync::Arc<std::sync::atomic::AtomicI64>,
    projects: std::sync::Arc<std::sync::Mutex<Vec<i64>>>,
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    if started.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let client = io.client.clone();
    let proxy = io.proxy.clone();
    io.handle.spawn(async move {
        // Idle poll is 400ms, but a busy queue (MCP bursts) drains at 25ms so
        // one-request-per-tick serialization does not starve pending calls.
        let mut delay = std::time::Duration::from_millis(400);
        loop {
            tokio::time::sleep(delay).await;
            let mut busy = false;
            let pid = project.load(std::sync::atomic::Ordering::Relaxed);
            // Native v2 requests are routed for every open project while the GUI
            // is alive (even when no project is on screen, i.e. Home), otherwise a
            // dispatched background request would look like a vanished GUI.
            let mut polled = if pid > 0 { vec![pid] } else { Vec::new() };
            if let Ok(open) = projects.lock() {
                for id in open.iter() {
                    if *id > 0 && !polled.contains(id) {
                        polled.push(*id);
                    }
                }
            }
            for id in polled {
                // Generic capabilities are routed for every open project (a
                // background project or a project shown on Home still gets its
                // preview navigation and browser requests served).
                if let Ok(requests) = client
                    .take_pending_capabilities(id, Some(gui_instance_id()))
                    .await
                    && !requests.is_empty()
                {
                    busy = true;
                    let _ = proxy.send_event(Message::CapabilityRequestsFetched(id, requests));
                }
            }
            delay = if busy {
                std::time::Duration::from_millis(25)
            } else {
                std::time::Duration::from_millis(400)
            };
        }
    });
}
use iced_winit::winit::event_loop::EventLoopProxy;
use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use super::*;

/// `Stub` → `Loaded` 促成的中间产物:一个项目的完整恢复素材,且**可以跨线程
/// 搬运**。
///
/// 为什么需要这一层、而不是让异步任务直接产出 `Workspace`:`Workspace` 不是
/// `Send`(`TerminalModel` 内部用 `Rc<RefCell<..>>` 收 PTY 应答),所以它既不能
/// 在 `handle.spawn` 的任务里被构造出来带回,也不能塞进 `Message`——`Message`
/// 一旦不 `Send`,`EventLoopProxy<Message>` 跟着不 `Send`,全文件所有
/// `handle.spawn(async { .. proxy.send_event(..) })` 会一起编译不过。
///
/// 于是促成拆成两段:**IO 段**(本结构体,`Client` 往返,可以在 tokio 线程池
/// 上跑)与**装配段**(`Workspace::from_restore`,建终端模型/派生转发任务,
/// 只能在 UI 线程跑)。本结构体的每个字段都是 `Send` 的纯数据/通道端点。
pub struct ProjectRestore {
    pub(crate) project: ProjectInfo,
    /// 最近项目列表(顺带取回,省一次往返)。
    pub(crate) recent_projects: Vec<ProjectInfo>,
    /// 已 attach 上的存活会话。
    pub(crate) sessions: Vec<(
        dozer_model::SessionInfo,
        dozer_panel_agent::stream::Connection,
    )>,
}

/// `Message::ProjectSlotLoaded` 的载荷:一份**一次性**的 [`ProjectRestore`]
/// 信封。
///
/// `Message` 必须 `Clone + Debug`(iced 的控件回调按值要一份消息),而
/// `ProjectRestore` 里的 `UnboundedReceiver` 复制不了——通道的接收端只能有
/// 一个。所以用 `Arc<Mutex<Option<..>>>` 包一层:`Clone` 只复制句柄,真正的
/// 素材由第一个 [`RestorePayload::take`] 的人拿走,之后再取得到 `None`(消息
/// 在 winit 事件环里只会被处理一次,不会真的出现第二个取用者)。
pub struct RestorePayload(Arc<Mutex<Option<Box<ProjectRestore>>>>);

impl RestorePayload {
    pub(crate) fn new(restore: ProjectRestore) -> Self {
        Self(Arc::new(Mutex::new(Some(Box::new(restore)))))
    }

    /// 取走信封里的素材;已被取走(或锁中毒)时返回 `None`,调用方当作
    /// "这次促成结果没人要了"处理即可。
    pub(crate) fn take(&self) -> Option<Box<ProjectRestore>> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

impl Clone for RestorePayload {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl std::fmt::Debug for RestorePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RestorePayload(..)")
    }
}

pub(crate) use dozer_panel_agent::launch::PickerLaunch;

#[allow(unused_imports)]
pub(crate) use dozer_panel_agent::card::{
    apply_refresh as apply_agent_card_refresh, refresh_plan as agent_card_refresh_plan,
    workspace_git_info,
};
pub use dozer_panel_agent::state::AgentPanelState;
#[allow(unused_imports)]
pub use dozer_panel_agent::tabs::{SessionTab, TabBackend, TabOut, WorkspaceGitInfo};
use dozer_services::SessionService;
use std::sync::Arc as StdArc;
/// UI → SSH 泵任务的写指令(`Workspace::spawn_ssh_tab` 消费)。
pub type SshOut = TabOut;

/// 外壳侧共享句柄的一次性快照。项目态(`Workspace`)的方法要发起异步 IO
/// 时需要 daemon 客户端 / tokio 句柄 / 事件回灌通道,但这三样东西整个程序
/// 只有一份、长在 `App` 上(P2a 多项目并行:N 个 `Workspace` 共用同一份)。
///
/// 为什么按值克隆传进来,而不是让 `Workspace` 反过来借 `App`:
/// `App::active_workspace_mut()` 交出的 `&mut Workspace` 本身就是从
/// `&mut self` 里借出去的,此时再取 `&self.client` 就是同时可变+不可变借
/// `self`,借用检查器不放行。三个句柄的 `clone` 都只是 `Arc` 级别的浅拷贝,
/// 每次 `update` 克隆一份的代价可以忽略。
#[derive(Clone)]
pub struct ShellIo {
    pub(crate) client: Client,
    pub(crate) handle: Handle,
    pub(crate) proxy: EventLoopProxy<Message>,
    /// 进程内共享的 Git 读取运行时。所有项目订阅/刷新都走它,不再每个项目
    /// 各自 discover + status。
    pub(crate) git_runtime: dozer_git_runtime::GitRuntime,
    /// 启动时探测一次的客户端能力快照(见 `crate::capabilities`)。Workspace
    /// 侧的预览路由/预算从这里读取,不再自己探测硬件。
    pub(crate) capabilities: Arc<crate::capabilities::ClientCapabilities>,
    /// 安全启动(Phase C Task 7):上次启动未完成时,只恢复预览 tab 壳、
    /// 不自动加载文件。
    pub(crate) safe_startup: bool,
    /// 终端网格尺寸快照(新建会话时让新 PTY 一开始就匹配 pane 实际大小)。
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// "退出前必须等它跑完"的 spawn 任务句柄暂存区(与 `App` 共享同一份
    /// `Arc`)。关 tab 时发往 daemon 的 kill/总结请求属于此类——不然 App
    /// 退出时 tokio runtime 直接 drop,任务可能没来得及把 kill 发出去,
    /// daemon 侧会话仍是 `alive`,下次启动又被恢复出来(P1x 验收反馈)。
    /// 见 [`ShellIo::track_exit_critical`] 与 `App::wait_for_pending_exit_tasks`。
    pub(crate) pending_exit_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl ShellIo {
    /// 给面板模块的执行原语:`wrap` 把面板自己的 `Message` 包成宿主 `Message`(通常是 `Message::<面板>`)。
    pub(crate) fn panel_io<M: Send + 'static>(
        &self,
        wrap: fn(M) -> Message,
    ) -> crate::panel_host::PanelIo<M> {
        let proxy = self.proxy.clone();
        crate::panel_host::PanelIo::new(
            crate::host_adapters::services::services_for(&self.client),
            self.handle.clone(),
            move |m| {
                let _ = proxy.send_event(wrap(m));
            },
        )
    }

    /// 登记一个"退出前必须等完"的 spawn 任务。调用方仍按 fire-and-forget
    /// 的写法 `io.handle.spawn(...)`,只是把返回的 `JoinHandle` 交这里
    /// 存着,而不是直接丢弃——退出时 `App::wait_for_pending_exit_tasks`
    /// 会把它们收走、`block_on` 等到完成或超时。
    pub(crate) fn track_exit_critical(&self, task: tokio::task::JoinHandle<()>) {
        if let Ok(mut pending) = self.pending_exit_tasks.lock() {
            pending.push(task);
        }
    }

    /// T11 bullet 3:为某个加载阶段 arm 一个看门狗超时。睡 `stage_timeout(stage)`
    /// 后回灌 [`Message::PreviewResult`](`LoadTimeout`),由处理器按 generation + stage 校验
    /// 决定是否判失败(推进到下一阶段会 arm 新的超时,旧的自然失配被丢弃)。
    pub(crate) fn arm_load_timeout(
        &self,
        project_id: ProjectId,
        kind: PanelKind,
        tab_id: usize,
        generation: u64,
        stage: crate::preview::PreviewLoadStage,
    ) {
        let proxy = self.proxy.clone();
        let duration = crate::preview::stage_timeout(stage);
        self.handle.spawn(async move {
            tokio::time::sleep(duration).await;
            let _ = proxy.send_event(Message::PreviewResult(
                project_id,
                kind,
                dozer_panel_preview::Message::LoadTimeout {
                    tab_id,
                    generation,
                    stage,
                },
            ));
        });
    }
}

/// Workspace 生命周期的进程级唯一 owner:关闭/重建后旧 ready 不能匹配新对象。
static NEXT_GIT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_git_owner() -> u64 {
    NEXT_GIT_OWNER
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .wrapping_add(1)
}

/// 提示符出现后安静这么久,才算没人收集的命令结束了。
const PROMPT_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// agent 命令与用户对 SSH 终端的占用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SshControl {
    Free,
    /// agent 的命令在跑,用户输入被挡住。
    Locked,
    /// 命令在问密码或 y/n,轮到用户。
    WaitingUser,
}

pub struct Workspace {
    /// Agent 面板自有状态(会话/页签/交互态/发件箱)。`Workspace` 通过
    /// `Deref` 暴露其字段,让既有 `ws.tabs` / `ws.active` 等访问保持可读。
    pub(crate) agent: AgentPanelState,
    /// SSH tab 创建期间的写指令发送端暂存区,语义同 `pending`——
    /// `on_tab_attached` 时取出,取得到就是 SSH tab(`backend = Custom(
    /// out }`),取不到就是本地 tab(`backend = Daemon`)。
    pub(crate) ssh_out_pending: HashMap<usize, mpsc::UnboundedSender<SshOut>>,
    /// SSH 面板自己的 tab 集合(阶段 4)——与 `tabs`/`active`(右侧共享
    /// agent/本地终端条)完全独立。目前只装 `TabBackend::Custom` 的
    /// `SessionTab`(种类=`SshTabKind::Terminal`);阶段 3 起 SFTP 种类
    /// 的 tab 走另一个集合(`sftp_tabs`,内容不是 `SessionTab`,见阶段 3
    /// 计划),不混进这里。
    pub(crate) ssh_tabs: Vec<SessionTab>,
    /// SSH 面板当前显示哪个 tab——身份寻址(不是下标),因为 tab 会被
    /// 用户关闭导致下标漂移。`None` = 没有任何 SSH 终端 tab 打开。
    pub(crate) ssh_active: Option<(String, ssh::SshTabKind)>,
    /// 已经连上的 SSH 连接,agent 的 `ssh_*` 工具只能借用这里的。
    pub(crate) ssh_live: ssh::live::LiveConns,
    /// 用户在某台主机的终端里是否有敲了还没提交的输入(按主机 id)。
    pub(crate) ssh_line_dirty: HashMap<String, bool>,
    /// 回车(或 agent 的命令)发出后还没有输出回来的主机。
    pub(crate) ssh_awaiting: std::collections::HashSet<String>,
    /// 每台主机最近一条 agent 敲进终端的命令。
    pub(crate) ssh_runs: HashMap<String, ssh::agent::ActiveRun>,
    /// SFTP tab 状态(阶段 3),按 host_id 去重——同一主机同时只有一个
    /// SFTP tab 有意义(见 spec 的既有论证)。
    pub(crate) sftp_tabs: HashMap<String, ssh::sftp::SftpTabState>,
    /// SSH tab 栏溢出下拉锚点,语义同 `term_tab_overflow_anchor`。
    pub(crate) ssh_tab_overflow_anchor: Option<(f32, f32)>,
    /// 预览域状态机(P1d).
    pub(crate) preview: PreviewPane,
    /// Project 面板右配对的预览状态机——独立的 `PreviewPane` 实例,与
    /// `preview`(Files 面板)互不干扰,项目链接打开的文件进这里而不是进
    /// Files 预览(见 `Project::OpenLink` 的路由)。
    pub(crate) project_preview: PreviewPane,
    /// 预览域错误文案(打开文件失败等), RED 显示在预览栏地址栏下方。
    pub(crate) preview_error: Option<dozer_model::LocalizedText>,
    /// Project 面板右配对预览的错误文案,语义同 `preview_error`。
    pub(crate) project_preview_error: Option<dozer_model::LocalizedText>,
    /// 预览上下文推送的防抖 nonce:每次变化时自增，延迟任务醒来后只有
    /// "自己发起时的值仍是最新值"才真正推送，否则说明中途又有新变化，
    /// 让更晚的那次任务去做(trailing-edge 防抖，见
    /// `spawn_preview_context_push`)。
    pub(crate) preview_context_nonce: Arc<std::sync::atomic::AtomicU64>,
    /// 浏览器面板状态——自己的 `Message`/`update`/`view`,见
    /// `extensions::browser`。挂在每个 `Workspace` 上(不像 Git Log 挂在
    /// `App` 上),项目切换靠 `Workspace` 生命周期天然隔离。
    pub(crate) browser: browser::State,
    /// 终端下方 Agent 上下文条状态(每项目一份)。见
    /// `extensions::agent_context`。
    pub(crate) agent_context: crate::extensions::agent_context::State,
    /// `dozer://flyfish/__file__` 端点的文件白名单;与 main.rs 的协议
    /// 闭包共享(Arc),打开文件时插入.
    pub(crate) allowed_files: Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>>,
    /// 对话面板列表、详情、总结与请求状态——见
    /// `extensions::conversations::WorkspaceState`(2026-09-15 从 `Workspace`
    /// 上平铺的 7 个 `conversation_*` 字段收拢而来)。
    pub(crate) conversations: conversations::WorkspaceState,
    /// 当前项目的 agent 用量统计（会话粒度；扫描+解析全量 transcript，比
    /// `conversations` 贵得多,所以不像它那样在回合结束时自动刷新——只在
    /// 切到 Usage 面板或点手动刷新按钮时才重新扫
    /// （spec 非目标"不做实时更新"）。
    /// Usage 面板 per-project 状态——见 `extensions::usage::WorkspaceState`。
    pub(crate) usage: usage::WorkspaceState,
    /// 代码健康度面板 per-project 状态——见 `extensions::codehealth::WorkspaceState`。
    pub(crate) codehealth: codehealth::WorkspaceState,
    /// 当前项目（None=未打开；P1g）。
    pub(crate) project: Option<ProjectInfo>,
    /// 最近项目（切换用）。
    pub(crate) recent_projects: Vec<ProjectInfo>,
    /// 本项目在共享 `GitRuntime` 里的订阅;`None` = 尚未订阅或订阅失败。
    /// 关闭项目/改路径时显式退订。
    pub(crate) git_token: Option<dozer_git_runtime::SubscriptionToken>,
    /// 这个 Workspace 对象的生命周期身份;ready 必须同时匹配 owner 与 request。
    pub(crate) git_owner: u64,
    /// 订阅请求意图:每次 start_git_subscription 递增,ready 消息按它拒绝旧意图。
    pub(crate) git_subscription_request: u64,
    /// 已接受快照的 Agent 投影版本,与订阅身份共同拒绝迟到后台结果。
    pub(crate) agent_git_projection: crate::host_adapters::agent_git_projection::ProjectionState,
    /// 非 Git 目录没有工作区身份,runtime 拒绝订阅;退化为旧 `bytegit::watch`
    /// 只驱动文件树/预览刷新(不产生 Git 查询)。
    pub(crate) plain_watch: Option<bytegit::WatchHandle>,
    /// 磁盘占用最近一次启动时间:工作区事件连续到来时按 10s 最短间隔合并,
    /// 激活/打开/回合结束走 force。
    pub(crate) disk_refresh_at: Option<std::time::Instant>,
    pub(crate) disk_refresh_inflight: bool,
    /// Project 信息面板 per-project 状态——见 `extensions::project::WorkspaceState`。
    pub(crate) project_panel: project::WorkspaceState,
    /// 文件预览 tab 栏溢出下拉锚点,语义同 `term_tab_overflow_anchor`。
    pub(crate) preview_tab_overflow_anchor: Option<(f32, f32)>,
    /// 项目预览 tab 栏溢出下拉锚点,语义同上。
    pub(crate) project_preview_tab_overflow_anchor: Option<(f32, f32)>,
    /// Files 面板 per-project 状态——见 `extensions::files::WorkspaceState`。
    pub(crate) files: files::WorkspaceState,
    /// Agent 面板"＋"按钮弹出的"新建"菜单当前是否打开。不需要坐标——面板顶部固定
    /// 位置的下拉,不像项目树右键菜单需要跟随点击坐标。
    /// 关 Agent 面板 tab 前的待确认状态:目标会话处于 Running/AwaitingInput
    /// 时,先把要关的会话存这里并弹确认框,确认后才真正 `close_tab`。存
    /// `SessionInfo.id`(稳定标识)而不是当时的下标——这个确认框迁到独立
    /// 原生窗口后,主窗口在弹窗展示期间仍可交互(不再有遮罩挡住 base
    /// 交互),用户可以在确认前拖动/关闭别的 tab,下标会变;`update` 里
    /// `Message::TermTabCloseConfirm` 落地时要按这个 id 现查当前下标,
    /// 不能直接复用打开确认框那一刻的下标,否则可能关掉“确认框标题里
    /// 写的那个会话”以外的另一个会话。
    /// 消息驱动(非鼠标点击)把焦点拨离预览编辑器时置位——官方 `text_editor`
    /// 的焦点是真实 iced 焦点树的一部分,不能像 vendored `iced-code-editor`
    /// 那样直接对某个实例调 `lose_focus()`,改成一次性位,main.rs 下一帧用
    /// `operation::focusable::unfocus` 统一让出当前焦点(见 `blur_preview_editors`)。
    pub(crate) pending_editor_unfocus: bool,
    /// Todo 面板 per-project 状态——见 `extensions::todo::WorkspaceState`。
    pub(crate) todo: todo::WorkspaceState,
    /// 群聊面板 per-project 状态——见 `extensions::group_chat::WorkspaceState`。
    pub(crate) group_chat: crate::extensions::group_chat::WorkspaceState,
    /// 数据库面板 per-project 状态(当前项目的数据源列表 + 编辑草稿 + 测试
    /// 状态 map)——见 `extensions::database::WorkspaceState`。
    pub(crate) database: database::WorkspaceState,
    /// SSH 面板 per-project 状态——见 `extensions::ssh::WorkspaceState`。
    pub(crate) ssh: ssh::WorkspaceState,
    /// 文件树右键"搜索"弹窗 per-project 状态——见
    /// `extensions::search::WorkspaceState`。瞬态弹窗,不挂左侧图标栏。
    pub(crate) search: search::WorkspaceState,
    /// 这份 `Workspace` 是否只是 `Stub` → `Loaded` 促成期间的"加载中"占位
    /// (见 [`Workspace::loading_for_project`])。占位有正确的 `project`/文件树,
    /// 但会话/git/对话都还没拉,并且整份对象会在
    /// `Message::ProjectSlotLoaded` 到达时被真正的结果替换掉——所以此刻
    /// **不该**替用户在它上面新建终端会话(建出来的会话会随占位一起被丢弃,
    /// 却仍在 daemon 上活着),`spawn_new_tab` 据此原地放弃。
    pub(crate) loading: bool,
}

/// [`Workspace::on_tab_attached`] 的参数——超过 7 个位置参数且其中
/// `cols`/`rows` 相邻同型(顺序传错编译器不报错),按 CLAUDE.md 关键裁决
/// 改具名字段结构体,不加 `#[allow(clippy::too_many_arguments)]`。
pub(crate) struct TabAttachedArgs {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) tab_id: usize,
    pub(crate) info: SessionInfo,
    pub(crate) snapshot: Vec<u8>,
    /// picker 选中的目标 agent——见 `Message::TabAttached` 字段文档。
    pub(crate) picked_agent: Option<AgentKind>,
}

impl std::ops::Deref for Workspace {
    type Target = AgentPanelState;
    fn deref(&self) -> &Self::Target {
        &self.agent
    }
}

impl std::ops::DerefMut for Workspace {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.agent
    }
}

impl Workspace {
    /// 启动/促成恢复:把 daemon 上现存的存活会话逐一 `attach`，快照直接喂给
    /// 新建的 `TerminalModel`（GUI 级会话恢复）。
    ///
    /// 实现分成两段——`fetch_project_restore`(纯 IO,可跨线程)+
    /// `from_restore`(纯装配,必须在 UI 线程)——原因见
    /// [`ProjectRestore`] 的文档。启动路径两段连着跑:调用方用
    /// `runtime.block_on` 驱动,此时窗口还没创建,不占用任何"正在跑的"
    /// UI 线程;恢复完成后的持续输出全部走 `forward_events` 派生任务 +
    /// `EventLoopProxy`,不再阻塞任何线程。
    pub async fn bootstrap(io: &ShellIo, project: ProjectInfo) -> Self {
        let restore = fetch_project_restore(&io.client, project).await;
        // 启动路径没有前身可继承,白名单从空开始。
        Self::from_restore(io, restore, None)
    }

    /// [`ProjectRestore`] → 完整 `Workspace` 的**同步**装配:给每个 attach
    /// 好的会话建终端模型、喂快照、派生转发任务,再把"要等 IO 才有结果"的
    /// 部分(新终端/git/对话/验收次数)照 `adopt_project` 的老样子异步补上。
    ///
    /// 必须在 UI 线程上跑(`TerminalModel` 内部有 `Rc`,整个 `Workspace` 不
    /// `Send`)。
    /// `allowed_files`:若这份 `Workspace` 是在**替换**同一个项目的另一份
    /// `Workspace`(促成落地),必须把前身那个 `Arc` 原样接过来,理由见
    /// `Message::ProjectSlotLoaded` 分支里的注释。`None` = 没有前身,新开一份。
    pub(crate) fn from_restore(
        io: &ShellIo,
        restore: ProjectRestore,
        allowed_files: Option<Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>>>,
    ) -> Self {
        let ProjectRestore {
            project,
            recent_projects,
            sessions,
        } = restore;
        let project_id = project.id;
        let mut agent = AgentPanelState::new();
        let proxy = io.proxy.clone();
        agent.adopt_connections(sessions, &io.handle, move |message| {
            let _ = proxy.send_event(Message::Agent(project_id, message));
        });

        let files = files::WorkspaceState::new(FileTree::new(PathBuf::from(&project.path)));
        let repo_path = PathBuf::from(&project.path);
        let project_panel = project::WorkspaceState::new(
            crate::project_meta::load_description(&repo_path),
            project::links::load_or_discover(&repo_path),
        );

        let mut ws = Self {
            agent,
            project: Some(project),
            files,
            project_panel,
            ssh: ssh::state_for_project(
                &repo_path,
                project_id,
                ssh::trust::TrustStore::in_state_dir(),
            ),
            recent_projects,
            // 必须在 `restore_preview_state()` **之前**就位:那一步会把重开的
            // 预览文件写进白名单,写晚了就写到了一个没人看的 Arc 上。
            allowed_files: allowed_files.unwrap_or_else(|| {
                Arc::new(Mutex::new(dozer_panel_preview::assets::AllowedFiles::new()))
            }),
            ..Self::empty_for_project_placeholder()
        };
        // 预览面板共享同一份启动能力快照(见 `ShellIo::capabilities`)。
        ws.preview.capabilities = io.capabilities.clone();
        ws.project_preview.capabilities = io.capabilities.clone();
        // 与 ProjectOpened 同样异步补 git 分支/脏与对话列表（承诺"窗口起来
        // 后异步补"——此前只在用户主动打开项目时接线,启动恢复路径漏了,
        // 导致重开 app 后对话列表空白）。
        //
        // 没恢复出任何存活会话(比如上次退出前刚好关光了终端)时,默认新开一
        // 个根在项目目录的终端,不用用户手动点"+"。
        ws.ensure_project_terminal(io);
        // 认回上次退出前打开的预览文件 tab（重启后自动重开）。
        ws.restore_preview_state(io);
        // 启动就把"恢复出来的东西"（或 `None`）推一次:dozerd 可能比 GUI
        // 活得久,上次会话留下的缓存值不该在新会话里冒充当前上下文。
        ws.spawn_preview_context_push(io);
        ws.spawn_disk_usage(io, true);
        ws.spawn_conversations_refresh(io);
        browser::request_bookmarks_refresh(
            &ws.browser.requests,
            ws.project.as_ref().map(|p| p.id),
            &crate::host_adapters::services::services_for(&io.client).bookmark,
            &io.handle,
            {
                let proxy = io.proxy.clone();
                move |m| {
                    let _ = proxy.send_event(Message::Browser(m));
                }
            },
        );
        ws.start_git_subscription(io);
        ws
    }

    /// 启动一次磁盘占用统计。`force` 用于打开/激活/回合结束;工作区事件走
    /// 10s 最短间隔,避免构建产物连续写入时反复遍历目录。
    pub(crate) fn spawn_disk_usage(&mut self, io: &ShellIo, force: bool) {
        let now = std::time::Instant::now();
        if !disk_refresh_allowed(self.disk_refresh_at, self.disk_refresh_inflight, force, now) {
            return;
        }
        let Some(project) = &self.project else {
            return;
        };
        self.disk_refresh_at = Some(now);
        self.disk_refresh_inflight = true;
        spawn_disk_usage_refresh(project.id, PathBuf::from(&project.path), io);
    }

    /// 普通目录 ↔ Git 仓库的身份切换:`.git` 创建/删除后重新 discover,
    /// 停旧 watcher 并切到 runtime(或退回 plain watch)。
    pub(crate) fn reconcile_git_mode(&mut self, io: &ShellIo) {
        let Some(project) = &self.project else {
            return;
        };
        let is_repo = bytegit::Repo::discover_workdir(&PathBuf::from(&project.path)).is_ok();
        match (is_repo, self.git_token.is_some()) {
            (true, false) => {
                self.plain_watch = None;
                self.start_git_subscription(io);
            }
            (false, true) => {
                if let Some(token) = self.git_token.take() {
                    io.git_runtime.unsubscribe(&token);
                }
                self.plain_watch = None;
                self.start_git_subscription(io);
            }
            (false, false) if self.plain_watch.is_none() => {
                self.start_git_subscription(io);
            }
            _ => {}
        }
    }

    /// 订阅共享 `GitRuntime`。订阅是异步的(先解析工作区身份),结果经
    /// `GitSubscriptionReady` 落回本 `Workspace`;之后的监听/刷新都只认 token。
    pub(crate) fn start_git_subscription(&mut self, io: &ShellIo) {
        let Some(p) = &self.project else {
            return;
        };
        let project_id = p.id;
        let path = PathBuf::from(&p.path);
        self.git_subscription_request = self.git_subscription_request.wrapping_add(1);
        let request = self.git_subscription_request;
        let owner = self.git_owner;
        // 非 Git 目录没有工作区身份:仍要保留文件树/预览的实时刷新。
        if bytegit::Repo::discover_workdir(&path).is_err() {
            let proxy = io.proxy.clone();
            let options = bytegit::WatchOptions::new(std::time::Duration::from_millis(300))
                .ignore(bytegit::IgnoreRules::new(crate::project::HIDDEN));
            match bytegit::watch(&path, options, move |changes| {
                let _ = proxy.send_event(Message::PlainFsChanged(project_id, changes));
            }) {
                Ok(handle) => self.plain_watch = Some(handle),
                Err(err) => {
                    dozer_core::log_warn!(LOG, project_id, %err, "非 Git 目录监听启动失败")
                }
            }
            return;
        }
        let runtime = io.git_runtime.clone();
        let proxy = io.proxy.clone();
        io.handle.spawn(async move {
            match runtime.subscribe(project_id, path, true).await {
                Ok(token) => {
                    let _ = proxy.send_event(Message::GitSubscriptionReady(
                        project_id, owner, request, token,
                    ));
                }
                Err(err) => {
                    dozer_core::log_warn!(
                        LOG,
                        project_id,
                        %err,
                        "git runtime 订阅失败,降级为手动刷新"
                    );
                }
            }
        });
    }

    /// `WorkspaceSlot::Stub` 促成 `Loaded` 之前的占位内容:一个"什么都没有"
    /// 的空 `Workspace`(`project: None`,无 tab)。`App::view()` 按
    /// `ws.project.is_none()` 识别"这是占位,不是真的空项目"——正常促成过的
    /// `Workspace` 恒有 `project: Some(_)`,不会和这个占位混淆。
    ///
    /// 注意这**不是**旧的 `Workspace::with_daemon_error`:"daemon 连不上"是
    /// 整个程序共享的状态(`daemon_unavailable` 已随外壳字段搬到 `App`),对应
    /// `App::with_daemon_error`;这里表达的是完全不同的"这个项目的真实状态
    /// 还没加载完"。
    pub(crate) fn empty_for_project_placeholder() -> Self {
        Self {
            agent: AgentPanelState::new(),
            ssh_out_pending: HashMap::new(),
            ssh_tabs: Vec::new(),
            ssh_active: None,
            ssh_live: Default::default(),
            ssh_line_dirty: Default::default(),
            ssh_awaiting: Default::default(),
            ssh_runs: Default::default(),
            sftp_tabs: HashMap::new(),
            ssh_tab_overflow_anchor: None,
            preview: crate::preview::new_preview_pane(),
            project_preview: crate::preview::new_preview_pane(),
            preview_error: None,
            project_preview_error: None,
            preview_context_nonce: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            browser: browser::State::default(),
            agent_context: Default::default(),
            allowed_files: Arc::new(Mutex::new(dozer_panel_preview::assets::AllowedFiles::new())),
            conversations: conversations::WorkspaceState::default(),
            usage: usage::WorkspaceState::default(),
            codehealth: codehealth::WorkspaceState::default(),
            project: None,
            project_panel: project::WorkspaceState::default(),
            recent_projects: Vec::new(),
            git_token: None,
            git_owner: next_git_owner(),
            git_subscription_request: 0,
            agent_git_projection: Default::default(),
            plain_watch: None,
            disk_refresh_at: None,
            disk_refresh_inflight: false,
            preview_tab_overflow_anchor: None,
            project_preview_tab_overflow_anchor: None,
            files: files::WorkspaceState::default(),
            pending_editor_unfocus: false,
            todo: todo::WorkspaceState::default(),
            group_chat: crate::extensions::group_chat::WorkspaceState::default(),
            database: database::WorkspaceState::default(),
            ssh: ssh::WorkspaceState::default(),
            search: search::WorkspaceState::default(),
            loading: false,
        }
    }

    /// `Stub` → `Loaded` 促成的**同步**第一步:一份已经知道自己归属哪个项目
    /// 的"加载中"占位。会话/git/对话/验收计数都还没拉(那些要 IO,由随后的
    /// `Workspace::bootstrap` 异步补),但项目、文件树根、项目目标这些不需要
    /// 网络的部分立刻就位,界面在同一帧内就有东西可画。
    ///
    /// **这里必须填 `project: Some(_)`,不能图省事用
    /// `empty_for_project_placeholder()`**:促成是异步的,占位会在消息环里
    /// 存活若干毫秒并且可以是当前聚焦的 workspace;只要它 `project` 为 `None`,
    /// `spawn_new_tab` 的 `expect("Workspace 存在即已知归属项目")` 就重新变成
    /// 可达路径,用户在这段窗口里点一下终端 tab 栏的"＋"就会 panic 掉整个
    /// GUI。同步构造 + 恒有 `project` 是这条不变式的落地方式。
    pub(crate) fn loading_for_project(
        project: ProjectInfo,
        ssh_trust: ssh::trust::TrustStore,
    ) -> Self {
        let files = files::WorkspaceState::new(FileTree::new(PathBuf::from(&project.path)));
        let repo_path = std::path::Path::new(&project.path);
        let project_panel = project::WorkspaceState::new(
            crate::project_meta::load_description(repo_path),
            project::links::load_or_discover(repo_path),
        );
        let ssh = ssh::state_for_project(repo_path, project.id, ssh_trust);
        Self {
            project: Some(project),
            files,
            project_panel,
            ssh,
            loading: true,
            ..Self::empty_for_project_placeholder()
        }
    }

    /// 当前激活 tab 的选区文本（⌘C 复制用）。
    pub fn active_selection_text(&self) -> Option<String> {
        self.tabs
            .get(self.active)
            .and_then(|t| t.model.selection_text())
    }

    pub(crate) fn tab_by_id_mut(&mut self, tab_id: usize) -> Option<&mut SessionTab> {
        if let Some(tab) = self.agent.tabs.iter_mut().find(|t| t.tab_id == tab_id) {
            return Some(tab);
        }
        self.ssh_tabs.iter_mut().find(|t| t.tab_id == tab_id)
    }

    /// 把键盘/IME 字节直接写给当前激活 tab 对应的 daemon 会话。异步写
    /// 交给 tokio（`self.handle.spawn`），绝不在 UI 线程 `block_on`。
    pub(crate) fn send_input(&self, io: &ShellIo, bytes: Vec<u8>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let svc: StdArc<dyn SessionService> = StdArc::new(io.client.clone());
        dozer_panel_agent::tabs::send_to_tab(tab, &svc, &io.handle, bytes);
    }

    /// SSH 面板当前显示的 tab(`ssh_active` 指向的那个),可变引用。
    /// 镜像 `ws.tabs.get_mut(ws.active)` 的既有用法,用于"敲键盘/滚动
    /// 前先处理一下当前终端状态"(回底/清选区)这类场景。
    pub(crate) fn ssh_active_tab_mut(&mut self) -> Option<&mut SessionTab> {
        let (host_id, _kind) = self.ssh_active.as_ref()?;
        let host_id = host_id.clone();
        self.ssh_tabs
            .iter_mut()
            .find(|t| t.info.id.strip_prefix("ssh:") == Some(host_id.as_str()))
    }

    /// 把字节写进 SSH 面板当前显示的 tab。镜像 `send_input`,操作对象
    /// 换成 `ssh_tabs`/`ssh_active`。
    pub(crate) fn ssh_send_input(&mut self, io: &ShellIo, bytes: Vec<u8>) {
        let _ = io; // ssh_tabs 里只会是 TabBackend::Custom,不需要 io.client/handle,
        // 保留参数是为了和 send_input 签名对齐、调用方不用分叉判断
        let Some((host_id, _kind)) = self.ssh_active.clone() else {
            return;
        };
        if !self.ssh_accept_input(&host_id, &bytes, std::time::Instant::now()) {
            return;
        }
        let Some(tab) = self
            .ssh_tabs
            .iter()
            .find(|t| t.info.id.strip_prefix("ssh:") == Some(host_id.as_str()))
        else {
            return;
        };
        let svc: StdArc<dyn SessionService> = StdArc::new(io.client.clone());
        dozer_panel_agent::tabs::send_to_tab(tab, &svc, &io.handle, bytes);
    }

    /// 用户的按键/粘贴能不能进这台主机的终端;能的话顺便记账。agent 的命令在跑时
    /// 挡掉,免得误操作打断它(要中断先点"我来操作")。
    pub(crate) fn ssh_accept_input(&mut self, host_id: &str, bytes: &[u8], now: Instant) -> bool {
        match self.ssh_control_at(host_id, now) {
            SshControl::Locked => return false,
            // 命令已经结束、终端归用户了:这条命令以后不再锁。
            SshControl::Free => {
                if let Some(active) = self.ssh_runs.get_mut(host_id) {
                    active.released = true;
                }
            }
            SshControl::WaitingUser => {
                if let Some(active) = self.ssh_runs.get_mut(host_id) {
                    active.answering = !bytes.iter().any(|b| matches!(b, b'\r' | b'\n' | 0x03));
                }
            }
        }
        self.ssh_user_typed(host_id, bytes);
        true
    }

    /// 已经结束的命令记下来:之后后台任务再打印东西,不能把终端重新锁上。
    pub(crate) fn ssh_settle_runs(&mut self, now: Instant) {
        let done: Vec<String> = self
            .ssh_runs
            .iter()
            .filter(|(host, active)| {
                !active.released && self.ssh_control_at(host, now) == SshControl::Free
            })
            .map(|(host, _)| host.clone())
            .collect();
        for host in done {
            if let Some(active) = self.ssh_runs.get_mut(&host) {
                active.released = true;
            }
        }
    }

    /// 此刻这台主机的终端归谁。
    pub(crate) fn ssh_control_at(&self, host_id: &str, now: Instant) -> SshControl {
        let Some(active) = self.ssh_runs.get(host_id).filter(|a| !a.released) else {
            return SshControl::Free;
        };
        let Some(tab) = self
            .ssh_terminal_tab(host_id)
            .filter(|tab| tab.alive && tab.tab_id == active.tab_id)
        else {
            return SshControl::Free;
        };
        // 拿不到锁 = 有调用正在收集,命令还在进行。
        if active.run.try_lock().is_ok_and(|run| run.finished()) {
            return SshControl::Free;
        }
        let (before, after) = tab.model.cursor_line();
        if active.answering || ssh::agent::is_waiting_for_input(&before) {
            return SshControl::WaitingUser;
        }
        // 没人在收集时靠屏幕判断命令结束:回到提示符,且安静了一会儿。
        let back_at_prompt = !self.ssh_awaiting.contains(host_id)
            && ssh::agent::is_shell_prompt(&before, &after)
            && now.saturating_duration_since(active.last_output) >= PROMPT_SETTLE;
        if back_at_prompt {
            SshControl::Free
        } else {
            SshControl::Locked
        }
    }

    /// 有没有哪台主机的命令在等用户回答。
    pub(crate) fn ssh_awaits_user(&self) -> bool {
        let now = Instant::now();
        self.ssh_runs
            .keys()
            .any(|host| self.ssh_control_at(host, now) == SshControl::WaitingUser)
    }

    /// 有没有哪台主机的终端正锁着(要定时重看屏幕)。
    pub(crate) fn ssh_any_locked(&self) -> bool {
        let now = Instant::now();
        self.ssh_runs
            .keys()
            .any(|host| self.ssh_control_at(host, now) == SshControl::Locked)
    }

    /// 红条"我来操作":解锁;agent 那边按用户接手处理,停止收集输出。
    pub(crate) fn ssh_take_control(&mut self, host_id: &str) {
        if let Some(active) = self.ssh_runs.get_mut(host_id) {
            active.released = true;
            active
                .events
                .send(ssh::agent::RunEvent::UserInput { submits: false });
        }
    }

    /// 这台主机终端上方的红条。
    pub(crate) fn ssh_alert(
        &self,
        host_id: &str,
        locale: &str,
    ) -> Option<crate::panel_alert::PanelAlert> {
        let tr = |key: &str, fallback: &str| crate::i18n::host_text(key, fallback, locale);
        let (title, buttons) = match self.ssh_control_at(host_id, Instant::now()) {
            SshControl::Free => return None,
            SshControl::Locked => (
                tr("ssh.alert.locked", "An agent is using this terminal"),
                self.project
                    .as_ref()
                    .map(|p| crate::panel_alert::AlertButton {
                        label: tr("ssh.alert.take_control", "Let me operate"),
                        emphasis: true,
                        on_press: crate::app::Message::SshTakeControl(p.id, host_id.to_string()),
                    })
                    .into_iter()
                    .collect(),
            ),
            SshControl::WaitingUser => (
                tr("ssh.alert.waiting", "The command is waiting for your input"),
                Vec::new(),
            ),
        };
        Some(crate::panel_alert::PanelAlert {
            key: crate::panel_alert::AlertKey::SshRun,
            title,
            source: None,
            fields: Vec::new(),
            detail: None,
            waiting: 0,
            buttons,
        })
    }

    /// 用户往这台主机的终端里发了字节(按键或粘贴;终端自动应答不走这里)。
    pub(crate) fn ssh_user_typed(&mut self, host_id: &str, bytes: &[u8]) {
        let dirty = self.ssh_line_dirty.entry(host_id.to_string()).or_default();
        *dirty = ssh::agent::line_dirty_after(*dirty, bytes);
        if matches!(bytes.last(), Some(b'\r' | b'\n' | 0x03)) {
            self.ssh_awaiting.insert(host_id.to_string());
        }
        if let Some(run) = self.ssh_runs.get(host_id) {
            let submits = matches!(bytes.last(), Some(b'\r' | b'\n' | 0x03));
            run.events.send(ssh::agent::RunEvent::UserInput { submits });
        }
    }

    fn ssh_terminal_tab(&self, host_id: &str) -> Option<&SessionTab> {
        self.ssh_tabs
            .iter()
            .find(|t| t.info.id.strip_prefix("ssh:") == Some(host_id))
    }

    /// 这台主机当前的终端页签实例号(主机配置须与建连时一致)。
    /// 这台主机的文件传输页签开着且连接可用。
    pub(crate) fn sftp_tab_connected(&self, host_id: &str) -> bool {
        self.sftp_tabs
            .get(host_id)
            .is_some_and(|tab| tab.connected())
    }

    pub(crate) fn ssh_terminal_instance(&self, host_id: &str) -> Option<u64> {
        let host = self.ssh.hosts().iter().find(|h| h.id == host_id)?;
        self.ssh_live
            .terminal_instance(host_id, &ssh::trust::host_fingerprint(host))
    }

    /// 终端光标所在行,给确认框看。
    pub(crate) fn ssh_prompt_line(&self, host_id: &str) -> Option<String> {
        let (before, after) = self.ssh_terminal_tab(host_id)?.model.cursor_line();
        Some(format!("{before}{after}"))
    }

    /// 同一个终端页签上有没有还没结束的 agent 命令。
    pub(crate) fn ssh_agent_run_in_flight(&self, host_id: &str, current: Option<u64>) -> bool {
        self.ssh_runs.get(host_id).is_some_and(|active| {
            Some(active.instance) == current
                && active.run.try_lock().map_or(true, |run| !run.finished())
        })
    }

    /// 此刻能不能往这台主机的终端里敲命令(门禁和真正敲之前用同一套判定)。
    pub(crate) fn ssh_may_type(&self, host_id: &str) -> Result<(), String> {
        let tab = self
            .ssh_terminal_tab(host_id)
            .ok_or_else(|| ssh::agent::NOT_CONNECTED.to_string())?;
        ssh::agent::may_type(&ssh::agent::TypeCheck {
            alive: tab.alive,
            alt: tab.model.alt_screen(),
            dirty: self.ssh_line_dirty.get(host_id).copied().unwrap_or(false),
            screen: tab.model.cursor_line(),
            awaited: self
                .ssh_runs
                .get(host_id)
                .is_some_and(|active| active.run.try_lock().is_err()),
            pending: self.ssh_awaiting.contains(host_id),
        })
    }

    /// 把 agent 的命令敲进用户的终端;`instance` 来自 [`Self::ssh_terminal_instance`]。检查与写入在这一个调用里完成,中间不处理用户
    /// 输入;返回的守卫在收集完之前一直占着这个终端。
    pub(crate) fn ssh_agent_type(
        &mut self,
        host_id: &str,
        instance: Option<u64>,
        approved_prompt: Option<&str>,
        command: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<ssh::agent::TerminalRun>, String> {
        let not_connected = || ssh::agent::NOT_CONNECTED.to_string();
        let instance = instance.ok_or_else(not_connected)?;
        let tab = self.ssh_terminal_tab(host_id).ok_or_else(not_connected)?;
        if approved_prompt
            .is_some_and(|line| self.ssh_prompt_line(host_id).as_deref() != Some(line))
        {
            return Err(
                "[terminal_busy] 终端的提示符在等待审批期间变了(可能换了目录或身份),请重新调用"
                    .to_string(),
            );
        }
        let tab_id = tab.tab_id;
        self.ssh_may_type(host_id)?;
        let (events, run) = ssh::agent::run_channel();
        let run = StdArc::new(tokio::sync::Mutex::new(run));
        let guard = run.clone().try_lock_owned().map_err(|_| not_connected())?;
        let tab = self
            .ssh_tabs
            .iter_mut()
            .find(|t| t.info.id.strip_prefix("ssh:") == Some(host_id))
            .ok_or_else(not_connected)?;
        tab.model.scroll_to_bottom();
        tab.model.selection_clear();
        let TabBackend::Custom(out) = &tab.backend else {
            return Err(not_connected());
        };
        out.send(SshOut::Data(format!("{command}\r").into_bytes()))
            .map_err(|_| not_connected())?;
        self.ssh_awaiting.insert(host_id.to_string());
        self.ssh_runs.insert(
            host_id.to_string(),
            ssh::agent::ActiveRun {
                events,
                tab_id,
                run,
                instance,
                released: false,
                answering: false,
                last_output: std::time::Instant::now(),
            },
        );
        Ok(guard)
    }

    /// 继续等上一条命令;不发送任何字节。
    pub(crate) fn ssh_agent_wait(
        &self,
        host_id: &str,
        current: Option<u64>,
    ) -> Result<tokio::sync::OwnedMutexGuard<ssh::agent::TerminalRun>, String> {
        let active = self
            .ssh_runs
            .get(host_id)
            .filter(|active| Some(active.instance) == current)
            .ok_or("[no_command] 这台主机上没有在进行的 agent 命令,先用 ssh_exec")?;
        let guard = active
            .run
            .clone()
            .try_lock_owned()
            .map_err(|_| "[terminal_busy] 已经有一个调用在等这条命令")?;
        Ok(guard)
    }

    /// 终端页签收到输出(已喂进终端模型之后)。
    pub(crate) fn ssh_terminal_output(&mut self, tab_id: usize, bytes: &[u8]) {
        let Some(tab) = self.ssh_tabs.iter().find(|t| t.tab_id == tab_id) else {
            return;
        };
        let Some(host_id) = tab.info.id.strip_prefix("ssh:").map(str::to_string) else {
            return;
        };
        let host_id = host_id.as_str();
        self.ssh_awaiting.remove(host_id);
        let (before, after) = tab.model.cursor_line();
        let Some(active) = self
            .ssh_runs
            .get_mut(host_id)
            .filter(|active| active.tab_id == tab_id)
        else {
            return;
        };
        active.last_output = Instant::now();
        active.events.send(ssh::agent::RunEvent::Output {
            bytes: bytes.to_vec(),
            screen: ssh::agent::Screen {
                before,
                after,
                alt: tab.model.alt_screen(),
            },
        });
    }

    /// 页签新开或关掉:之前的行状态与在途命令都作废。
    pub(crate) fn ssh_forget_terminal(&mut self, host_id: &str) {
        self.ssh_line_dirty.remove(host_id);
        self.ssh_awaiting.remove(host_id);
        self.ssh_runs.remove(host_id);
    }

    /// 加载(或刷新)当前项目的会话列表(联查总结，标题+摘要预览)
    /// → `Conversations(SessionsRefreshed)`(spec 2026-08-27，取代
    /// `spawn_all_turn_groups_refresh`)。2026-09-15 起实现搬到
    /// `extensions::conversations::spawn_refresh`,这里只做薄封装。
    pub(crate) fn spawn_conversations_refresh(&self, io: &ShellIo) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let project_id = project.id;
        let cwd = PathBuf::from(&project.path);
        let proxy = io.proxy.clone();
        let emit = move |m| {
            let _ = proxy.send_event(Message::Conversations(m));
        };
        conversations::spawn_refresh(
            &self.conversations.requests,
            project_id,
            cwd,
            crate::host_adapters::services::services_for(&io.client).conversation,
            &io.handle,
            emit,
        );
    }

    /// 点"扫描"按钮：本地跑 `dozer_codehealth::scan_project`（CPU/IO 密集，
    /// `spawn_blocking`），成功后落盘 dozerd 并回灌 UI。
    pub(crate) fn spawn_codehealth_scan(&self, io: &ShellIo) {
        let Some(p) = &self.project else {
            return;
        };
        let project_id = p.id;
        let project_path = PathBuf::from(&p.path);
        let proxy = io.proxy.clone();
        let emit = move |m| {
            let _ = proxy.send_event(Message::CodeHealth(m));
        };
        codehealth::spawn_scan(
            &self.codehealth.requests,
            project_id,
            project_path,
            crate::host_adapters::services::services_for(&io.client).codehealth,
            &io.handle,
            emit,
        );
    }

    /// 本 `Workspace` 归属的项目 id。所有"发起时已知项目、结果晚些才回来"的
    /// 异步任务都要带上它,让 [`App::with_project`] 能投回原主(见
    /// [`ProjectId`])。`None` 只可能出现在 `ProjectOpened` 单条消息内部那个
    /// 用完即改写的空壳上,那里不发起任何异步任务。
    pub(crate) fn project_id(&self) -> Option<ProjectId> {
        self.project.as_ref().map(|p| p.id)
    }

    /// 项目切换清理：关掉所有终端 tab（=结束会话，同 CloseTab 语义）与
    /// 所有预览 tab，给新项目一个干净起点。webview 池由
    /// main.rs 的 sync_previews 依据空的期望清单自动销毁。
    pub(crate) fn close_all_tabs_for_switch(&mut self, io: &ShellIo) {
        while !self.tabs.is_empty() {
            self.close_tab(io, 0);
        }
        self.preview.clear_all();
        self.preview_error = None;
    }

    /// 按项目目录重载"数据在磁盘上"的面板状态(项目面板、SSH 主机)。`adopt_project`
    /// 同步执行;就地复用的 `Workspace` 也靠它丢掉上一个项目的主机,不串项目。
    pub(crate) fn reset_disk_backed_panels(
        &mut self,
        repo_path: &std::path::Path,
        project_id: i64,
        ssh_trust: ssh::trust::TrustStore,
    ) {
        self.project_panel = project::WorkspaceState::new(
            crate::project_meta::load_description(repo_path),
            project::links::load_or_discover(repo_path),
        );
        self.ssh = ssh::state_for_project(repo_path, project_id, ssh_trust);
    }

    /// 让这份 `Workspace` 认领一个项目:项目相关的字段整体换成该项目的,
    /// 再把"要等 IO 才有结果"的部分(终端/git/对话)异步补上。
    ///
    /// 两个调用方共用:`ProjectOpened`(把当前页签就地改写成另一个项目,
    /// 调用前已 `close_all_tabs_for_switch` 清场)与
    /// `ProjectTabOpened`(在一个全新的空 `Workspace` 上认领,新增页签)。
    ///
    /// 注意这里**不做**"attach 该项目在 daemon 上已存在的存活会话"——那是
    /// `Workspace::bootstrap` 的异步活儿,归 Task 7 的 `ensure_loaded` 促成
    /// 逻辑;本函数与既有 `ProjectOpened` 落地路径行为完全一致(直接开一个
    /// 新终端)。
    pub(crate) fn adopt_project(&mut self, io: &ShellIo, project: ProjectInfo) {
        // 认领 = 这份 `Workspace` 从此有真正的内容,不再是促成期占位:必须
        // 清掉 `loading`,否则(1)`spawn_new_tab` 会继续拒绝建会话,(2)一个
        // 迟到的 `ProjectSlotLoaded` 会把刚认领好的内容当成占位覆盖掉。
        self.loading = false;
        self.files
            .reset_for_project(FileTree::new(PathBuf::from(&project.path)));
        // 复用中的 `Workspace`(就地改写成另一个项目)必须先退订上一个项目,
        // 否则旧 token 的结果/监听会挂在一个已经不对应这份 `Workspace` 的 id 上。
        if let Some(old) = self.git_token.take() {
            io.git_runtime.unsubscribe(&old);
        }
        self.plain_watch = None;
        self.conversations = conversations::WorkspaceState::default();
        self.usage = usage::WorkspaceState::default();
        self.codehealth = codehealth::WorkspaceState::default();
        self.group_chat = crate::extensions::group_chat::WorkspaceState::default();
        self.reset_disk_backed_panels(
            std::path::Path::new(&project.path),
            project.id,
            ssh::trust::TrustStore::in_state_dir(),
        );
        self.project = Some(project);
        self.ensure_project_terminal(io);
        self.restore_preview_state(io);
        // 启动就把"恢复出来的东西"（或 `None`）推一次:dozerd 可能比 GUI
        // 活得久,上次会话留下的缓存值不该在新会话里冒充当前上下文。
        self.spawn_preview_context_push(io);
        self.spawn_disk_usage(io, true);
        self.spawn_conversations_refresh(io);
        browser::request_bookmarks_refresh(
            &self.browser.requests,
            self.project.as_ref().map(|p| p.id),
            &crate::host_adapters::services::services_for(&io.client).bookmark,
            &io.handle,
            {
                let proxy = io.proxy.clone();
                move |m| {
                    let _ = proxy.send_event(Message::Browser(m));
                }
            },
        );
        self.start_git_subscription(io);
    }

    /// tab 关闭 = 结束会话：中断转发任务（`rx` 随任务栈析构）并 kill
    /// daemon 侧会话——否则 bootstrap 会把它当存活会话再恢复出来
    /// （P1e 验收反馈）。死会话（已 exited）无需再 kill。
    pub(crate) fn close_tab(&mut self, io: &ShellIo, idx: usize) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let hooks: StdArc<dyn dozer_panel_agent::adapter::HookInstaller> =
            StdArc::new(crate::host_adapters::agent_panel::DozerHooks);
        let services = crate::host_adapters::services::services_for(&io.client);
        let ctx = dozer_panel_agent::update::UpdateCtx {
            project: &project,
            svc: &services.session,
            handle: &io.handle,
            cols: io.cols,
            rows: io.rows,
            caps: dozer_panel_agent::adapter::AgentCapabilities::all(),
            hooks: &hooks,
            track_exit_critical: &|task| io.track_exit_critical(task),
        };
        dozer_panel_agent::update::close_tab(&mut self.agent, &ctx, idx);
    }

    /// 关闭 SSH 面板某个 tab(镜像 `close_tab` 的中断转发任务/kill 逻辑,
    /// 按身份而不是下标寻址)。关的正好是当前显示的 tab 时,切到剩下
    /// tab 里的第一个,没有剩下的就清空 `ssh_active`。
    pub(crate) fn close_ssh_tab(&mut self, io: &ShellIo, host_id: &str, kind: ssh::SshTabKind) {
        let Some(idx) = self
            .ssh_tabs
            .iter()
            .position(|t| t.info.id.strip_prefix("ssh:") == Some(host_id))
        else {
            return;
        };
        let tab = self.ssh_tabs.remove(idx);
        tab.forwarder.abort();
        self.ssh_live.remove(host_id, kind);
        if kind == ssh::SshTabKind::Terminal {
            self.ssh_forget_terminal(host_id);
        }
        // SSH 后端不需要 kill——drop `out`(tx)后 spawn_ssh_tab 的泵循环
        // `rx_out.recv() => None` 分支自然退出,同 close_tab 现有对
        // TabBackend::Custom 的既有处理口径(见 close_tab_skips_daemon_
        // kill_for_ssh_backend 测试)。
        let _ = io;
        if self.ssh_active.as_ref().map(|(h, k)| (h.as_str(), *k)) == Some((host_id, kind)) {
            self.ssh_active = self.ssh_tabs.first().map(|t| {
                let h = t
                    .info
                    .id
                    .strip_prefix("ssh:")
                    .unwrap_or(&t.info.id)
                    .to_string();
                (h, ssh::SshTabKind::Terminal)
            });
        }
    }

    /// 这台主机有活着的终端页签就切过去并返回 `true`;断掉的页签丢弃,
    /// 返回 `false` 让调用方重新建连。
    pub(crate) fn reuse_ssh_terminal(&mut self, host_id: &str) -> bool {
        let is_host = |t: &SessionTab| t.info.id.strip_prefix("ssh:") == Some(host_id);
        let Some(idx) = self.ssh_tabs.iter().position(is_host) else {
            return false;
        };
        if self.ssh_tabs[idx].alive {
            self.select_ssh_tab(host_id.to_string(), ssh::SshTabKind::Terminal);
            return true;
        }
        self.ssh_tabs.remove(idx).forwarder.abort();
        self.ssh_live.remove(host_id, ssh::SshTabKind::Terminal);
        self.ssh_forget_terminal(host_id);
        if self
            .ssh_active
            .as_ref()
            .is_some_and(|(h, k)| h == host_id && *k == ssh::SshTabKind::Terminal)
        {
            self.ssh_active = None;
        }
        false
    }

    /// 切换 SSH 面板当前显示哪个 tab。目标 tab 不存在时 no-op(保持
    /// 原有 `ssh_active` 不变,不是清空——镜像其它"目标已消失"场景的
    /// 既有容错口径)。
    pub(crate) fn select_ssh_tab(&mut self, host_id: String, kind: ssh::SshTabKind) {
        let exists = match kind {
            ssh::SshTabKind::Terminal => self
                .ssh_tabs
                .iter()
                .any(|t| t.info.id.strip_prefix("ssh:") == Some(host_id.as_str())),
            ssh::SshTabKind::Sftp => self.sftp_tabs.contains_key(&host_id),
        };
        if exists {
            self.ssh_active = Some((host_id, kind));
        }
    }

    /// 把当前预览上下文(活动 tab 路径 + 光标/选区)防抖推给 `dozerd`。
    /// 无活动 tab、或活动 tab 无原生 `CodeEditor`(图片/webview 类)时推
    /// `None`。~250ms trailing-edge 防抖:连续快速触发(方向键连按)只有
    /// 最后一次真正发出 UDS 请求。
    ///
    /// 还有第三种"直接放弃、连 `None` 都不推"的情况:`self.project` 为
    /// `None` 的加载期占位 `Workspace`——那时候没有 `project_id` 可以寻址,
    /// 这次推送根本无处可去。占位很快会被真 `Workspace` 换掉,后者的
    /// `bootstrap` 里会补一次推送,所以这里静默返回不会留下空窗。
    pub(crate) fn spawn_preview_context_push(&mut self, io: &ShellIo) {
        self.enqueue_preview_context_push(io, 250);
    }

    /// 立即推送(不做 trailing-edge 防抖):tab 切换/失焦/关闭等"上下文确实
    /// 变了、且接下来可能长时间不再变"的时刻,不能等 250ms 防抖窗口。它仍走
    /// nonce 机制——立即那次自增 nonce 后,先前排队中的防抖任务会因 nonce 过期
    /// 而跳过,不会把旧值覆盖回来。
    pub(crate) fn flush_preview_context_push(&mut self, io: &ShellIo) {
        self.enqueue_preview_context_push(io, 0);
    }

    fn enqueue_preview_context_push(&mut self, io: &ShellIo, delay_ms: u64) {
        let Some(project) = &self.project else {
            return;
        };
        let project_id = project.id;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let context = dozer_panel_preview::build_preview_context(&self.preview, now_ms);

        let nonce = self
            .preview_context_nonce
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let flag = self.preview_context_nonce.clone();
        let client = io.client.clone();
        io.handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            if flag.load(std::sync::atomic::Ordering::SeqCst) != nonce {
                return; // 被更晚的一次变化取代
            }
            if let Err(e) = client.update_preview_context(project_id, context).await {
                dozer_core::log_warn!(LOG, "推送预览上下文失败: {e}");
            }
        });
    }

    /// 保证"项目打开时至少有一个终端 tab"这条不变式:启动恢复、关闭最后
    /// 一个 tab、切换/打开项目后都要检查一次。
    /// `self.project.is_some()` 这道闸门现在纯属**防御**:P2a 之后
    /// `Workspace` 恒有归属项目(会话必须归属项目,见 `spawn_new_tab` 的
    /// `expect` 与 `Client::create` 的 `project_id`),`None` 只可能出现在
    /// `Stub` 促成之前的占位 `Workspace` 上——那种状态下不该替用户建会话,
    /// 占位里建出来的 tab 在真正促成时会被整体丢弃。旧注释说的"无项目时
    /// `spawn_new_tab` 落回 $HOME"已随会话必须归属项目一起删除,不再是
    /// 当前行为。
    pub(crate) fn ensure_project_terminal(&mut self, io: &ShellIo) {
        if self.project.is_some() && self.tabs.is_empty() {
            self.spawn_new_tab(io, PickerLaunch::Agent(None), None);
        }
    }

    pub(crate) fn spawn_new_tab(
        &mut self,
        io: &ShellIo,
        launch: PickerLaunch,
        follow_up: Option<String>,
    ) -> Option<usize> {
        // 促成中的"加载中"占位不建会话(见 `loading` 字段)。
        if self.loading {
            return None;
        }
        let project = self.project.clone()?;
        let project_id = project.id;
        let hooks: StdArc<dyn dozer_panel_agent::adapter::HookInstaller> =
            StdArc::new(crate::host_adapters::agent_panel::DozerHooks);
        let services = crate::host_adapters::services::services_for(&io.client);
        let ctx = dozer_panel_agent::update::UpdateCtx {
            project: &project,
            svc: &services.session,
            handle: &io.handle,
            cols: io.cols,
            rows: io.rows,
            caps: dozer_panel_agent::adapter::AgentCapabilities::all(),
            hooks: &hooks,
            track_exit_critical: &|task| io.track_exit_critical(task),
        };
        let proxy = io.proxy.clone();
        let emit = move |m| {
            let _ = proxy.send_event(Message::Agent(project_id, m));
        };
        dozer_panel_agent::update::spawn_new_tab(&mut self.agent, &ctx, emit, launch, follow_up)
    }

    /// SSH 版 `spawn_new_tab`:握手 + host key 校验 + 认证 + 开 channel +
    /// request_pty/request_shell,成功后进入读写泵循环。10 秒超时罩住
    /// "握手到 channel 就绪"这一段(同阶段 1 `test_connection` 的超时
    /// 口径,泵循环本身不设超时——那是长连接,超时语义不适用)。
    pub(crate) fn spawn_ssh_tab(&mut self, io: &ShellIo, host_id: String, cols: u16, rows: u16) {
        if self.loading {
            return; // 同 spawn_new_tab:促成中的占位不建会话
        }
        let Some(host) = self.ssh.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let project_id = project.id;
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        // 同一主机只开一个终端页签:握手还没完成时的第二次点击不再开一个。
        if self.ssh_live.opening(&host_id, ssh::SshTabKind::Terminal) {
            return;
        }
        self.ssh_forget_terminal(&host_id);

        let password = ssh::keyring_password(project_id, &host_id);
        let (tx_out, mut rx_out) = mpsc::unbounded_channel::<SshOut>();
        let proxy = io.proxy.clone();
        let live = self.ssh_live.open(
            &host_id,
            ssh::SshTabKind::Terminal,
            ssh::trust::host_fingerprint(&host),
        );

        let jh = io.handle.spawn(async move {
            let handshake_result = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                ssh::handshake(&host, password),
            )
            .await;
            let handle = match handshake_result {
                Ok(Ok(h)) => h,
                Ok(Err(ssh::SshError::UnknownHostKey { fingerprint, key_bytes })) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::UnknownKeyDetected(
                        project_id,
                        host_id.clone(),
                        fingerprint.clone(),
                        ssh::UnknownKey {
host: host.host.clone(),
port: host.port,
key: key_bytes,
},
                    )));
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                        project_id,
                        host_id,
                        tab_id,
                        ssh::terminal_error_unknown_host(&fingerprint),
                    )));
                    return;
                }
                Ok(Err(ssh::SshError::KeyChanged { fingerprint })) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::KeyChanged(
                        project_id,
                        host_id.clone(),
                        fingerprint.clone(),
                    )));
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                        project_id,
                        host_id,
                        tab_id,
                        ssh::terminal_error_key_changed(&fingerprint),
                    )));
                    return;
                }
                Ok(Err(e)) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                        project_id,
                        host_id,
                        tab_id,
                        ssh::ssh_error_localized(&e),
                    )));
                    return;
                }
                Err(_) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                        project_id,
                        host_id,
                        tab_id,
                        ssh::terminal_error_timeout(),
                    )));
                    return;
                }
            };
            let handle = StdArc::new(handle);
            // `handle` 必须留在作用域内到函数结尾(泵循环退出前),不能被
            // 提前丢弃——见设计文档"背景"末尾与本计划 Global Constraints。
            let channel = match handle.channel_open_session().await {
                Ok(c) => c,
                Err(e) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                        project_id,
                        host_id,
                        tab_id,
                        ssh::terminal_error_channel(e),
                    )));
                    return;
                }
            };
            let (mut read_half, write_half) = channel.split();
            if let Err(e) = write_half
                .request_pty(true, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
                .await
            {
                let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                    project_id,
                    host_id,
                    tab_id,
                    ssh::terminal_error_channel(e),
                )));
                return;
            }
            if let Err(e) = write_half.request_shell(true).await {
                let _ = proxy.send_event(Message::Ssh(ssh::Message::TerminalConnectFailed(
                    project_id,
                    host_id,
                    tab_id,
                    ssh::terminal_error_channel(e),
                )));
                return;
            }

            let info = ssh::synth_session_info(&host, project_id);
            if proxy
                .send_event(Message::TabAttached(
                    project_id,
                    tab_id,
                    info,
                    Vec::new(),
                    None,
                ))
                .is_err()
            {
                return;
            }
            // shell 就绪、页签已交给界面,这条连接才可借用。
            live.connected(&handle);

            // 主机已登录:在同一个连接上开一个临时 session channel 采集
            // 操作系统信息(`cat /etc/os-release`),结果经 `FetchOsResult`
            // 落到主机卡片名字后面。和下面的泵循环一起跑,慢命令不耽误终端
            // 收发;5 秒超时,采集失败只是"卡片不展示 OS 段"。
            let os_probe = async {
                let os = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    ssh::fetch_os_info(&handle),
                )
                .await
                .unwrap_or_else(|_| Err(ssh::os_probe_timeout()));
                let _ = proxy.send_event(Message::Ssh(ssh::Message::FetchOsResult(
                    project_id,
                    host_id.clone(),
                    os,
                )));
            };
            let mut os_probe = std::pin::pin!(os_probe);
            let mut probed = false;

            loop {
                tokio::select! {
                    () = &mut os_probe, if !probed => probed = true,
                    msg = read_half.wait() => match msg {
                        Some(russh::ChannelMsg::Data { data }) | Some(russh::ChannelMsg::ExtendedData { data, .. }) => {
                            if proxy
                                .send_event(Message::TermOutput(project_id, tab_id, data.to_vec()))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Some(russh::ChannelMsg::Eof) | Some(russh::ChannelMsg::Close) | None => {
                            let _ = proxy.send_event(Message::SessionExited(project_id, tab_id));
                            return;
                        }
                        Some(_) => continue,
                    },
                    out = rx_out.recv() => match out {
                        Some(SshOut::Data(bytes)) => {
                            if write_half.data_bytes(bytes).await.is_err() {
                                let _ = proxy.send_event(Message::SessionExited(project_id, tab_id));
                                return;
                            }
                        }
                        Some(SshOut::Resize { cols, rows }) => {
                            let _ = write_half.window_change(cols as u32, rows as u32, 0, 0).await;
                        }
                        None => return, // 所有 sender 已 drop(tab 关了/Workspace 没了)
                    },
                }
            }
        });

        self.pending.insert(tab_id, jh);
        self.ssh_out_pending.insert(tab_id, tx_out);
    }

    /// 打开一个 SFTP tab:建立独立 SSH 连接 + SFTP 子系统,起一个持有
    /// 连接、监听命令通道的异步任务(镜像 `spawn_ssh_tab` 的整体结构)。
    pub(crate) fn spawn_sftp_tab(&mut self, io: &ShellIo, host_id: String) {
        let Some(host) = self.ssh.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let project_id = project.id;
        let project_root = std::path::PathBuf::from(&project.path);
        let password = ssh::keyring_password(project_id, &host_id);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<ssh::sftp::SftpCmd>();
        let proxy = io.proxy.clone();
        let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(());
        let link_down = StdArc::new(std::sync::atomic::AtomicBool::new(false));
        let tab_link_down = link_down.clone();

        // 先在本地(同步)插入一个占位 tab 状态,连接结果异步回填——
        // 这样"点文件传输图标"能立刻看到一个 tab 出现(带 loading 态),
        // 不用等 10 秒握手超时才有任何 UI 反馈。
        self.sftp_tabs.insert(
            host_id.clone(),
            // 占位 root 传空字符串:握手前不知道远程用户的真实 home 路径,
            // 真实路径要等 `canonicalize(".")` 解析出来才通过 `Connected`
            // 回填(`ssh::sftp::RemoteTree::set_root`)。
            ssh::sftp::SftpTabState::new(host_id.clone(), project_root, String::new()),
        );

        let host_id_for_task = host_id.clone();
        let live = self.ssh_live.open(
            &host_id,
            ssh::SshTabKind::Sftp,
            ssh::trust::host_fingerprint(&host),
        );
        io.handle.spawn(async move {
            let handshake_result = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                ssh::sftp::open_sftp_session(&host, password),
            )
            .await;
            let (handle, sftp) = match handshake_result {
                Ok(Ok(pair)) => pair,
                Ok(Err(e)) => {
                    // host key 的问题同时记到主机卡片上,那里能看指纹、点信任。
                    let card = match &e {
                        ssh::SshError::UnknownHostKey {
                            fingerprint,
                            key_bytes,
                        } => Some(ssh::Message::UnknownKeyDetected(
                            project_id,
                            host_id_for_task.clone(),
                            fingerprint.clone(),
                            ssh::UnknownKey {
                                host: host.host.clone(),
                                port: host.port,
                                key: key_bytes.clone(),
                            },
                        )),
                        ssh::SshError::KeyChanged { fingerprint } => {
                            Some(ssh::Message::KeyChanged(
                                project_id,
                                host_id_for_task.clone(),
                                fingerprint.clone(),
                            ))
                        }
                        _ => None,
                    };
                    if let Some(card) = card {
                        let _ = proxy.send_event(Message::Ssh(card));
                    }
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                        project_id,
                        ssh::sftp::Message::Connected(
                            host_id_for_task,
                            Err(ssh::sftp_connect_failed(&e)),
                        ),
                    )));
                    return;
                }
                Err(_) => {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                        project_id,
                        ssh::sftp::Message::Connected(
                            host_id_for_task,
                            Err(ssh::terminal_error_timeout()),
                        ),
                    )));
                    return;
                }
            };
            // `"~"` 是 shell 语义,SFTP 协议的 `opendir`/`realpath` 不做
            // tilde 展开——之前直接拿字面 `"~"` 当 root 发 readdir,服务端
            // 当成真实文件名去找,几乎总是 "No such file",导致远程文件树
            // 读不出来。改用 `canonicalize(".")`(SFTP REALPATH 请求)问
            // 服务端要真实的 home 绝对路径。
            let root_result = sftp
                .canonicalize(".")
                .await
                .map_err(|e| ssh::sftp_connect_failed(&e));
            let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                project_id,
                ssh::sftp::Message::Connected(host_id_for_task.clone(), root_result),
            )));
            // `handle` 必须留在这个任务作用域内到循环结束——同阶段 2
            // 终端连接的既有约束,理由一样(不能提前析构掉 SSH 连接本身)。
            let handle = StdArc::new(handle);
            live.connected(&handle);
            // 这个循环平时不读连接,断了也不知道:另盯一眼,断开就撤掉登记,
            // 叫停正在借用它的 agent 操作。
            let serve = async {
                while let Some(cmd) = cmd_rx.recv().await {
                    match cmd {
                        ssh::sftp::SftpCmd::ReadDir(dir) => {
                            let result = sftp
                                .read_dir(dir.clone())
                                .await
                                .map(|read_dir| {
                                    read_dir
                                        .map(|e| ssh::sftp::RemoteEntry {
                                            path: e.path(),
                                            name: e.file_name(),
                                            is_dir: e.file_type().is_dir(),
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .map_err(|e| e.to_string());
                            let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                                project_id,
                                ssh::sftp::Message::RemoteDirLoaded(
                                    host_id_for_task.clone(),
                                    dir,
                                    result,
                                ),
                            )));
                        }
                        ssh::sftp::SftpCmd::Transfer {
                            transfer,
                            overwrite,
                        } => {
                            let result = ssh::sftp::run_transfer(
                                &handle,
                                &sftp,
                                &transfer,
                                overwrite,
                                &mut cancel_rx,
                            )
                            .await;
                            let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                                project_id,
                                ssh::sftp::Message::TransferResult(
                                    host_id_for_task.clone(),
                                    transfer,
                                    result,
                                ),
                            )));
                        }
                    }
                }
            };
            tokio::select! {
                _ = serve => {}
                _ = ssh::live::release_when_closed(&*handle, live, || {
                    link_down.store(true, std::sync::atomic::Ordering::Relaxed)
                }) => {}
            }
            // cmd_tx 全部 drop(tab 被关闭)→ 循环退出 → handle/sftp 析构 →
            // 连接关闭。
        });

        if let Some(state) = self.sftp_tabs.get_mut(&host_id) {
            state.cmd_tx = Some(cmd_tx);
            state.cancel = Some(cancel_tx);
            state.link_down = tab_link_down;
        }
    }

    /// 只取 `cols`/`rows`(不取整个 `&ShellIo`)——`EventLoopProxy` 在单测
    /// 里没法脱离真实 winit 事件循环构造,签名只留函数体实际用到的两个
    /// `u16`,让 SSH-vs-daemon 的分流逻辑能被直接单测(镜像 `resize_one`
    /// 同样为了可测性收窄参数的既有先例)。`term_tab_bar_avail_px` 同理是
    /// `App::terminal_tab_bar_avail_px()` 的算好值而不是整个 `&App`——调用方
    /// (`Message::TabAttached` 分支)在借用 `ws` 之前算好传进来。参数超过 7
    /// 个后改收 [`TabAttachedArgs`](按 CLAUDE.md 关键裁决,不无脑加
    /// `#[allow(clippy::too_many_arguments)]`)——`cols`/`rows` 相邻同型,
    /// 位置传参顺序传错编译器发现不了,具名字段能防这个。
    pub(crate) fn on_tab_attached(&mut self, args: TabAttachedArgs) {
        let TabAttachedArgs {
            cols,
            rows,
            tab_id,
            info,
            snapshot,
            picked_agent,
        } = args;
        let Some(forwarder) = self.pending.remove(&tab_id) else {
            return;
        };
        let mut model = TerminalModel::new(cols, rows);
        model.set_answer_dynamic_color(should_answer_dynamic_color(picked_agent, info.agent));
        let _ = model.feed(&snapshot);
        let ssh_backend = self.ssh_out_pending.remove(&tab_id);
        let is_ssh = ssh_backend.is_some();
        let agent = attached_agent(picked_agent, info.agent);
        let mut tab = SessionTab {
            agent_state: info.agent_state,
            agent,
            transcript_path: info.transcript_path.clone(),
            info,
            model,
            alive: true,
            tab_id,
            forwarder,
            osc: OscScanner::new(),
            cwd: None,
            last_exit: None,
            command_phase: Default::default(),
            llm_model: None,
            permission_mode: None,
            last_activity: None,
            workspace_override: None,
            backend: match ssh_backend {
                Some(out) => TabBackend::Custom(out),
                None => TabBackend::Daemon,
            },
        };
        tab.ingest_osc(&snapshot);
        if is_ssh {
            // synth_session_info 把 id 编成 "ssh:{host_id}"(ssh.rs:157),
            // 反解出 host_id 作为 ssh_tabs 里这个 tab 的身份。
            let host_id = tab
                .info
                .id
                .strip_prefix("ssh:")
                .unwrap_or(&tab.info.id)
                .to_string();
            self.ssh_tabs.push(tab);
            self.ssh_active = Some((host_id, ssh::SshTabKind::Terminal));
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
        }
    }

    /// 终端 pane 尺寸变化:换算出的新网格套用到本项目的所有 tab,并把新
    /// 尺寸同步给远端侧存活的会话。
    ///
    /// 共享终端与 SSH 面板内嵌终端是两个独立 pane,几何不同,故各自带一
    /// 份网格:`cols/rows` 配共享 tab(`self.tabs`),`ssh_cols/ssh_rows` 配
    /// SSH tab(`self.ssh_tabs`)——SSH 终端必须按左面板区自己的宽度换算,
    /// 否则沿用共享终端的列数,字符折行对不上宿主面板。
    ///
    /// "网格真的变了吗"这道闸门在调用方 `App::update` 的 `PaneResized`
    /// 分支上——这里是外壳态运算结果的落地,不做二次比对。
    pub(crate) fn resize_all(
        &mut self,
        io: &ShellIo,
        cols: u16,
        rows: u16,
        ssh_cols: u16,
        ssh_rows: u16,
    ) {
        let client = io.client.clone();
        let handle = io.handle.clone();
        for tab in &mut self.tabs {
            Self::resize_one(tab, &client, &handle, cols, rows);
        }
        for tab in &mut self.ssh_tabs {
            Self::resize_one(tab, &client, &handle, ssh_cols, ssh_rows);
        }
    }

    /// 单个 tab 的尺寸同步:本地改模型 + 远端 resize。被 `resize_all` 对
    /// `tabs`/`ssh_tabs` 各调一遍(两个字段分开遍历避免"同时可变借用
    /// self 两个字段"的借用冲突)。
    pub(crate) fn resize_one(
        tab: &mut SessionTab,
        client: &Client,
        handle: &tokio::runtime::Handle,
        cols: u16,
        rows: u16,
    ) {
        let svc: StdArc<dyn SessionService> = StdArc::new(client.clone());
        dozer_panel_agent::tabs::resize_tab(tab, &svc, handle, cols, rows);
    }

    /// 浏览器地址栏是否持有 iced 真实焦点(main.rs 据此路由键盘:真 →
    /// 标准 iced 管线,假 → keymap → PTY)。预览面板已不再有地址栏,只需查
    /// `self.browser`。
    pub fn browser_addr_focused(&self) -> bool {
        self.browser.addr_focused()
    }

    /// `kind` 是 `is_in_content_column` 命中的面板(`Files` 或
    /// `Project`)。此前硬编码只查 `self.preview`(Files)——`Project`
    /// 面板的预览 webview 点击后一直拿不到键盘焦点(⌘C 复制不了),
    /// 这是这次 Stage 4b 才第一次让它变得可测、可发现的一个独立预存
    /// bug,不是拖拽换栏引入的新问题。`Project` 分支的 id 要加
    /// `PROJECT_PREVIEW_ID_OFFSET`,因为 `webviews` 共享池里它的 key
    /// 已经加了这个偏移(见 `preview_desired`)。
    pub fn active_preview_webview_id(&self, kind: PanelKind) -> Option<usize> {
        match kind {
            PanelKind::Project => self
                .project_preview
                .active_webview_id()
                .map(|id| id + PROJECT_PREVIEW_ID_OFFSET),
            _ => self.preview.active_webview_id(),
        }
    }

    /// 当前哪个预览面板有活跃 webview。`Files`/`Project` 各自带独立的
    /// `PreviewPane`,`active_preview_webview_id` 是按 `kind` 定向查询的;
    /// 这里在**不携带面板信息**的汇聚信号(如 `WebViewFocused`)需要反推
    /// "刚聚焦的是哪个池"时用:两个面板都有 webview 时按顺序返回
    /// `Files`(左栏预览通常是文件,优先级高),都没有返回 `None`。
    pub fn active_preview_panel_kind(&self) -> Option<PanelKind> {
        if self.preview.active_webview_id().is_some() {
            Some(PanelKind::Files)
        } else if self.project_preview.active_webview_id().is_some() {
            Some(PanelKind::Project)
        } else {
            None
        }
    }

    /// `kind` 对应的预览窗格:`Project` 是 Project 面板自己的预览列,其余(含 `Files`)都是 Files
    /// 面板的预览列。**所有"按面板选预览窗格"的地方都走这两个访问器**,不要再手写
    /// `if kind == PanelKind::Project { &self.project_preview } else { &self.preview }`。
    ///
    /// 注意:访问器借走整个 `Workspace`;同一作用域里还要并存地借用 `ws` 的其它字段(如
    /// `ws.project`、`ws.*_preview_error`)时,保持按字段的写法,别硬套访问器。
    pub(crate) fn preview_pane(&self, kind: PanelKind) -> &PreviewPane {
        match kind {
            PanelKind::Project => &self.project_preview,
            _ => &self.preview,
        }
    }

    pub(crate) fn preview_pane_mut(&mut self, kind: PanelKind) -> &mut PreviewPane {
        match kind {
            PanelKind::Project => &mut self.project_preview,
            _ => &mut self.preview,
        }
    }

    /// `kind` 是当前 `FocusIntent::Preview` 携带的面板(`Files` 或
    /// `Project`)——当前激活预览 tab 是否走原生渲染(有 `editor`)。
    /// main.rs 键盘路由用:原生预览 tab 需要在按键分发链里提前放行,让键盘
    /// 事件走 iced 正常管线直达 `CodeEditor`,不落进终端/⌘ 快捷键那些手工
    /// 转发分支。此前硬编码只查
    /// `self.preview`(Files)——`Project` 预览面板里打开的原生编辑器 tab
    /// 收不到键盘输入,是这次 Stage 4b 审阅时发现的独立预存 bug,和
    /// `active_preview_webview_id` 此前只查 `ws.preview` 是同一类问题。
    pub fn active_preview_tab_has_native_editor(&self, kind: PanelKind) -> bool {
        let pane = self.preview_pane(kind);
        pane.tabs()
            .get(pane.active_idx())
            .is_some_and(|t| t.tabular_state().is_some())
    }

    /// T10:该面板是否有激活的磁盘冲突(渲染/几何让位用)。
    pub fn preview_conflict_active(&self, kind: PanelKind) -> bool {
        let pane = self.preview_pane(kind);
        pane.active_conflict().is_some()
    }

    /// T13:按命令 target 定位 tab(panel/tab 或 path),必要时先物化 Suspended
    /// 壳(reserve→load→ready),再交给对应 pane 的 `apply_preview_command`,
    /// 返回终态。
    pub fn apply_preview_command(
        &mut self,
        cmd: &dozer_core::protocol::PreviewCommand,
        io: &ShellIo,
    ) -> dozer_core::protocol::PreviewCommandOutcome {
        use dozer_core::protocol::PreviewCommandOutcome;
        let Some((panel_kind, tab_id)) = self.resolve_preview_command_target(cmd) else {
            return PreviewCommandOutcome::NotFound {
                request_id: cmd.request_id.clone(),
                detail: "找不到该路径对应的预览 tab".into(),
            };
        };
        // Suspended 壳:先物化(T3 的 reserve→load→ready),再执行一次性命令。
        let suspended = {
            let pane = self.preview_pane(panel_kind);
            pane.is_pending_load(tab_id)
        };
        if suspended {
            self.load_preview_tab(panel_kind, tab_id, io);
        }
        let pane = self.preview_pane_mut(panel_kind);
        pane.apply_preview_command(tab_id, cmd)
    }

    /// T13:解析预览命令目标为 `(panel, tab_id)`。Tab 目标直接用其面板;
    /// Path 目标在 Files/Project 两个 pane 里按路径找(先 Files)。找不到返回
    /// `None`(纯函数,便于单测)。
    pub fn resolve_preview_command_target(
        &self,
        cmd: &dozer_core::protocol::PreviewCommand,
    ) -> Option<(PanelKind, usize)> {
        let (panel, tab_id) =
            dozer_panel_preview::resolve_command_target(&self.preview, &self.project_preview, cmd)?;
        let panel = match panel {
            dozer_preview_core::resources::ViewerPanel::Project => PanelKind::Project,
            // GitLog 不在 Agent 命令的目标范围里;按 Files 兜底(不新增行为)。
            dozer_preview_core::resources::ViewerPanel::Files
            | dozer_preview_core::resources::ViewerPanel::GitLog => PanelKind::Files,
        };
        Some((panel, tab_id))
    }

    /// `kind` 面板的 Find 条当前是否显示(main.rs Esc/⌘ 键盘路由、视图渲染分层
    /// 共用)。
    pub fn preview_find_bar_open(&self, kind: PanelKind) -> bool {
        self.preview_pane(kind).find_bar_open()
    }

    /// `kind` 面板当前开着的 Find 会话是否锁在 webview(flyfish)预览 tab 上
    /// (`is_webview=true`)。`preview_find_bar_open` 为真但这里是假 ⇒ 锁的是
    /// 原生 editor,二者配合判断 Find 条是否该压在 webview 之上。
    pub fn preview_find_is_webview(&self, kind: PanelKind) -> bool {
        let pane = self.preview_pane(kind);
        pane.find_state().is_some_and(|f| f.is_webview)
    }

    /// `kind` 面板当前是否开着窗口化大文件整文件搜索条(锁在某个
    /// `uses_windowed_editor` 的 CodeMirror tab 上)。窗口化 host 也是原生
    /// webview,条渲染时同样要把 webview 矩形下推让位。
    pub fn preview_large_file_search_bar_open(&self, kind: PanelKind) -> bool {
        let pane = self.preview_pane(kind);
        pane.large_file_search.is_some()
    }

    /// 每帧渲染循环把 `preview::take_find_focused(kind)` 查到的真实焦点态
    /// 写回这里。
    pub fn set_find_query_focused(&mut self, kind: PanelKind, focused: bool) {
        self.preview_pane_mut(kind).set_find_query_focused(focused);
    }

    /// 取走 `kind` 面板 webview(flyfish)档 Find 待下发的搜索动作 + 查询词 +
    /// 大小写开关,供 `window_events::apply_pending_preview_find` 注入 flyfish JS。
    /// 非 webview 会话 / 无待发动作时返回 `None`。
    pub fn take_preview_webview_find(
        &mut self,
        kind: PanelKind,
    ) -> Option<(crate::preview::WebviewFindAction, String, bool)> {
        self.preview_pane_mut(kind).take_pending_webview_find()
    }

    /// 取走 `kind` 面板 webview(flyfish)档待清理的 webview 池 key,供
    /// `apply_pending_preview_find` 注入 `clearDocumentSearch()` 抹高亮。
    pub fn take_preview_webview_find_clear(&mut self, kind: PanelKind) -> Option<usize> {
        self.preview_pane_mut(kind)
            .take_pending_webview_find_clear()
    }

    /// 当前激活浏览器 tab 的 webview id,语义同 `active_preview_webview_id`,
    /// 查独立的 `self.browser`。
    pub fn active_browser_webview_id(&self) -> Option<usize> {
        self.browser.active_webview_id()
    }

    /// 项目树行内编辑框是否持有 iced 真实焦点(main.rs 键盘路由用,每帧由
    /// `CaptureTreeEditFocus` 查询后经 `set_tree_edit_focused` 写入)。
    pub fn tree_edit_focused(&self) -> bool {
        self.files.tree_edit_focused()
    }

    /// 读走(消费式)项目树行内编辑的一次性程序化聚焦标记(新建/重命名刚
    /// 触发时置位,text_input 下一帧才出现、不会自己拿焦点)。main.rs 在
    /// `UserInterface::build` 之前调用,为真则用 `operation::focusable::
    /// focus` 强制聚焦真 `text_input`。
    pub fn take_tree_edit_focus_pending(&mut self) -> bool {
        self.files.take_tree_edit_focus_pending()
    }

    /// 读走(消费式)拖拽移动确认框"新名称"输入框的一次性程序化聚焦标记
    /// (弹框刚出现时置位,真 `text_input` 下一帧才出现、不会自己拿焦点)。
    /// main.rs 在 `UserInterface::build` 之前调用,为真则用 `operation::
    /// focusable::focus` 强制聚焦,同 `take_tree_edit_focus_pending`。
    pub fn take_move_focus_pending(&mut self) -> bool {
        self.files.take_move_focus_pending()
    }

    /// 文件树搜索框是否持有 iced 真实焦点(main.rs 键盘路由用):为真时按键
    /// 放行给标准 iced 事件管线,交真正的 text_input 自己处理。
    pub fn files_search_focused(&self) -> bool {
        self.files.search_focused()
    }

    /// SSH 新增/编辑表单**任意字段**是否持有真实焦点(main.rs 键盘路由用)。
    /// 曾经只看"表单是否打开"这个粗粒度信号(`ssh.editing().is_some()`),
    /// 图省事不用像 Files 搜索框那样每帧查真实焦点——2026-09 用户反馈的根因
    /// 就在这里:SSH/Database 面板与 Agent 终端分栏同屏显示时,表单开着但
    /// 用户实际点进的是终端输入框,粗粒度信号仍卡真,main.rs 键盘路由的
    /// OR 链一直 `return`,终端收不到任何按键(面板"是否可见"、表单"是否
    /// 打开"、字段"是否真聚焦"是三件不同的事,只有最后一个才是键盘该往哪儿
    /// 走的正确依据)。现在同 `files_search_focused` 一样查真实焦点。
    pub fn ssh_form_open(&self) -> bool {
        self.ssh.form_focused()
    }

    /// Database 新增/编辑表单任意字段是否持有真实焦点(main.rs 键盘路由用),
    /// 同 `ssh_form_open` 的粒度与根因。
    pub fn database_form_open(&self) -> bool {
        self.database.form_focused()
    }

    /// 每帧渲染循环用 `ssh::take_form_focused()` 查回来的真实焦点态写回。
    pub fn set_ssh_form_focused(&mut self, focused: bool) {
        self.ssh.set_form_focused(focused);
    }

    /// 每帧渲染循环用 `database::take_form_focused()` 查回来的真实焦点态
    /// 写回。
    pub fn set_database_form_focused(&mut self, focused: bool) {
        self.database.set_form_focused(focused);
    }

    /// 右键文件树"搜索"弹窗是否打开(main.rs 键盘路由/App view 浮层用)。
    pub fn search_popup_open(&self) -> bool {
        self.search.is_open()
    }

    /// 读走(消费式)搜索弹窗查询框的一次性聚焦标记。
    pub fn take_query_focus_pending(&mut self) -> bool {
        self.search.take_query_focus_pending()
    }

    /// 项目信息面板名称编辑框是否持有 iced 真实焦点(main.rs 原生放行闸门用)。
    pub fn name_edit_focused(&self) -> bool {
        self.project_panel.name_edit_focused()
    }

    /// 读走(消费式)项目名称编辑框的一次性聚焦标记。
    pub fn take_name_edit_focus_pending(&mut self) -> bool {
        self.project_panel.take_name_edit_focus_pending()
    }

    /// 当前项目根路径(供 main.rs 算相对路径用;未打开项目时 None)。
    pub fn active_project_path(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| PathBuf::from(&p.path))
    }

    /// 点击输入框外时退出所有自绘输入的编辑态(验收反馈:失焦回正常态)。
    /// 浏览器地址栏取消(清空半输入),意见框仅退出编辑(保留已输入文字),树内
    /// 编辑(重命名/新建)直接取消(Important #5——不清会导致点到别处后键盘还
    /// 在悄悄写进树编辑缓冲区,"打不出字"的假象)。`context_menu` 不在这里
    /// 清:它已经有专门的外点 dismiss 遮罩(`files::Message::ContextMenuClose`,
    /// 见 view() 里的 stack dismiss 层),这里重复清是死代码。
    /// 点击输入框外时退出所有自绘输入的编辑态。`keep_native_preview_editor`
    /// 为 `true` 时跳过结尾的 `blur_preview_editors`(见其文档):官方
    /// `text_editor` 是真实 iced 焦点,鼠标点进它自己那帧会 self-focus 出
    /// 光标,这里若再补一记 unfocus 就会同一帧把光标抬掉——`pending_editor_focus`
    /// 之外,点到原生预览编辑器本身上时也必须让它留住焦点(2026-09-06:
    /// "点代码预览无法获得光标" 修复)。点击的是预览列里非编辑器区(树/Files
    /// 等)时保持 `false`,照旧把预览编辑器也一起 blur 掉。
    pub fn blur_inputs(&mut self, keep_native_preview_editor: bool) {
        // 名称编辑不在失焦时丢弃——改由 `App::blur_inputs` 取出缓冲并发起
        // daemon 改名(改动且非空才发请求),与描述字段"失焦写盘"行为对齐。
        if let Some(project) = self.project.as_ref() {
            let path = std::path::Path::new(&project.path);
            self.project_panel.submit_description_edit_on_blur(path);
        }
        // 任务内容行内编辑的失焦落盘/丢弃判断已经从 `blur_inputs` 搬走——
        // 改由 `App::set_todo_content_focused` 的边缘触发(`CaptureContentEditFocus`
        // 每帧查到的真实焦点从真变假那一刻)承担,见该方法的文档。
        if !keep_native_preview_editor {
            self.blur_preview_editors();
        }
    }

    /// 官方 `text_editor` 的焦点是真实 iced 焦点树的一部分,不能像 vendored
    /// `iced-code-editor` 那样直接对某个实例调 `lose_focus()`——只能置一个
    /// 一次性位,main.rs 下一帧用 `operation::focusable::unfocus`(不指定
    /// 目标,统一让出当前持有焦点的那个 widget)。独立于 `blur_inputs` 之外
    /// 单独暴露:`main.rs` 里还有一条不经过鼠标点击、纯靠消息把
    /// `current_focus` 拨离 `FocusIntent::Preview` 的路径(切终端 tab/新会话
    /// 落成/选中 agent),那条路径不该顺带触发 `blur_inputs` 里其它自绘输入
    /// 的失焦逻辑(地址栏取消/树编辑取消等语义不搭)。
    pub fn blur_preview_editors(&mut self) {
        self.pending_editor_unfocus = true;
    }

    /// 读走(消费式)"让出预览编辑器焦点"的一次性标记。
    pub fn take_editor_unfocus_pending(&mut self) -> bool {
        std::mem::take(&mut self.pending_editor_unfocus)
    }

    /// 协议闭包共享的文件白名单句柄.
    pub fn allowed_files(&self) -> Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>> {
        Arc::clone(&self.allowed_files)
    }

    /// 协议闭包共享的审阅内容快照句柄,同 `allowed_files` 的手法。
    pub fn review_snapshot(&self) -> Arc<Mutex<Option<String>>> {
        self.conversations.review_snapshot()
    }

    /// 当前激活 tab 是否处于 application cursor mode（DECCKM）。
    /// `main.rs` 的 `on_window_event` 用它决定方向键发 CSI 还是 SS3 序列
    /// （见 `keymap::key_to_bytes` 的 `app_cursor` 参数）。没有任何 tab
    /// 时（例如 daemon 连接失败的降级态）保守返回 `false`。
    pub fn active_app_cursor_mode(&self) -> bool {
        self.tabs
            .get(self.active)
            .map(|t| t.model.app_cursor_mode())
            .unwrap_or(false)
    }
}

/// 旧组合快照的纯函数参照,只保留给回归测试对照新 runtime 的映射口径。
///
/// 生产路径已改走 `dozer_git_runtime`:一次 discover/status,面板只应用
/// `SnapshotApplied`。这里不再发起任何异步任务。
#[cfg(test)]
pub(crate) fn project_git_snapshot(
    repo_path: &Path,
) -> (
    Option<String>,
    bool,
    HashMap<PathBuf, files::git_status::FileGitStatus>,
    Vec<String>,
) {
    let exact = bytegit::Repo::discover_workdir(repo_path).ok();
    let branch = exact
        .as_ref()
        .and_then(|repo| repo.head().ok())
        .and_then(|head| head.branch);
    let dirty = exact.as_ref().is_some_and(|repo| {
        repo.is_dirty(bytegit::StatusOptions::default())
            .unwrap_or(false)
    });
    (
        branch,
        dirty,
        files::git_status::file_statuses(repo_path),
        unique_remote_urls(repo_path),
    )
}

/// 仓库**全部** remote 的 fetch URL:去重、按 remote 名字升序(与 `git remote -v` 的顺序一致);
/// 没有 remote / 不在仓库里为空 `Vec`。向上查找。
#[cfg(test)]
fn unique_remote_urls(path: &Path) -> Vec<String> {
    let Ok(remotes) = bytegit::Repo::discover(path).and_then(|repo| repo.remotes()) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for remote in remotes {
        if seen.insert(remote.url.clone()) {
            urls.push(remote.url);
        }
    }
    urls
}

/// 磁盘占用是独立于组合 git 刷新的异步任务——避免大仓库的目录遍历拖慢
/// 分支/脏标显示。触发点:打开/激活/回合结束/工作区事件。
pub(crate) fn spawn_disk_usage_refresh(project_id: i64, repo_path: PathBuf, io: &ShellIo) {
    let proxy = io.proxy.clone();
    io.handle.spawn(async move {
        let bytes = tokio::task::spawn_blocking(move || {
            project::dir_size_excluding(&repo_path, &project::DISK_USAGE_EXCLUDE)
        })
        .await
        .unwrap_or(0);
        let _ = proxy.send_event(Message::Project(project::Message::DiskUsageLoaded(
            project_id, bytes,
        )));
    });
}

pub(crate) use dozer_panel_agent::tabs::exited_marker;

#[cfg(test)]
mod git_snapshot_tests {
    use super::*;
    use bytegit::testutil::TempRepo;

    fn info(branch: Option<&str>, dirty: bool) -> Option<WorkspaceGitInfo> {
        Some(WorkspaceGitInfo {
            branch: branch.map(str::to_string),
            dirty,
        })
    }

    #[test]
    fn workspace_git_info_is_none_outside_a_repo_and_for_a_file_path() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(workspace_git_info(dir.path()), None);
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        assert_eq!(workspace_git_info(&t.path().join("a.txt")), None);
    }

    #[test]
    fn workspace_git_info_reports_branch_and_dirtiness() {
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        assert_eq!(workspace_git_info(t.path()), info(Some("main"), false));
        t.write_untracked("new.txt", "y");
        assert_eq!(workspace_git_info(t.path()), info(Some("main"), true));
    }

    #[test]
    fn workspace_git_info_looks_upward_from_a_subdirectory() {
        let t = TempRepo::new();
        t.commit_file("sub/a.txt", "x\n", "one");
        t.write_untracked("new.txt", "y");
        assert_eq!(
            workspace_git_info(&t.path().join("sub")),
            info(Some("main"), true)
        );
    }

    #[test]
    fn workspace_git_info_has_no_branch_on_a_detached_head() {
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        t.detach_head();
        assert_eq!(workspace_git_info(t.path()), info(None, false));
    }

    #[test]
    fn project_git_snapshot_of_a_non_repo_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let (branch, dirty, statuses, remotes) = project_git_snapshot(dir.path());
        assert_eq!((branch, dirty), (None, false));
        assert!(statuses.is_empty() && remotes.is_empty());
    }

    #[test]
    fn project_git_snapshot_collects_branch_dirtiness_statuses_and_remotes() {
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        t.add_remote("origin", "https://example.com/x.git");
        t.write_untracked("a.txt", "changed\n");
        t.write_untracked("new.txt", "y");
        let (branch, dirty, statuses, remotes) = project_git_snapshot(t.path());
        assert_eq!(branch.as_deref(), Some("main"));
        assert!(dirty);
        assert!(statuses.contains_key(&t.path().join("a.txt")));
        assert!(statuses.contains_key(&t.path().join("new.txt")));
        assert_eq!(remotes, vec!["https://example.com/x.git".to_string()]);
    }

    #[test]
    fn project_git_snapshot_remote_urls_are_deduped_in_remote_name_order() {
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        t.add_remote("c", "https://x/2");
        t.add_remote("b", "https://x/1");
        t.add_remote("a", "https://x/1");
        let (_, _, _, remotes) = project_git_snapshot(t.path());
        assert_eq!(
            remotes,
            vec!["https://x/1".to_string(), "https://x/2".to_string()]
        );
    }

    /// D14:项目在仓库子目录里时,分支/改动/文件状态/remote 都向上查找;文件状态只含项目之内
    /// 的路径,键按项目路径拼。
    #[test]
    fn project_git_snapshot_in_a_repo_subdirectory_looks_upward() {
        let t = TempRepo::new();
        t.commit_file("sub/a.txt", "x\n", "one");
        t.add_remote("origin", "https://example.com/x.git");
        t.write_untracked("new.txt", "y");
        t.write_untracked("sub/inner.txt", "z");
        let sub = t.path().join("sub");
        let (branch, dirty, statuses, remotes) = project_git_snapshot(&sub);
        assert_eq!((branch.as_deref(), dirty), (Some("main"), true));
        // 仓库根的 new.txt 在项目之外,不出现;项目内的 inner.txt 以项目路径为键。
        assert_eq!(
            statuses.keys().collect::<Vec<_>>(),
            vec![&sub.join("inner.txt")]
        );
        assert_eq!(remotes, vec!["https://example.com/x.git".to_string()]);
    }
}

/// 磁盘统计是否允许启动:单飞行;非强制时距上次启动至少 10s。
fn disk_refresh_allowed(
    last: Option<std::time::Instant>,
    inflight: bool,
    force: bool,
    now: std::time::Instant,
) -> bool {
    if inflight {
        return false;
    }
    force || last.is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_secs(10))
}

#[cfg(test)]
mod disk_refresh_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn workspace_owner_is_unique_per_workspace_lifecycle() {
        let a = next_git_owner();
        let b = next_git_owner();
        assert_ne!(a, b, "重建 Workspace 不能复用 owner");
    }

    #[test]
    fn disk_refresh_is_single_flight_and_throttled_to_ten_seconds() {
        let now = Instant::now();
        assert!(disk_refresh_allowed(None, false, false, now));
        assert!(!disk_refresh_allowed(None, true, false, now));
        assert!(
            !disk_refresh_allowed(None, true, true, now),
            "in-flight 优先"
        );
        assert!(!disk_refresh_allowed(
            Some(now - Duration::from_secs(9)),
            false,
            false,
            now
        ));
        assert!(disk_refresh_allowed(
            Some(now - Duration::from_secs(10)),
            false,
            false,
            now
        ));
        assert!(disk_refresh_allowed(
            Some(now - Duration::from_secs(1)),
            false,
            true,
            now
        ));
    }
}
