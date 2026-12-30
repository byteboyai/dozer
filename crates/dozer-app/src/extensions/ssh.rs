//! SSH 远程主机面板 · 阶段 1:主机连接管理 + 认证 + 连接测试(含标准 SSH
//! host key 验证)。没有 App 级 `AppState`——SSH 不像数据库面板那样有
//! "驱动类型可开关"的全局概念,只有 `WorkspaceState` 挂每个 `Workspace`。
//! SSH 终端(阶段 2)/SFTP(阶段 3)留后续,见
//! `docs/superpowers/specs/2026-08-08-ssh-panel-phase1-design.md`。

use crate::app::{HoverId, PanelKind, ssh_tab_hover_key};
use crate::panel_host::PanelHost;
use byteui::interaction::icons;
use iced_widget::core::Element;
use iced_widget::core::Length;
use iced_widget::{MouseArea, Scrollable, button, column, container, row, scrollable, text};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

dozer_core::scope!(LOG, panel, "ssh");

/// 面板 owner id(spec §5,资源在 `locales/panels/ssh/`)。
pub(crate) const SSH_OWNER: &str = "dozer.ssh";

/// 按当前 locale 解析一条本面板文案。
pub(crate) fn t(key: &str, fallback: &str, locale: &str) -> String {
    crate::i18n::panel_text(SSH_OWNER, key, fallback, locale)
}

/// 把 `SshError` 映射成可本地化的 keyed 文案(后台任务拿不到 locale)。未知
/// 变体(如 russh 的原始 `Display`)按英文兜底,不退化成中文。
pub(crate) fn ssh_error_localized(e: &SshError) -> dozer_model::LocalizedText {
    match e {
        SshError::UnknownHostKey { .. } => crate::i18n::panel_keyed(
            SSH_OWNER,
            "error.unknown_host_key",
            "Unknown host, fingerprint confirmation required",
        ),
        SshError::KeyChanged { fingerprint } => crate::i18n::panel_keyed_args(
            SSH_OWNER,
            "error.key_changed",
            "Host key changed ({fingerprint}), possible man-in-the-middle attack, refusing to connect",
            &[("fingerprint", fingerprint)],
        ),
        SshError::AuthFailed => crate::i18n::panel_keyed(
            SSH_OWNER,
            "error.auth_failed",
            "Authentication failed (wrong password or key)",
        ),
        SshError::Russh(_) | SshError::Sftp(_) => {
            dozer_model::LocalizedText::literal(SSH_OWNER, e.to_string())
        }
    }
}

/// 终端建连失败时的兜底文案(未知主机)。owner 一并留在这——供
/// `workspace::state` 的 SSH 任务复用,避免那里出现裸中文字面量。
pub(crate) fn terminal_error_unknown_host(fingerprint: &str) -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed_args(
        SSH_OWNER,
        "error.os_untrusted",
        "Unknown host, fingerprint {fingerprint} — trust confirmation required",
        &[("fingerprint", fingerprint)],
    )
}

/// 终端建连失败(host key 变化)。
pub(crate) fn terminal_error_key_changed(fingerprint: &str) -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed_args(
        SSH_OWNER,
        "error.key_changed_short",
        "Host key changed ({fingerprint}), refusing to connect",
        &[("fingerprint", fingerprint)],
    )
}

/// 终端建连超时(10 秒,与 SSH 测试连接的 5 秒不同)。
pub(crate) fn terminal_error_timeout() -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed(
        SSH_OWNER,
        "error.timeout_terminal",
        "Connection timed out (10s)",
    )
}

/// SFTP 会话建立失败(`spawn_sftp_tab` 的握手或 `canonicalize` 环节)。
pub(crate) fn sftp_connect_failed(e: impl std::fmt::Display) -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed_args(
        SSH_OWNER,
        "sftp.connect_failed",
        "SFTP connection failed: {e}",
        &[("e", &e.to_string())],
    )
}

/// 采集操作系统信息超时(外壳 5 秒超时罩住 `fetch_os_info`)。
pub(crate) fn os_probe_timeout() -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed(
        SSH_OWNER,
        "error.os_probe_timeout",
        "Timed out probing operating system",
    )
}

/// 终端建连后在 `channel_open_session` / `request_pty` / `request_shell`
/// 环节失败的文案(底层 russh 错误,统一一条模板)。
pub(crate) fn terminal_error_channel(e: impl std::fmt::Display) -> dozer_model::LocalizedText {
    crate::i18n::panel_keyed_args(
        SSH_OWNER,
        "error.channel_failed",
        "Failed to open terminal channel: {e}",
        &[("e", &e.to_string())],
    )
}

/// 阶段 3:SFTP 文件传输(数据模型 + 连接生命周期 + 消息路由 + 渲染)。
/// 独立子模块避免 `ssh.rs` 继续膨胀(镜像 `extensions/project/links.rs`)。
pub mod sftp;
/// 一条 SFTP 会话上的操作:agent 工具的列、读、写,以及两边各自的上传下载。
mod sftp_ops;

/// 外部 agent 操作 SSH 主机:审批门禁与执行调度(主机查找、限流、输出截断等)。
pub(crate) mod agent;
/// 用户已打开的连接登记,agent 工具只借用这些。
pub(crate) mod live;

/// 私钥文件的解析、加载与「是否在项目内」判断。
mod key_file;
pub(crate) mod trust;

#[cfg(test)]
mod key_trust_tests;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod test_sftp_server;

/// SSH 面板自己 tab 条上的 tab 种类。同一台主机可以同时开一个 `Terminal`
/// tab 和(阶段 3 起)一个 `Sftp` tab,两者独立存在、独立连接——`(host_id,
/// SshTabKind)` 是一个 SSH 面板 tab 的完整身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SshTabKind {
    Terminal,
    Sftp,
}

/// SSH 页签栏里一个页签的稳定身份:项目 + (主机, 种类);`tab` 为 `None` 是打头的"空白"占位页签。
/// 带项目是为了切项目时页签栏控件里的悬停/滚动状态不串。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SshTabKey {
    pub scope: i64,
    pub tab: Option<(String, SshTabKind)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AuthMethod {
    Password,
    PrivateKey { key_path: String },
}

/// 一个 SSH 主机(不含密码/私钥口令)。`.dozer/ssh_hosts.json` 存
/// `Vec<SshHost>`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SshHost {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    /// 允许外部 agent 在这台主机上不经逐次审批直接执行命令。运行期状态,只由
    /// [`trust::TrustStore::apply`] 按信任库填充;项目文件里的同名字段一律忽略,也从
    /// 不写回去——那个文件 agent 能改。
    #[serde(skip)]
    pub agent_auto_approve: bool,
    /// 私钥认证主机解析到的密钥文件,载入/保存主机时算一次;`None` = 口令认证或解析
    /// 不到。运行期状态,不序列化。
    #[serde(skip)]
    pub(crate) resolved_key: Option<key_file::ResolvedKey>,
}

impl SshHost {
    /// 这台主机的认证方式允不允许免确认:私钥文件必须解析得到,且在项目之外。
    pub(crate) fn key_allows_trust(&self) -> bool {
        key_allows_trust(
            matches!(self.auth, AuthMethod::PrivateKey { .. }),
            &self.resolved_key,
        )
    }
}

fn key_allows_trust(uses_key: bool, resolved: &Option<key_file::ResolvedKey>) -> bool {
    !uses_key || resolved.as_ref().is_some_and(|key| key.outside_project)
}

/// 某台主机当前的连接测试状态,画在卡片上。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum TestStatus {
    #[default]
    Idle,
    Testing,
    Ok,
    /// 首次连接,host key 未知——`fingerprint` 给 UI 显示,用户确认后发
    /// `Message::TrustHostKey(host_id)` 才会真的写入 known_hosts 并重连。
    UnknownHostKey {
        fingerprint: String,
    },
    /// host key 变了(可能中间人攻击)——直接拒绝,没有"信任并继续"这个
    /// 选项(同设计文档"目标"第 6 条)。
    KeyChanged {
        fingerprint: String,
    },
    Err(dozer_model::LocalizedText),
}

#[derive(Debug, Clone, Default)]
pub struct SshHostDraft {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: String,
    pub username: String,
    pub use_private_key: bool,
    pub key_path: String,
    pub password: String,
    /// 编辑已有主机时由主机带入;改动连接目标会把沿用来的「开」关掉
    /// (见 [`set_draft_target`]),要重新放行得再点一次开关。
    pub agent_auto_approve: bool,
    /// 用户在这次编辑里亲手点过放行开关。
    pub agent_auto_approve_chosen: bool,
    /// 当前 `key_path` 解析到的密钥文件(同 [`SshHost::resolved_key`])。
    pub(crate) resolved_key: Option<key_file::ResolvedKey>,
}

impl SshHostDraft {
    fn auth(&self) -> AuthMethod {
        if self.use_private_key {
            AuthMethod::PrivateKey {
                key_path: self.key_path.trim().to_string(),
            }
        } else {
            AuthMethod::Password
        }
    }

    /// 同 [`SshHost::key_allows_trust`],对正在编辑的配置。
    fn key_allows_trust(&self) -> bool {
        key_allows_trust(self.use_private_key, &self.resolved_key)
    }

    /// 用表单当前填写的内容构造一次测试连接用的 [`SshHost`](不落盘、不要求
    /// 已保存);主机地址为空时返回给弹窗显示的提示。
    fn test_host(&self, repo_path: &Path) -> Result<SshHost, dozer_model::LocalizedText> {
        if self.host.trim().is_empty() {
            return Err(crate::i18n::panel_keyed(
                SSH_OWNER,
                "error.missing_host",
                "Enter a host address",
            ));
        }
        let auth = self.auth();
        let resolved_key = key_file::ResolvedKey::of(&auth, repo_path);
        Ok(SshHost {
            id: self.id.clone().unwrap_or_else(|| "__draft__".to_string()),
            name: self.name.clone(),
            host: self.host.trim().to_string(),
            port: self.port.parse().unwrap_or(22),
            username: self.username.trim().to_string(),
            auth,
            agent_auto_approve: false,
            resolved_key,
        })
    }
}

/// 挂在每个 `Workspace` 上:当前项目配置的 SSH 主机列表 + 编辑态 + 每台
/// 主机的测试状态 + "未知 host key 待信任"暂存(测试返回
/// `TestStatus::UnknownHostKey` 时,真正的服务器公钥字节存这里,点"信任
/// 并重试"才用得到——不放进 `TestStatus`本身,因为 `TestStatus` 要
/// `PartialEq`/`Clone` 且传给 view 层只需要展示指纹文案,不需要带着一份
/// 公钥字节到处传)。
#[derive(Debug, Default)]
pub struct WorkspaceState {
    /// 待发提示(失败/被拒等一次性反馈)。`App::update` 的包装函数每次处理完消息后
    /// 统一排空成 Toast,见 `extensions::toast::Outbox`。
    pub(crate) outbox: crate::extensions::toast::Outbox,
    hosts: Vec<SshHost>,
    /// 自动放行的信任库;`None` 时谁都不信任,也不能放行(见
    /// [`Self::agent_trust_available`])。
    trust: Option<trust::TrustStore>,
    /// 外部 agent 上传下载时能碰的本地文件范围。
    local_scope: agent::LocalScope,
    editing: Option<SshHostDraft>,
    test_status: HashMap<String, TestStatus>,
    pending_unknown_keys: HashMap<String, UnknownKey>,
    /// 添加/编辑弹窗里「测试连接」的状态:按表单当前填写的内容测试,不要求先
    /// 保存;与卡片上按已保存主机测试的 `test_status` 分开存。
    draft_test_status: TestStatus,
    /// 每次弹窗内测试的序号;表单改动/关闭/重新测试都会递增,旧结果回来时
    /// 序号对不上就丢弃,避免把上一次测试的结果盖到改过的表单上。
    draft_test_seq: u64,
    /// 弹窗内测试撞到未知 host key 时的公钥字节(供「信任并重试」使用)。
    draft_unknown_key: Option<UnknownKey>,
    /// 弹窗右上角关闭按钮当前是否悬停(图标由 dim 过渡到 gold)。
    draft_close_hover: bool,
    /// 信任 host key 后要不要自动重开终端(而不是阶段 1 默认的"重新测试
    /// 连接")——存的是"上一次点'终端'按钮、连接过程中撞上未知 key 那台
    /// 主机的 id"。`TrustHostKey` 分支里核对是否等于本次信任的 host id,
    /// 相等才重开终端,否则落回测试连接。字段只有一个槽位,极少数"两台
    /// 主机同时未知 key、按点终端的顺序信任"场景下,后点的会覆盖先点的
    /// 意图,顶多导致"该开终端却重新测试连接"这种安全的降级,不会误开
    /// 错主机的终端或者崩溃(设计文档 §6 的论证)。
    reopen_after_trust: Option<(String, SshTabKind)>,
    /// 主机卡片上当前鼠标悬停的图标按钮——`(host_id, 按钮位)`。按钮位
    /// 约定:`0`=文件传输、`1`=终端、`2`=设置、`3`=删除(见 `host_card`)。悬停
    /// 状态存这里而不是 `App::hover_anims`,因为 `host_card` 是挂在
    /// `WorkspaceState` 上的纯函数,读不到 `&App`;卡片按钮只需"进/出"
    /// 二态高亮即可,不需要侧栏 rail 那种带渐变时长的动画。
    hover_action: Option<(String, u8)>,
    /// 已登录过主机的操作系统(发行版)信息——`(host_id, "ubuntu 22.04.5
    /// LTS")`。只有在主机登录(终端/SFTP 建连成功)后才填充,展示在主机
    /// 卡片名字后面: `cndb (ubuntu 22.04.5 LTS)`。不落盘:跨会话启动时
    /// 主机需要重新登录才会重新采集。
    os_info: HashMap<String, String>,
    /// 正在等用户确认删除的那台主机 `host_id`。`Some` 时主机面板顶部覆盖
    /// 一层确认对话框(注意点删除垃圾桶图标只是把 id 记到这里,真正删记录
    /// 要等用户确认后 `DeleteHost` 才执行)。`None` = 没有待确认的删除。
    delete_confirm: Option<String>,
    /// 新增/编辑表单**任意一个字段**是否持有 iced 真实焦点——main.rs 每帧用
    /// `CaptureFormFocus`/`take_form_focused` 查回来写进这里(同
    /// `database::WorkspaceState::form_focused` 的既有手法与根因)。
    form_focused: bool,
}

impl WorkspaceState {
    /// 取走待发提示(`App::drain_outboxes` 调用)。
    pub fn take_outbox(&mut self) -> Vec<crate::extensions::toast::Pending> {
        self.outbox.take()
    }

    pub fn hosts(&self) -> &[SshHost] {
        &self.hosts
    }
    /// 这个项目能不能使用「允许 agent 自动执行」。信任文件落在项目目录之内时为假
    /// (见 [`trust::TrustStore::outside_of`])。
    pub(crate) fn agent_trust_available(&self) -> bool {
        self.trust.is_some()
    }
    pub(crate) fn local_scope(&self) -> &agent::LocalScope {
        &self.local_scope
    }
    pub fn editing(&self) -> Option<&SshHostDraft> {
        self.editing.as_ref()
    }

    /// 新增/编辑表单任意字段是否持有真实焦点(main.rs 键盘路由用)。
    pub fn form_focused(&self) -> bool {
        self.form_focused
    }

    /// 每帧渲染循环用 `take_form_focused` 查回来的真实焦点态写进这里。
    pub fn set_form_focused(&mut self, focused: bool) {
        self.form_focused = focused;
    }
    pub fn test_status(&self, host_id: &str) -> &TestStatus {
        self.test_status.get(host_id).unwrap_or(&TestStatus::Idle)
    }

    /// 添加/编辑弹窗内「测试连接」的状态(按表单当前值测试)。
    pub fn draft_test_status(&self) -> &TestStatus {
        &self.draft_test_status
    }

    fn reset_draft_test(&mut self) {
        self.draft_test_status = TestStatus::Idle;
        self.draft_unknown_key = None;
        self.draft_test_seq = self.draft_test_seq.wrapping_add(1);
    }

    pub fn draft_close_hover(&self) -> bool {
        self.draft_close_hover
    }
    /// 连接没建起来时的一次性提示(同时原因也留在主机卡片上)。
    pub(crate) fn notify_failure(&mut self, text: dozer_model::LocalizedText) {
        self.outbox
            .push(LOG, crate::extensions::toast::Level::Error, text);
    }

    /// 主机卡片当前悬停的图标按钮(`(host_id, 按钮位)`),给 `view()` 传进
    /// `host_card` 算每颗按钮的高亮。
    pub(crate) fn hover_action(&self) -> &Option<(String, u8)> {
        &self.hover_action
    }
    /// 记"点了终端按钮的这台主机,如果接下来撞上未知 host key,信任后要
    /// 自动重开终端"(内核 `App::update` 的 `OpenSshTab` 拦截分支调用;
    /// 字段本身私有,不能让内核直接赋值)。
    pub(crate) fn record_reopen_after_trust(&mut self, host_id: String, kind: SshTabKind) {
        self.reopen_after_trust = Some((host_id, kind));
    }
    /// 主机登录后采集到的操作系统(发行版)信息。`None` = 还没登录过
    /// (或登录后采集失败),卡片不展示 OS 段。
    pub fn os_info(&self, host_id: &str) -> Option<&str> {
        self.os_info.get(host_id).map(String::as_str)
    }
    /// 正在等确认删除的主机 `host_id`(`None` = 没有)。给 `view()` 判是否
    /// 覆盖确认对话框。
    pub fn delete_confirm(&self) -> Option<&str> {
        self.delete_confirm.as_deref()
    }
    /// 记"用户点了垃圾桶,想删这台主机"——只记待确认态,真正删除要等
    /// 确认框里的确认按钮(走 `Message::DeleteHost`)。
    pub(crate) fn request_delete(&mut self, host_id: String) {
        self.delete_confirm = Some(host_id);
    }
    /// 取消删除确认(点对话框外的遮罩/取消按钮),清掉待确认态。
    pub(crate) fn cancel_delete(&mut self) {
        self.delete_confirm = None;
    }
}

/// `TrustHostKey` 里"信任后是重开终端还是重新测试连接"的纯判定:id 命中
/// `reopen_after_trust`(上次点终端撞未知 key 的那台)才重开终端并清槽位,
/// 否则落回测试连接。拆出来是为了能被无网络单测直接测,不碰
/// `known_hosts`。
/// 一次连接里见到的未知公钥,连同它出现的地址:信任只对这个地址有效。
#[derive(Debug, Clone, PartialEq)]
pub struct UnknownKey {
    pub host: String,
    pub port: u16,
    pub key: Vec<u8>,
}

/// 把见到的公钥记进 `known_hosts`。`address` 是现在要连的地址,和当时不一样就
/// 什么都不写——用户确认的是那台机器的指纹,不是新地址的。
fn trust_key(
    seen: &UnknownKey,
    address: (&str, u16),
    known_hosts: &Path,
) -> Result<(), dozer_model::LocalizedText> {
    if (seen.host.as_str(), seen.port) != address {
        return Err(crate::i18n::panel_keyed(
            SSH_OWNER,
            "trust.address_changed",
            "The address changed since it was tested; nothing was trusted. Test again.",
        ));
    }
    let failed = |e: String| {
        crate::i18n::panel_keyed_args(
            SSH_OWNER,
            "trust.save_failed",
            "Could not save the host key: {e}",
            &[("e", &e)],
        )
    };
    let key = russh::keys::ssh_key::PublicKey::from_bytes(&seen.key)
        .map_err(|e| failed(e.to_string()))?;
    russh::keys::known_hosts::learn_known_hosts_path(&seen.host, seen.port, &key, known_hosts)
        .map_err(|e| failed(e.to_string()))
}

/// 握手校验读的那份文件(与 russh 的默认位置一致)。
fn known_hosts_file() -> std::path::PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join(".ssh")
        .join("known_hosts")
}

pub(crate) fn pick_retry_message(reopen: &mut Option<(String, SshTabKind)>, id: &str) -> Message {
    match reopen.take() {
        Some((host, kind)) if host == id => Message::OpenSshTab(host, kind),
        other => {
            *reopen = other;
            Message::TestConnection(id.to_string())
        }
    }
}

/// 主机文件的磁盘路径;生产代码经 `dozer-file-io` 按相对路径读写,只有测试要直接碰它。
#[cfg(test)]
pub fn hosts_path(repo: &Path) -> std::path::PathBuf {
    repo.join(".dozer").join("ssh_hosts.json")
}

/// 一台主机的授权相关状态:(id, 指纹, 是否自动放行)。
type AuthState = (String, String, bool);

fn auth_state(hosts: &[SshHost]) -> Vec<AuthState> {
    hosts
        .iter()
        .map(|h| {
            (
                h.id.clone(),
                trust::host_fingerprint(h),
                h.agent_auto_approve,
            )
        })
        .collect()
}

/// 授权变窄了:有主机没了、指纹变了(含改了私钥或口令之外的目标),或自动放行被收回。
/// 新增主机、授予信任不算——它们不会让已经放行的排队调用变得不该执行。
fn authorization_narrowed(before: &[AuthState], after: &[AuthState]) -> bool {
    before.iter().any(|(id, fingerprint, auto)| {
        !after
            .iter()
            .any(|(i, f, a)| i == id && f == fingerprint && (*a || !*auto))
    })
}

/// 主机列表文件的大小上限;正常的列表远小于它。
const HOSTS_FILE_MAX_BYTES: usize = 1024 * 1024;

/// 有界地读 `.dozer/ssh_hosts.json`:拒绝符号链接、FIFO 等非普通文件(项目里的文件
/// 可被 agent 改成它们,无界阻塞读会卡住界面线程),超过上限也不读。读不到或解析
/// 失败都当作没有主机。
fn read_hosts_file(repo: &Path) -> Option<Vec<SshHost>> {
    let root = dozer_file_io::ProjectRoot::open(repo).ok()?;
    let bytes = root
        .open_file(".dozer/ssh_hosts.json")
        .ok()?
        .read_limited(HOSTS_FILE_MAX_BYTES)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// 重读项目的主机列表,重新解析私钥文件,并按信任库重设每台主机的自动放行状态。
/// 只有授权真的变窄时才让排队的调用作废:切进面板也会重载,不该误伤。
pub(crate) fn reload_from_disk(ws_state: &mut WorkspaceState, repo: &Path, project_id: i64) {
    let before = auth_state(&ws_state.hosts);
    ws_state.hosts = read_hosts_file(repo).unwrap_or_default();
    for host in &mut ws_state.hosts {
        host.resolved_key = key_file::ResolvedKey::of(&host.auth, repo);
    }
    if let Some(trust) = &ws_state.trust {
        trust.apply(project_id, &mut ws_state.hosts);
    }
    if authorization_narrowed(&before, &auth_state(&ws_state.hosts)) {
        agent::note_config_changed();
    }
}

fn apply_trust(ws_state: &mut WorkspaceState, project_id: i64) {
    let before = auth_state(&ws_state.hosts);
    if let Some(trust) = &ws_state.trust {
        trust.apply(project_id, &mut ws_state.hosts);
    }
    if authorization_narrowed(&before, &auth_state(&ws_state.hosts)) {
        agent::note_config_changed();
    }
}

/// 修改信任库,再让界面与门禁看到的状态跟库里一致——写失败时开关保持原状并提示。
fn change_trust(
    ws_state: &mut WorkspaceState,
    project_id: i64,
    change: impl FnOnce(&trust::TrustStore) -> std::io::Result<()>,
) {
    let Some(trust) = &ws_state.trust else {
        return;
    };
    if let Err(e) = change(trust) {
        ws_state.outbox.push(
            LOG,
            crate::extensions::toast::Level::Error,
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "error.trust_save_failed",
                "Failed to save the agent auto-run setting: {e}",
                &[("e", &e.to_string())],
            ),
        );
    }
    apply_trust(ws_state, project_id);
}

/// 载入了项目主机列表的面板状态。Workspace 构造时就用它,而不是等用户第一次
/// 打开 SSH 面板:外部 agent 的 `ssh_*` 调用读的是同一份列表。
pub(crate) fn state_for_project(
    repo: &Path,
    project_id: i64,
    trust: trust::TrustStore,
) -> WorkspaceState {
    let mut state = WorkspaceState {
        local_scope: agent::LocalScope {
            project_root: repo.to_path_buf(),
            trust_file: trust.path().to_path_buf(),
        },
        trust: trust.outside_of(repo),
        ..WorkspaceState::default()
    };
    reload_from_disk(&mut state, repo, project_id);
    state
}

fn save_hosts(repo: &Path, hosts: &[SshHost]) -> std::io::Result<()> {
    let dir = repo.join(".dozer");
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(hosts).expect("Vec<SshHost> 总能序列化");
    // 不跟随符号链接(项目里的链接可指向项目外的文件)。
    let root = dozer_file_io::ProjectRoot::open(repo).map_err(std::io::Error::other)?;
    dozer_file_io::write_atomic(
        &root,
        ".dozer/ssh_hosts.json",
        json.as_bytes(),
        &dozer_file_io::WriteOptions::default(),
    )
    .map(|_| ())
    .map_err(|e| std::io::Error::other(e.to_string()))
}

/// 保存主机列表;失败不 panic,推一条 Toast——否则界面看着已保存、重启后主机消失。
pub(crate) fn persist_hosts(ws_state: &mut WorkspaceState, repo_path: &Path) {
    if let Err(e) = save_hosts(repo_path, &ws_state.hosts) {
        ws_state.outbox.push(
            LOG,
            crate::extensions::toast::Level::Error,
            dozer_model::LocalizedText::keyed(
                SSH_OWNER,
                "error.save_failed",
                "Failed to save SSH hosts to disk: {e}",
            )
            .with_arg("e", e.to_string()),
        );
    }
}

/// SSH 凭据在钥匙串里的 service。读(`keyring_password`)、写、删共用这一个常量,
/// 避免各写一份字面量以后漂移。
const KEYRING_SERVICE: &str = "dozer-ssh";

fn keyring_account(project_id: i64, host_id: &str) -> String {
    format!("{project_id}:{host_id}")
}

fn keyring_entry(project_id: i64, host_id: &str) -> Result<keyring::Entry, keyring::Error> {
    keyring::Entry::new(KEYRING_SERVICE, &keyring_account(project_id, host_id))
}

/// 把主机密码/私钥口令写进钥匙串;失败推 Toast(此前 `let _ = entry.set_password(..)`
/// 静默吞掉,界面显示已保存,之后连接报认证错误)。**调用方保证 `password` 非空**——
/// 空密码不是"清除密码",不该碰钥匙串。
pub(crate) fn store_host_password(
    store: &dyn crate::secrets::SecretStore,
    ws_state: &mut WorkspaceState,
    project_id: i64,
    host_id: &str,
    password: &str,
) {
    let account = keyring_account(project_id, host_id);
    crate::secrets::save(
        store,
        &mut ws_state.outbox,
        LOG,
        &crate::secrets::SecretRef {
            service: KEYRING_SERVICE,
            account: &account,
        },
        password,
    );
}

/// 删主机时清掉它的钥匙串条目;失败推 Warning(条目不存在视为成功,见 `SecretStore::delete`)。
pub(crate) fn forget_host_password(
    store: &dyn crate::secrets::SecretStore,
    ws_state: &mut WorkspaceState,
    project_id: i64,
    host_id: &str,
) {
    let account = keyring_account(project_id, host_id);
    crate::secrets::remove(
        store,
        &mut ws_state.outbox,
        LOG,
        &crate::secrets::SecretRef {
            service: KEYRING_SERVICE,
            account: &account,
        },
    );
}

/// 从 Keychain 读某台主机的密码/私钥口令,读不到按无密码处理(不 panic,
/// 同阶段 1 `TestConnection` 分支的既有口径)。`spawn_ssh_tab`/`update`
/// 里的 `TestConnection` 分支共用这个,不重复写 `.ok().and_then(..)`。
pub(crate) fn keyring_password(project_id: i64, host_id: &str) -> Option<String> {
    keyring_entry(project_id, host_id)
        .ok()
        .and_then(|e| e.get_password().ok())
}

/// 合成 SSH tab 的 `SessionInfo`(`dozer_model::SessionInfo` 没有
/// `Default` impl,9 个字段全要给值)。`command`/`created_ms` 现状全仓库
/// 没有任何地方读取,给有意义但不影响功能的值,不留空。
pub(crate) fn synth_session_info(host: &SshHost, project_id: i64) -> dozer_model::SessionInfo {
    dozer_model::SessionInfo {
        id: format!("ssh:{}", host.id),
        name: format!("ssh: {}", host.name),
        command: format!("ssh {}@{}:{}", host.username, host.host, host.port),
        cwd: "~".to_string(),
        alive: true,
        created_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        agent_state: dozer_model::AgentState::Idle,
        transcript_path: None,
        project_id: Some(project_id),
        agent: dozer_model::AgentKind::Unknown,
    }
}

#[derive(Debug)]
pub(crate) enum SshError {
    Russh(russh::Error),
    /// SFTP 子系统错误(阶段 3)。`russh_sftp::Error` 自带 `Display`,但
    /// 没有现成的 `Into<russh::Error>`/`Into<std::io::Error>`,单独一个
    /// String 变体最干净,错误文案直接给用户看。
    Sftp(String),
    UnknownHostKey {
        fingerprint: String,
        key_bytes: Vec<u8>,
    },
    KeyChanged {
        fingerprint: String,
    },
    AuthFailed,
}

impl std::fmt::Display for SshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SshError::Russh(e) => write!(f, "{e}"),
            SshError::Sftp(e) => write!(f, "SFTP: {e}"),
            SshError::UnknownHostKey { .. } => {
                write!(f, "Unknown host, fingerprint confirmation required")
            }
            SshError::KeyChanged { fingerprint } => {
                write!(
                    f,
                    "Host key changed ({fingerprint}), possible man-in-the-middle attack, refusing to connect"
                )
            }
            SshError::AuthFailed => write!(f, "Authentication failed (wrong password or key)"),
        }
    }
}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        SshError::Russh(e)
    }
}

pub(crate) struct TestHandler {
    host: String,
    port: u16,
}

impl russh::client::Handler for TestHandler {
    type Error = SshError;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::ssh_key::PublicKey,
    ) -> Result<bool, Self::Error> {
        let fingerprint = server_public_key
            .fingerprint(russh::keys::ssh_key::HashAlg::Sha256)
            .to_string();
        // rusSSH 0.62 的 `known_hosts::check_known_hosts` 语义(已对照其源码
        // `keys/known_hosts.rs` 核实,与 0.51 文档不一致):
        //   Ok(true)  -> known_hosts 里有记录且算法/内容都匹配;
        //   Ok(false) -> 没有匹配记录(全新主机,或记录算法不同)——对应"未知
        //                主机,需要走信任流程";
        //   Err(KeyChanged) -> 有同算法记录但公钥不同——host key 变了,可能
        //                中间人攻击,必须拒绝。
        // 注意这里的 `Ok(false)`/`Err` 划分与早期文档猜测相反,已按实际
        // API 修正,不能把"未知主机"和"key 变化"混成一个错误。
        match russh::keys::known_hosts::check_known_hosts(&self.host, self.port, server_public_key)
        {
            Ok(true) => Ok(true),
            Ok(false) => Err(SshError::UnknownHostKey {
                fingerprint,
                key_bytes: server_public_key
                    .to_bytes()
                    .map_err(|_| SshError::AuthFailed)?,
            }),
            Err(_) => Err(SshError::KeyChanged { fingerprint }),
        }
    }
}

/// 面板连接的客户端配置。keepalive 让静默断线(休眠、换网络)在一分钟左右内
/// 被发现,连接才不会一直显示"还连着"。
fn panel_config() -> russh::client::Config {
    russh::client::Config {
        keepalive_interval: Some(std::time::Duration::from_secs(15)),
        ..Default::default()
    }
}

/// SSH 握手共享段。connect + host key 校验(`TestHandler::check_server_key`)加认证,返回 `Handle` 本身。
///
/// 调用方若要继续开 channel(阶段 2 终端),`Handle` 必须留在作用域内全程存活到 channel 读写半都不再用为止(见设计文档"背景"末尾;不能在这个函数里把 `Handle` 提前丢弃只返回别的东西)。`test_connection` 只需要确认握手成功,用完直接让 `handle` 在函数结尾正常析构(不开 channel,没有"提前丢弃"的风险)。`pub(crate)` 是因为阶段 2 的 `Workspace::spawn_ssh_tab`(在 `workspace.rs`,另一个模块)要直接调它来建终端连接。
pub(crate) async fn handshake(
    host: &SshHost,
    password: Option<String>,
) -> Result<russh::client::Handle<TestHandler>, SshError> {
    handshake_with(host, panel_config(), || match &host.auth {
        AuthMethod::Password => Ok(Credential::Password(password.unwrap_or_default())),
        AuthMethod::PrivateKey { key_path } => {
            russh::keys::load_secret_key(key_path, password.as_deref())
                .map(|key| Credential::Key(Box::new(key)))
                .map_err(|_| SshError::AuthFailed)
        }
    })
    .await
}

/// 认证用的凭据,已经从钥匙串/文件里取出来。
pub(crate) enum Credential {
    Password(String),
    Key(Box<russh::keys::PrivateKey>),
}

/// [`handshake`] 的本体;`credential` 在连上并校验过主机密钥之后才调用。
async fn handshake_with(
    host: &SshHost,
    config: russh::client::Config,
    credential: impl FnOnce() -> Result<Credential, SshError>,
) -> Result<russh::client::Handle<TestHandler>, SshError> {
    let config = std::sync::Arc::new(config);
    let handler = TestHandler {
        host: host.host.clone(),
        port: host.port,
    };
    let mut handle =
        russh::client::connect(config, (host.host.as_str(), host.port), handler).await?;

    let auth_result = match credential()? {
        Credential::Password(password) => {
            handle
                .authenticate_password(&host.username, &password)
                .await?
        }
        Credential::Key(key) => {
            let hash_alg = handle.best_supported_rsa_hash().await?.flatten();
            handle
                .authenticate_publickey(
                    &host.username,
                    russh::keys::PrivateKeyWithHashAlg::new(std::sync::Arc::new(*key), hash_alg),
                )
                .await?
        }
    };
    match auth_result {
        russh::client::AuthResult::Success => Ok(handle),
        russh::client::AuthResult::Failure { .. } => Err(SshError::AuthFailed),
    }
}

async fn test_connection(host: SshHost, password: Option<String>) -> Result<(), SshError> {
    handshake(&host, password).await?;
    Ok(())
}

/// 在一条已建好的连接(`handle`)上开一个临时 session channel,执行
/// `cat /etc/os-release`,从输出里解析出操作系统发行版字符串(优先
/// `PRETTY_NAME`)。在主机"登录成功"之后调用 —— `Workspace::spawn_ssh_tab`
/// 的终端任务持有活的 `handle`,内联调用它采集 OS 后 `emit FetchOsResult`。
///
/// 返回值是 `Result<String, String>`(只留错误文案),让调用方不需要把
/// `russh::Error`/IO 错误全部带出去 —— 采集失败只是一条"不展示 OS 段"
/// 的降级,不值得为它撑起一套错误类型。
pub(crate) async fn fetch_os_info(
    handle: &russh::client::Handle<TestHandler>,
) -> Result<String, dozer_model::LocalizedText> {
    let mut channel = handle.channel_open_session().await.map_err(|e| {
        crate::i18n::panel_keyed_args(
            SSH_OWNER,
            "error.os_probe_failed",
            "Failed to probe operating system: {e}",
            &[("e", &e.to_string())],
        )
    })?;
    channel
        .exec(true, "cat /etc/os-release")
        .await
        .map_err(|e| {
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "error.os_probe_failed",
                "Failed to probe operating system: {e}",
                &[("e", &e.to_string())],
            )
        })?;
    let mut buf = String::new();
    loop {
        match channel.wait().await {
            Some(russh::ChannelMsg::Data { data }) => {
                buf.push_str(&String::from_utf8_lossy(&data));
            }
            Some(russh::ChannelMsg::Eof) | Some(russh::ChannelMsg::Close) | None => break,
            Some(_) => continue,
        }
    }
    // `PRETTY_NAME="Ubuntu 22.04.5 LTS"` → `Ubuntu 22.04.5 LTS`。找不到
    // (非 systemd 发行版也可能没有该字段)就退化成提取 `NAME`/`VERSION`
    // 拼起来;两者都缺才报错。
    let parse = |key: &str| -> Option<String> {
        buf.lines()
            .find_map(|l| l.strip_prefix(key))
            .map(|v| v.trim_matches('"').trim().to_string())
            .filter(|s| !s.is_empty())
    };
    if let Some(p) = parse("PRETTY_NAME=") {
        return Ok(p);
    }
    if let (Some(name), Some(version)) = (parse("NAME="), parse("VERSION=")) {
        return Ok(format!("{name} {version}"));
    }
    Err(crate::i18n::panel_keyed(
        SSH_OWNER,
        "error.os_unknown",
        "Unable to identify operating system",
    ))
}

#[derive(Debug, Clone)]
pub enum Message {
    AddHostStart,
    EditHostStart(String),
    DraftNameChanged(String),
    DraftHostChanged(String),
    DraftPortChanged(String),
    DraftUsernameChanged(String),
    DraftAuthMethodToggled(bool), // true = 用私钥,false = 用密码
    DraftKeyPathChanged(String),
    DraftPasswordChanged(String),
    DraftAgentAutoApproveToggled(bool),
    /// 审批弹窗「批准并不再询问」:把这台主机置为允许 agent 自动执行。带
    /// `project_id`——主机按项目存,消息必须路由到该项目的 workspace,不能落到
    /// 当前聚焦的项目(见 `message_project`)。`fingerprint` 是弹窗展示的那份主机
    /// 配置(`trust::host_fingerprint`),主机已被改过就不放行。
    AgentAutoApprove {
        project_id: i64,
        host_id: String,
        fingerprint: String,
    },
    /// 表单任意输入框被右键:内核拦截,不进 `update`——转发成顶层
    /// `Message::TextInputMenuOpen` 弹出通用输入框右键菜单(见 app.rs)。
    TextInputMenuOpen(crate::app::TextInputTarget),
    DraftSave,
    DraftCancel,
    /// 点主机卡片垃圾桶图标:进入"待确认删除"态(把 host_id 记进
    /// `delete_confirm`,面板顶部弹确认对话框,此时还没删任何东西)。
    DeleteHostRequest(String),
    /// 关闭删除确认对话框而不删除(点遮罩或取消按钮)。
    DeleteHostCancel,
    /// 用户确认删除:真正从 `hosts` 里移除记录并清理附属状态/磁盘。
    DeleteHost(String),
    TestConnection(String),
    /// 弹窗内「测试连接」:用表单当前填写的内容(不要求先保存)发起一次测试。
    TestDraftConnection,
    /// 弹窗内测试的异步结果(带 `project_id` 与发起时的序号 `seq`)。
    TestDraftConnectionResult(i64, u64, Result<(), dozer_model::LocalizedText>),
    /// 弹窗内测试撞到未知 host key(带 `project_id` 与序号 `seq`)。
    DraftUnknownKeyDetected(i64, u64, String, UnknownKey),
    /// 弹窗内测试发现 host key 变了(带 `project_id` 与序号 `seq`)。
    DraftKeyChanged(i64, u64, String),
    /// 弹窗内「信任并重试」:把刚看到的公钥写进 known_hosts,再用表单当前值
    /// 重新测试一次。
    TrustDraftHostKey,
    /// 弹窗右上角关闭按钮悬停进入/离开。
    DraftCloseHover(bool),
    /// 异步测试结果。带 `project_id`,理由同数据库面板(异步结果不能假设
    /// 聚焦项目没变)。`Result` 的 `Err` 用一个精简过的字符串描述——真正
    /// 携带指纹/公钥字节的是下面 `UnknownKeyDetected`,这两条经常一起触发
    /// (一次测试失败,同时是"未知主机"这个具体原因)。
    TestConnectionResult(i64, String, Result<(), dozer_model::LocalizedText>),
    /// 测试过程中遇到未知 host key,携带指纹文案(给 UI 显示)+ 公钥原始
    /// 字节(存进 `pending_unknown_keys`,点"信任并重试"时要用)。
    UnknownKeyDetected(i64, String, String, UnknownKey),
    /// 测试过程中发现 host key 变了(known_hosts 里有同算法但公钥不同的
    /// 记录,可能中间人攻击)——直接拒绝,没有"信任并继续"这个选项。
    /// 携带 `project_id`、`host_id`、指纹文案。
    KeyChanged(i64, String, String),
    /// 用户确认信任某台主机的 host key:写入 known_hosts,然后重新发起
    /// 一次 `TestConnection`。
    TrustHostKey(String),
    /// 点主机卡片"终端"/"文件传输"图标:内核 `App::update` 里有专门的
    /// 拦截分支(见 `workspace.rs`),真正的 tab 创建逻辑在那边——这个
    /// 变体在 `ssh::update` 自己的 `match` 里只是穷尽匹配需要,不会真的
    /// 走到这里(内核在通配 `Message::Ssh(msg)` 之前就拦截了)。
    OpenSshTab(String, SshTabKind),
    /// 关闭 SSH 面板某个 tab(点 tab 条的 ✕)。同上,内核拦截。
    CloseSshTab(String, SshTabKind),
    /// 切换 SSH 面板当前显示哪个 tab(点 tab 条里非当前的一个)。同上,
    /// 内核拦截(需要 `&mut Workspace` 设 `ssh_active`)。
    SelectSshTab(String, SshTabKind),
    /// 点 tab 条最前面那个固定的"空白"占位 tab(不对应任何 `ssh_tabs`/
    /// `sftp_tabs` 条目,`ssh_active == None` 即代表它处于选中态,见
    /// `app.rs::ssh_tab_bar`)。同上,内核拦截(需要 `&mut Workspace` 清
    /// `ssh_active`)。
    SelectBlankTab,
    /// 页签栏(byteui `TabBar`)的交互;内核在 `update_ssh_ui` 里拦截,转成上面几条。
    TabBar(byteui::interaction::tab_bar::TabBarEvent<SshTabKey>),
    /// tab 栏溢出下拉开关,语义同顶层 `Message::TermTabOverflowToggle`。
    TabOverflowToggle,
    /// tab 栏溢出下拉:点击外部关闭。同样由 `App::update` 拦截。
    TabOverflowDismiss,
    /// 主机卡片图标按钮的鼠标悬停进/出:更新 `ws_state.hover_action`,
    /// 驱动卡片上对应按钮的 DIM→GOLD 高亮。图标按钮的 `on_enter`/`on_exit`
    /// 事件由 `icons::icon_button_entry` 接好,这里只落状态。
    HoverAction(Option<(String, u8)>),
    /// 终端连接失败的异步结果,带 `project_id`(异步结果不能假设聚焦
    /// 项目没变,同 `TestConnectionResult`)。同上,内核在 `ssh::update`
    /// 之前会先做 `pending`/`ssh_out_pending` 清理,这里只负责落卡片
    /// 状态(与 `TestConnectionResult`/`UnknownKeyDetected`/`KeyChanged`
    /// 共用同一列卡片状态,不新增第二列)。
    TerminalConnectFailed(i64, String, usize, dozer_model::LocalizedText),
    /// 主机登录成功后采集操作系统信息(`cat /etc/os-release` 的
    /// `PRETTY_NAME`)的异步结果。采集在 `Workspace::spawn_ssh_tab`/
    /// SFTP 建连成功后的异步任务里内联做(那里持有活的 `handle`),
    /// 完成后经 `emit` 送回这条消息落卡片状态。携带 `project_id`(同
    /// `TestConnectionResult` 的理由)+ `host_id` + 发行版字符串
    /// (`ubuntu 22.04.5 LTS`)。`Err` 时卡片保持不展示 OS 段。
    FetchOsResult(i64, String, Result<String, dozer_model::LocalizedText>),
    /// SFTP tab 内部交互,嵌套消息(见 `sftp::Message`)。内核按 host_id
    /// 路由到对应 `ws.sftp_tabs` 条目,不会转发到这个模块自己的
    /// `update()`(同 `OpenSshTab`/`CloseSshTab` 的既有拦截模式——大部分
    /// `sftp::Message` 变体要么需要 `&mut Workspace`(发起异步 IO 命令),
    /// 要么需要直接改 `ws.sftp_tabs`,`ssh::update` 只有 `&mut ws.ssh`
    /// 够不到)。
    Sftp(sftp::Message),
    /// 文件传输后台任务的结果,带 `project_id`:用户可能已经切到别的项目。
    SftpEvent(i64, sftp::Message),
    /// 主机卡片的鼠标悬停进/出:内核 `App::update` 里拦截,转成
    /// `Message::Hover(HoverId, bool)` 驱动统一的卡片悬停动画,不会
    /// 转发到 `update`。
    Hover(HoverId, bool),
}

/// 消息自带的目标项目(异步/跨项目消息);`None` 表示作用于聚焦项目。
/// `update_ssh_ui` 用它决定是 `with_project` 还是 `with_focused_project`。
pub(crate) fn message_project(msg: &Message) -> Option<i64> {
    match msg {
        Message::AgentAutoApprove { project_id, .. } => Some(*project_id),
        _ => None,
    }
}

pub fn update(
    ws_state: &mut WorkspaceState,
    msg: Message,
    project_id: i64,
    repo_path: &Path,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    match msg {
        // 卡片悬停由内核 `App::update` 拦截转发到 `set_hover`,不会到这。
        Message::Hover(_, _) => {}
        Message::AddHostStart => {
            ws_state.editing = Some(SshHostDraft::default());
            ws_state.reset_draft_test();
            ws_state.draft_close_hover = false;
        }
        Message::HoverAction(v) => ws_state.hover_action = v,
        Message::DraftCloseHover(v) => ws_state.draft_close_hover = v,
        Message::EditHostStart(id) => {
            let host = ws_state.hosts.iter().find(|h| h.id == id).cloned();
            if let Some(h) = host {
                ws_state.reset_draft_test();
                ws_state.draft_close_hover = false;
                let (use_private_key, key_path) = match &h.auth {
                    AuthMethod::Password => (false, String::new()),
                    AuthMethod::PrivateKey { key_path } => (true, key_path.clone()),
                };
                ws_state.editing = Some(SshHostDraft {
                    id: Some(h.id.clone()),
                    name: h.name.clone(),
                    host: h.host.clone(),
                    port: h.port.to_string(),
                    username: h.username.clone(),
                    use_private_key,
                    key_path,
                    password: String::new(),
                    agent_auto_approve: h.agent_auto_approve,
                    agent_auto_approve_chosen: false,
                    resolved_key: h.resolved_key.clone(),
                });
            }
        }
        Message::DraftNameChanged(v) => set_draft(ws_state, |d| d.name = v),
        Message::DraftHostChanged(v) => set_draft_target(ws_state, repo_path, |d| d.host = v),
        Message::DraftPortChanged(v) => set_draft_target(ws_state, repo_path, |d| d.port = v),
        Message::DraftUsernameChanged(v) => {
            set_draft_target(ws_state, repo_path, |d| d.username = v)
        }
        Message::DraftAuthMethodToggled(v) => {
            set_draft_target(ws_state, repo_path, |d| d.use_private_key = v)
        }
        Message::DraftKeyPathChanged(v) => {
            set_draft_target(ws_state, repo_path, |d| d.key_path = v)
        }
        Message::DraftPasswordChanged(v) => set_draft(ws_state, |d| d.password = v),
        Message::DraftAgentAutoApproveToggled(v) => {
            if ws_state.agent_trust_available() {
                set_draft(ws_state, |d| {
                    d.agent_auto_approve = v && d.key_allows_trust();
                    d.agent_auto_approve_chosen = true;
                })
            }
        }
        Message::AgentAutoApprove {
            host_id,
            fingerprint,
            ..
        } => {
            let shown = ws_state
                .hosts
                .iter()
                .find(|h| h.id == host_id && trust::host_fingerprint(h) == fingerprint)
                .cloned();
            let Some(host) = shown else {
                dozer_core::log_warn!(LOG, project_id, "主机配置在审批期间已变化,不保存自动放行");
                return;
            };
            if !host.key_allows_trust() {
                dozer_core::log_warn!(LOG, project_id, "主机的私钥文件不允许自动放行,不保存");
                return;
            }
            change_trust(ws_state, project_id, |trust| {
                trust.record(project_id, &host, true)
            });
        }
        Message::DraftSave => {
            let Some(draft) = ws_state.editing.take() else {
                return;
            };
            ws_state.reset_draft_test();
            ws_state.draft_close_hover = false;
            if draft.name.trim().is_empty() || draft.host.trim().is_empty() {
                ws_state.editing = Some(draft);
                return;
            }
            let id = draft
                .id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let auth = draft.auth();
            let resolved_key = key_file::ResolvedKey::of(&auth, repo_path);
            let host = SshHost {
                id: id.clone(),
                name: draft.name.clone(),
                host: draft.host.trim().to_string(),
                port: draft.port.parse().unwrap_or(22),
                username: draft.username.trim().to_string(),
                auth,
                agent_auto_approve: false, // 下面由 `change_trust` 按信任库设置
                resolved_key,
            };
            let saved = host.clone();
            agent::note_config_changed();
            if let Some(pos) = ws_state.hosts.iter().position(|h| h.id == id) {
                ws_state.hosts[pos] = host;
            } else {
                ws_state.hosts.push(host);
            }
            // 空密码不是"清除密码",不碰钥匙串;钥匙串写失败不阻断主机本身的保存。
            if !draft.password.is_empty() {
                store_host_password(
                    &crate::secrets::KeyringStore,
                    ws_state,
                    project_id,
                    &id,
                    &draft.password,
                );
            }
            persist_hosts(ws_state, repo_path);
            change_trust(ws_state, project_id, |trust| {
                // 沿用来的「开」只对原来那份配置有效;亲手点开的才放行新配置,而且填表
                // 期间私钥文件不能换过。
                let fingerprint = trust::host_fingerprint(&saved);
                let trusted = draft.agent_auto_approve
                    && draft.resolved_key == saved.resolved_key
                    && (draft.agent_auto_approve_chosen
                        || trust.is_trusted(project_id, &id, &fingerprint));
                trust.record(project_id, &saved, trusted)
            });
        }
        Message::DraftCancel => {
            ws_state.editing = None;
            ws_state.reset_draft_test();
            ws_state.draft_close_hover = false;
        }
        Message::DeleteHostRequest(id) => {
            // 确认框和编辑弹窗不能同时开;表单留着的话,删完再点保存会把主机建回来。
            ws_state.editing = None;
            ws_state.reset_draft_test();
            ws_state.draft_close_hover = false;
            ws_state.request_delete(id);
        }
        Message::DeleteHostCancel => ws_state.cancel_delete(),
        Message::DeleteHost(id) => {
            remove_host(ws_state, project_id, &id);
            forget_host_password(&crate::secrets::KeyringStore, ws_state, project_id, &id);
            persist_hosts(ws_state, repo_path);
        }
        Message::TestDraftConnection => {
            let Some(draft) = ws_state.editing.clone() else {
                return;
            };
            ws_state.draft_test_seq = ws_state.draft_test_seq.wrapping_add(1);
            let seq = ws_state.draft_test_seq;
            ws_state.draft_unknown_key = None;
            let host = match draft.test_host(repo_path) {
                Ok(host) => host,
                Err(err) => {
                    ws_state.draft_test_status = TestStatus::Err(err);
                    return;
                }
            };
            // 表单里新填的密码/口令优先;留空时编辑已有主机沿用钥匙串里的旧值。
            let password = if !draft.password.is_empty() {
                Some(draft.password.clone())
            } else {
                draft
                    .id
                    .as_deref()
                    .and_then(|id| keyring_password(project_id, id))
            };
            ws_state.draft_test_status = TestStatus::Testing;
            let address = (host.host.clone(), host.port);
            handle.spawn(async move {
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    test_connection(host, password),
                )
                .await;
                match result {
                    Ok(Ok(())) => {
                        emit(Message::TestDraftConnectionResult(project_id, seq, Ok(())));
                    }
                    Ok(Err(SshError::UnknownHostKey {
                        fingerprint,
                        key_bytes,
                    })) => {
                        emit(Message::DraftUnknownKeyDetected(
                            project_id,
                            seq,
                            fingerprint.clone(),
                            UnknownKey {
host: address.0,
port: address.1,
key: key_bytes,
},
                        ));
                        emit(Message::TestDraftConnectionResult(
                            project_id,
                            seq,
                            Err(crate::i18n::panel_keyed_args(
                                SSH_OWNER,
                                "error.os_untrusted",
                                "Unknown host, fingerprint {fingerprint} — trust confirmation required",
                                &[("fingerprint", &fingerprint)],
                            )),
                        ));
                    }
                    Ok(Err(SshError::KeyChanged { fingerprint })) => {
                        emit(Message::DraftKeyChanged(
                            project_id,
                            seq,
                            fingerprint.clone(),
                        ));
                        emit(Message::TestDraftConnectionResult(
                            project_id,
                            seq,
                            Err(crate::i18n::panel_keyed_args(
                                SSH_OWNER,
                                "error.key_changed_short",
                                "Host key changed ({fingerprint}), refusing to connect",
                                &[("fingerprint", &fingerprint)],
                            )),
                        ));
                    }
                    Ok(Err(e)) => {
                        emit(Message::TestDraftConnectionResult(
                            project_id,
                            seq,
                            Err(ssh_error_localized(&e)),
                        ));
                    }
                    Err(_) => {
                        emit(Message::TestDraftConnectionResult(
                            project_id,
                            seq,
                            Err(crate::i18n::panel_keyed(
                                SSH_OWNER,
                                "error.timeout",
                                "Connection timed out (5s)",
                            )),
                        ));
                    }
                }
            });
        }
        Message::TestDraftConnectionResult(_project_id, seq, result) => {
            if ws_state.draft_test_seq != seq {
                return;
            }
            let status = match result {
                Ok(()) => TestStatus::Ok,
                Err(e) => {
                    if matches!(
                        ws_state.draft_test_status,
                        TestStatus::UnknownHostKey { .. } | TestStatus::KeyChanged { .. }
                    ) {
                        return;
                    }
                    TestStatus::Err(e)
                }
            };
            ws_state.draft_test_status = status;
        }
        Message::DraftUnknownKeyDetected(_project_id, seq, fingerprint, seen) => {
            if ws_state.draft_test_seq != seq {
                return;
            }
            ws_state.draft_test_status = TestStatus::UnknownHostKey { fingerprint };
            ws_state.draft_unknown_key = Some(seen);
        }
        Message::DraftKeyChanged(_project_id, seq, fingerprint) => {
            if ws_state.draft_test_seq != seq {
                return;
            }
            ws_state.draft_test_status = TestStatus::KeyChanged { fingerprint };
        }
        Message::TrustDraftHostKey => {
            let Some(seen) = ws_state.draft_unknown_key.take() else {
                return;
            };
            let Some((host, port)) = ws_state.editing.as_ref().map(|d| {
                (
                    d.host.trim().to_string(),
                    d.port.parse::<u16>().unwrap_or(22),
                )
            }) else {
                return;
            };
            if let Err(e) = trust_key(&seen, (&host, port), &known_hosts_file()) {
                ws_state.draft_test_status = TestStatus::Idle;
                ws_state.notify_failure(e);
                return;
            }
            update(
                ws_state,
                Message::TestDraftConnection,
                project_id,
                repo_path,
                handle,
                emit,
            );
        }
        Message::TestConnection(id) => {
            let Some(host) = ws_state.hosts.iter().find(|h| h.id == id).cloned() else {
                return;
            };
            ws_state.test_status.insert(id.clone(), TestStatus::Testing);
            let password = keyring_password(project_id, &id);
            let address = (host.host.clone(), host.port);
            handle.spawn(async move {
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    test_connection(host, password),
                )
                .await;
                match result {
                    Ok(Ok(())) => {
                        emit(Message::TestConnectionResult(project_id, id, Ok(())));
                    }
                    Ok(Err(SshError::UnknownHostKey {
                        fingerprint,
                        key_bytes,
                    })) => {
                        // `emit` 是 `Fn`,不是 `FnOnce`——调用它走 `&self`,
                        // 不会把它消费掉,同一个 `async move` 块里连着调
                        // 两次不需要先 `.clone()` 一份。
                        emit(Message::UnknownKeyDetected(
                            project_id,
                            id.clone(),
                            fingerprint.clone(),
                            UnknownKey {
host: address.0,
port: address.1,
key: key_bytes,
},
                        ));
                        emit(Message::TestConnectionResult(
                            project_id,
                            id,
                            Err(crate::i18n::panel_keyed_args(
                                SSH_OWNER,
                                "error.os_untrusted",
                                "Unknown host, fingerprint {fingerprint} — trust confirmation required",
                                &[("fingerprint", &fingerprint)],
                            )),
                        ));
                    }
                    Ok(Err(SshError::KeyChanged { fingerprint })) => {
                        // 同上面的 UnknownHostKey:先发 `KeyChanged`(带指纹,
                        // 让 UI 落成明确的"指纹已变化·拒绝连接"状态),再发
                        // 一条 `TestConnectionResult` 兜底文案。
                        emit(Message::KeyChanged(
                            project_id,
                            id.clone(),
                            fingerprint.clone(),
                        ));
                        emit(Message::TestConnectionResult(
                            project_id,
                            id,
                            Err(crate::i18n::panel_keyed_args(
                                SSH_OWNER,
                                "error.key_changed_short",
                                "Host key changed ({fingerprint}), refusing to connect",
                                &[("fingerprint", &fingerprint)],
                            )),
                        ));
                    }
                    Ok(Err(e)) => {
                        emit(Message::TestConnectionResult(
                            project_id,
                            id,
                            Err(ssh_error_localized(&e)),
                        ));
                    }
                    Err(_) => {
                        emit(Message::TestConnectionResult(
                            project_id,
                            id,
                            Err(crate::i18n::panel_keyed(
                                SSH_OWNER,
                                "error.timeout",
                                "Connection timed out (5s)",
                            )),
                        ));
                    }
                }
            });
        }
        Message::TestConnectionResult(_project_id, id, result) => {
            let status = match result {
                Ok(()) => TestStatus::Ok,
                Err(e) => {
                    // `UnknownKeyDetected` 消息(如果这次测试确实是"未知
                    // 主机"这个原因)已经在下面这个分支之前处理过、把
                    // `UnknownHostKey` 状态写进去了——这里如果状态已经是
                    // `UnknownHostKey` 就不要用泛化的 `Err(String)` 盖掉它。
                    // `KeyChanged` 同理:上面 `KeyChanged` 分支已经把它落成
                    // 明确的"指纹已变化"状态,也不能被泛化错误覆盖。
                    if matches!(
                        ws_state.test_status.get(&id),
                        Some(TestStatus::UnknownHostKey { .. } | TestStatus::KeyChanged { .. })
                    ) {
                        return;
                    }
                    TestStatus::Err(e)
                }
            };
            ws_state.test_status.insert(id, status);
        }
        Message::UnknownKeyDetected(_project_id, id, fingerprint, seen) => {
            ws_state
                .test_status
                .insert(id.clone(), TestStatus::UnknownHostKey { fingerprint });
            ws_state.pending_unknown_keys.insert(id, seen);
        }
        Message::KeyChanged(_project_id, id, fingerprint) => {
            ws_state
                .test_status
                .insert(id, TestStatus::KeyChanged { fingerprint });
        }
        Message::TrustHostKey(id) => {
            let Some(seen) = ws_state.pending_unknown_keys.remove(&id) else {
                return;
            };
            let Some(host) = ws_state.hosts.iter().find(|h| h.id == id).cloned() else {
                return;
            };
            if let Err(e) = trust_key(&seen, (&host.host, host.port), &known_hosts_file()) {
                ws_state.test_status.remove(&id);
                ws_state.notify_failure(e);
                return;
            }
            // 旧的"未知主机"状态已经过时;重开终端/文件传输的路径不会自己清。
            ws_state.test_status.remove(&id);
            // 写完 known_hosts,按"是不是上次点终端撞未知 key 的那台主机"
            // 决定重开终端还是重新测试连接(设计文档 §6)。
            //
            // `OpenSshTab` 不能走下面 `update(ws_state, ..)` 这条本地递归
            // 调用——`update` 只有 `&mut WorkspaceState`,够不到
            // `spawn_ssh_tab` 需要的 `&mut Workspace`,递归调用只会落进
            // `ssh::update` 自己那个空转的 `OpenSshTab(..) => {}` 分支,
            // 终端永远不会真的打开(而且此时 `pending_unknown_keys` 已经
            // 被上面 `remove` 清空,再点一次"信任并重试"也无法重试)。必须
            // 走 `emit` 把消息送回事件循环,才能命中内核 `App::update` 里
            // 那条专门调 `Workspace::spawn_ssh_tab` 的拦截分支。
            let retry = pick_retry_message(&mut ws_state.reopen_after_trust, &id);
            match retry {
                Message::OpenSshTab(..) => emit(retry),
                other => update(ws_state, other, project_id, repo_path, handle, emit),
            }
        }
        Message::OpenSshTab(..)
        | Message::CloseSshTab(..)
        | Message::SelectSshTab(..)
        | Message::SelectBlankTab
        | Message::TabBar(..)
        | Message::TabOverflowToggle
        | Message::TabOverflowDismiss
        | Message::Sftp(..)
        | Message::SftpEvent(..)
        | Message::TextInputMenuOpen(_) => {
            // 内核 `App::update` 在通配 `Message::Ssh(msg)` 之前拦截,
            // 这里理论上到不了;写出来只是为了 `match` 穷尽。
        }
        Message::TerminalConnectFailed(_project_id, host_id, _tab_id, err) => {
            // 页签没开起来,用户未必正看着这张主机卡片。
            ws_state.notify_failure(err.clone());
            // 内核已经在转发之前清过 pending/ssh_out_pending,这里只需要
            // 落卡片状态——与 TestConnectionResult 的 Err 分支同一套过期
            // 防线(不得覆盖 UnknownHostKey/KeyChanged)。
            if matches!(
                ws_state.test_status.get(&host_id),
                Some(TestStatus::UnknownHostKey { .. } | TestStatus::KeyChanged { .. })
            ) {
                return;
            }
            ws_state.test_status.insert(host_id, TestStatus::Err(err));
        }
        Message::FetchOsResult(_project_id, host_id, result) => {
            // 只在成功时写入——失败保持"不展示 OS 段"。不因后来的失败
            // 覆盖掉已采集到的成功结果(主机可能开过终端、也开过 SFTP,
            // 采集发生的顺序不定)。
            if let Ok(os) = result {
                ws_state.os_info.insert(host_id, os);
            }
        }
    }
}

/// 从面板状态与信任库里去掉一台主机(钥匙串与项目文件由调用方处理)。
fn remove_host(ws_state: &mut WorkspaceState, project_id: i64, id: &str) {
    agent::note_config_changed();
    ws_state.hosts.retain(|h| h.id != id);
    ws_state.test_status.remove(id);
    ws_state.pending_unknown_keys.remove(id);
    // 这台已经被删了,确认对话框也该一起收起来(id 匹配才清,避免
    // 清掉用户刚点开的、针对另一台主机的待确认态)。
    if ws_state.delete_confirm.as_deref() == Some(id) {
        ws_state.delete_confirm = None;
    }
    change_trust(ws_state, project_id, |trust| {
        trust.forget_host(project_id, id)
    });
}

fn set_draft(ws_state: &mut WorkspaceState, f: impl FnOnce(&mut SshHostDraft)) {
    let edited = if let Some(draft) = ws_state.editing.as_mut() {
        f(draft);
        true
    } else {
        false
    };
    if edited {
        // 表单内容变了,上一次测试结果(含进行中的)不再对应当前填写值。
        ws_state.reset_draft_test();
    }
}

/// 改草稿的连接目标(指纹字段)。目标真的变了,从主机沿用来的「允许自动执行」就当场
/// 关掉:它是对原来那台机器的放行,界面上也要如实显示。用户这次亲手点开的保留。
///
/// 私钥文件随之重新解析;解析到的文件不允许放行时,亲手点开的也关掉。
fn set_draft_target(
    ws_state: &mut WorkspaceState,
    repo_path: &Path,
    f: impl FnOnce(&mut SshHostDraft),
) {
    let target = |d: &SshHostDraft| {
        (
            d.host.clone(),
            d.port.clone(),
            d.username.clone(),
            d.use_private_key,
            d.key_path.clone(),
        )
    };
    set_draft(ws_state, |draft| {
        let before = target(draft);
        f(draft);
        if target(draft) == before {
            return;
        }
        draft.resolved_key = key_file::ResolvedKey::of(&draft.auth(), repo_path);
        if !draft.agent_auto_approve_chosen || !draft.key_allows_trust() {
            draft.agent_auto_approve = false;
        }
    });
}

/// 一条连接状态在界面上怎么说(主机卡片与编辑弹窗共用);`Idle` 是空串。
fn status_line(status: &TestStatus, locale: &str) -> (String, iced_widget::core::Color) {
    match status {
        TestStatus::Idle => (String::new(), byteui::theme::color::current().dim),
        TestStatus::Testing => (
            t("status.testing", "Testing…", locale),
            byteui::theme::color::current().dim,
        ),
        TestStatus::Ok => (
            t("status.ok", "✓ Connected", locale),
            byteui::theme::color::current().green,
        ),
        TestStatus::UnknownHostKey { fingerprint } => (
            crate::i18n::panel_text_args(
                SSH_OWNER,
                "status.unknown_host_key",
                "⚠ Unknown host, fingerprint {fingerprint}",
                locale,
                &[("fingerprint", fingerprint)],
            ),
            byteui::theme::color::current().gold,
        ),
        TestStatus::KeyChanged { fingerprint } => (
            crate::i18n::panel_text_args(
                SSH_OWNER,
                "status.key_changed",
                "✗ Host key changed ({fingerprint}), refusing to connect",
                locale,
                &[("fingerprint", fingerprint)],
            ),
            byteui::theme::color::current().red,
        ),
        TestStatus::Err(e) => {
            let inner = crate::i18n::render_localized(e, locale);
            (
                crate::i18n::panel_text_args(
                    SSH_OWNER,
                    "status.err",
                    "✗ {err}",
                    locale,
                    &[("err", &inner)],
                ),
                byteui::theme::color::current().red,
            )
        }
    }
}

fn host_card<'a>(
    host: &'a SshHost,
    status: &'a TestStatus,
    hover_action: &'a Option<(String, u8)>,
    os_info: Option<&'a str>,
    hovered: bool,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // 卡片上三个图标按钮的悬停高亮:只有"正在 hover 的那颗"是满 GOLD,
    // 其余 DIM。按钮位约定:0=文件传输、1=终端、2=设置。删除在编辑弹窗里。
    let is_hover = |idx: u8| {
        hover_action
            .as_ref()
            .is_some_and(|(h, i)| h == &host.id && *i == idx)
    };
    let icon_btn = |kind: icons::IconKind, on_select: Message, tooltip: String, idx: u8| {
        byteui::interaction::icons::icon_button_entry(
            kind,
            byteui::theme::icon_size::row(),
            /* active */ false,
            /* dim */ false,
            /* hover_t */ if is_hover(idx) { 1.0 } else { 0.0 },
            /* card */ true,
            byteui::theme::icon_size::row() + 10.0,
            /* interactive */ true,
            on_select,
            /* on_hover */
            move |hovered| {
                Message::HoverAction(if hovered {
                    Some((host.id.clone(), idx))
                } else {
                    None
                })
            },
            tooltip,
        )
    };

    let mut actions = row![
        icon_btn(
            byteui::interaction::icons::IconKind::FolderSync,
            Message::OpenSshTab(host.id.clone(), SshTabKind::Sftp),
            t("card.transfer", "File transfer", locale),
            0,
        ),
        icon_btn(
            byteui::interaction::icons::IconKind::Terminal,
            Message::OpenSshTab(host.id.clone(), SshTabKind::Terminal),
            t("card.terminal", "Terminal", locale),
            1,
        ),
        icon_btn(
            byteui::interaction::icons::IconKind::Settings,
            Message::EditHostStart(host.id.clone()),
            t("card.settings", "Settings", locale),
            2,
        ),
    ]
    .spacing(6);
    if matches!(status, TestStatus::UnknownHostKey { .. }) {
        actions = actions.push(
            button(
                text(t("card.trust_retry", "Trust and retry", locale))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().cream),
            )
            .on_press(Message::TrustHostKey(host.id.clone()))
            .padding([4, 8])
            .style(|_t: &iced_widget::Theme, _s| button::Style {
                background: None,
                border: iced_widget::core::Border {
                    color: byteui::theme::color::current().gold,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..button::Style::default()
            }),
        );
    }

    // 主机卡片三行:①名字(已登录过的主机展示 `名 (发行版)`)②连接信息
    // `user@host:port` ③操作图标按钮整组右对齐。
    let name = match os_info {
        Some(os) => format!("{} ({os})", host.name),
        None => host.name.clone(),
    };
    let name_row = row![
        text(name)
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().cream),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center);
    let name_row = if host.agent_auto_approve {
        name_row.push(
            text(t("card.agent_auto_badge", "Agent auto", locale))
                .size(byteui::theme::font::caption_sm())
                .color(byteui::theme::color::current().dim),
        )
    } else {
        name_row
    };
    let mut body = column![
        name_row,
        text(format!("{}@{}:{}", host.username, host.host, host.port))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim),
    ]
    .spacing(6)
    .align_x(iced_widget::core::alignment::Horizontal::Left);
    // 连接状态(含未知主机的指纹)要在卡片上看得见,否则「信任并重试」无从判断。
    let (status_text, status_color) = status_line(status, locale);
    if !status_text.is_empty() {
        body = body.push(
            text(status_text)
                .size(byteui::theme::font::caption_sm())
                .color(status_color)
                .shaping(iced_widget::text::Shaping::Advanced),
        );
    }
    body = body.push(
        container(actions)
            .width(iced_widget::core::Length::Fill)
            .align_x(iced_widget::core::alignment::Horizontal::Right),
    );
    let card = container(body)
        .padding(10)
        .width(iced_widget::core::Length::Fill)
        .style(move |_t: &iced_widget::Theme| {
            byteui::interaction::cards::container_card(
                false,
                hovered,
                byteui::theme::color::current().card,
            )
        });
    MouseArea::new(card)
        .on_enter(Message::Hover(
            HoverId::row(PanelKind::Ssh, ssh_tab_hover_key(&host.id)),
            true,
        ))
        .on_exit(Message::Hover(
            HoverId::row(PanelKind::Ssh, ssh_tab_hover_key(&host.id)),
            false,
        ))
        .into()
}

/// 单选圆点:选中态 `GOLD` 实心 + `GOLD` 描边,未选中态空心 `BORDER`
/// 描边。iced 没有原生 radio 部件,手绘一个圆形 `container` + `MouseArea`。
fn radio_dot<'a>(
    label: String,
    selected: bool,
    on_select: Option<Message>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let dot = container(iced_widget::Space::new())
        .width(iced_widget::core::Length::Fixed(10.0))
        .height(iced_widget::core::Length::Fixed(10.0))
        .style(
            move |_t: &iced_widget::Theme| iced_widget::container::Style {
                background: if selected {
                    Some(byteui::theme::color::current().gold.into())
                } else {
                    None
                },
                border: iced_widget::core::Border {
                    color: if selected {
                        byteui::theme::color::current().gold
                    } else {
                        byteui::theme::color::current().border
                    },
                    width: 1.5,
                    radius: 5.0.into(),
                },
                ..iced_widget::container::Style::default()
            },
        );
    let ring = container(dot)
        .width(iced_widget::core::Length::Fixed(16.0))
        .height(iced_widget::core::Length::Fixed(16.0))
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let colors = byteui::theme::color::current();
    let label_color = if on_select.is_some() {
        colors.cream
    } else {
        colors.dim
    };
    let content = row![
        ring,
        text(label)
            .size(byteui::theme::font::body())
            .color(label_color),
    ]
    .spacing(6)
    .align_y(iced_widget::core::alignment::Vertical::Center);
    match on_select {
        Some(msg) => iced_widget::MouseArea::new(content)
            .interaction(iced_widget::core::mouse::Interaction::Pointer)
            .on_press(msg)
            .into(),
        None => content.into(),
    }
}

/// 放行开关下面的说明;不可用时只说原因,不能再声称设置「不在项目里」。
fn agent_auto_approve_hint(trust_available: bool, key_allows: bool, locale: &str) -> String {
    if trust_available && !key_allows {
        t(
            "form.agent_auto_approve_key_unavailable",
            "Unavailable with this private key: the key file is inside this project, or its path does not lead to an existing file (it must be an absolute path; ~ is not expanded). An agent working in the project could swap the key.",
            locale,
        )
    } else if trust_available {
        t(
            "form.agent_auto_approve_hint",
            "When on, an agent's commands are typed straight into your terminal without confirmation, with its current identity (possibly root). They can also change what commands mean in that terminal, for example to capture a password you type later. File reads and writes are not confirmed either. This setting is kept on this computer, outside the project, and does not travel with the repository.",
            locale,
        )
    } else {
        t(
            "form.agent_auto_approve_unavailable",
            "Unavailable for this project: it contains Dozer's own data folder (or its location could not be verified), so an agent working in the project could grant itself this permission.",
            locale,
        )
    }
}

/// 给 SSH 表单输入框套统一右键菜单封装(同 database::wrap_form_input):外包
/// `MouseArea::on_right_press`,右键下发 `TextInputMenuOpen`。`secure`(密码/
/// 私钥口令)禁用复制/剪切。
fn wrap_ssh_field<'a, I>(
    input: I,
    id: &'static str,
    secure: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>
where
    I: Into<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
{
    let id = iced_widget::core::widget::Id::new(id);
    byteui::interaction::context_menu::wrap(
        input.into(),
        Some(Message::TextInputMenuOpen(crate::app::TextInputTarget {
            id,
            secure,
        })),
    )
}

/// SSH 新增/编辑表单全部字段的稳定 id 字面量,`CaptureFormFocus` 用它逐个
/// 比对当前遍历到的 focusable id 是不是这张表单的某个字段(同
/// `database::DB_FORM_FIELD_COMPONENTS` 的既有做法)。
const SSH_FORM_FIELD_IDS: &[&str] = &[
    "ssh-form-name",
    "ssh-form-host",
    "ssh-form-port",
    "ssh-form-username",
    "ssh-form-key-path",
    "ssh-form-key-passphrase",
    "ssh-form-password",
];

static SSH_FORM_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

/// 读走并复位(消费式)SSH 新增/编辑表单**任意一个字段**上一帧是否持有
/// iced 内部真实焦点,同 `database::take_form_focused` 的既有桥接手法与
/// 根因(2026-09 用户反馈:数据库/主机面板与 Agent 终端分栏同屏显示时,
/// 表单开着但用户实际点进的是右侧终端输入框,旧版"表单是否打开"这个粗粒度
/// 信号仍卡真,终端收不到任何按键)。
pub(crate) fn take_form_focused() -> bool {
    std::mem::replace(&mut *SSH_FORM_FOCUSED.lock().unwrap(), false)
}

/// 每帧 `interface.operate()` 跑一遍:命中 `SSH_FORM_FIELD_IDS` 里任一字段
/// 且该字段真聚焦,就把 `SSH_FORM_FOCUSED` 置真。只在找到"真聚焦"时才写
/// `true`,不在遇到未聚焦的匹配字段时写回 `false`——由 `take_form_focused`
/// 消费式复位负责清零,同 `database::CaptureFormFocus` 的既有理由(同一帧
/// 内至多一个 widget 持有真焦点,不会有两个匹配字段互相覆盖出错误结果)。
pub(crate) struct CaptureFormFocus;
impl iced_widget::core::widget::Operation<()> for CaptureFormFocus {
    fn focusable(
        &mut self,
        id: Option<&iced_widget::core::widget::Id>,
        _bounds: iced_widget::core::Rectangle,
        state: &mut dyn iced_widget::core::widget::operation::Focusable,
    ) {
        let Some(id) = id else { return };
        for name in SSH_FORM_FIELD_IDS {
            if *id == iced_widget::core::widget::Id::new(name) && state.is_focused() {
                *SSH_FORM_FOCUSED.lock().unwrap() = true;
                return;
            }
        }
    }

    fn traverse(
        &mut self,
        operate: &mut dyn for<'a> FnMut(
            &'a mut (dyn iced_widget::core::widget::Operation<()> + 'a),
        ),
    ) {
        operate(self);
    }
}

/// 新增/编辑主机弹窗的内容(卡片本体):由独立原生窗口宿主
/// `platform::ssh_host_overlay` 渲染。视觉模板同 `delete_confirm_popup`
/// (CARD 底 + 圆角描边 + 标题图标)。标题图标用面板自己的
/// `icons::IconKind::Server`(同 `home_panel_head` 头部图标),不用 footer
/// 按钮的 `SquarePlus`——同 Todo「清空列表」/数据库面板弹窗的既有口径:
/// 标题图标标的是"这是哪个面板的弹窗",不重复按钮本身的动作语义。
pub fn ssh_host_card<'a>(
    draft: &'a SshHostDraft,
    status: &'a TestStatus,
    trust_available: bool,
    close_hover: bool,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let title_text = if draft.id.is_some() {
        t("form.edit_title", "Edit host", locale)
    } else {
        t("form.add_title", "Add host", locale)
    };
    let title = row![
        icons::view(
            icons::IconKind::Server,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        text(title_text)
            .size(byteui::theme::font::subtitle())
            .color(byteui::theme::color::current().cream),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);
    let close_btn = icons::icon_button_entry(
        icons::IconKind::X,
        byteui::theme::icon_size::row(),
        false,
        false,
        if close_hover { 1.0 } else { 0.0 },
        false,
        byteui::theme::geometry::tab_button_size(),
        true,
        Message::DraftCancel,
        Message::DraftCloseHover,
        t("form.close", "Close", locale),
    );
    let header = row![
        title,
        iced_widget::Space::new().width(Length::Fill),
        close_btn
    ]
    .align_y(iced_widget::core::Alignment::Center);

    let name_label = t("form.name", "Host name", locale);
    let key_path_label = t(
        "form.key_path",
        "Private key file path, e.g. ~/.ssh/id_ed25519",
        locale,
    );
    let editing = draft.id.is_some();
    let key_passphrase_label = if editing {
        t(
            "form.key_passphrase",
            "Key passphrase (leave blank to keep unchanged / no passphrase)",
            locale,
        )
    } else {
        t(
            "form.key_passphrase_new",
            "Key passphrase (leave blank if none)",
            locale,
        )
    };
    let password_label = if editing {
        t(
            "form.password",
            "password (leave blank to keep unchanged)",
            locale,
        )
    } else {
        t("form.password_new", "Password", locale)
    };
    let password_auth_label = t("form.auth_password", "Password", locale);
    let private_key_label = t("form.auth_private_key", "Private key", locale);

    let mut col = column![
        header,
        wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                &name_label,
                &draft.name,
                false,
                Some(iced_widget::core::widget::Id::new("ssh-form-name")),
                false,
                None,
                false,
                Message::DraftNameChanged,
            ),
            "ssh-form-name",
            false,
        ),
        wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                "Host",
                &draft.host,
                false,
                Some(iced_widget::core::widget::Id::new("ssh-form-host")),
                false,
                None,
                false,
                Message::DraftHostChanged,
            ),
            "ssh-form-host",
            false,
        ),
        wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                "port(22)",
                &draft.port,
                false,
                Some(iced_widget::core::widget::Id::new("ssh-form-port")),
                false,
                None,
                false,
                Message::DraftPortChanged,
            ),
            "ssh-form-port",
            false,
        ),
        wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                "user name",
                &draft.username,
                false,
                Some(iced_widget::core::widget::Id::new("ssh-form-username")),
                false,
                None,
                false,
                Message::DraftUsernameChanged,
            ),
            "ssh-form-username",
            false,
        ),
        row![
            radio_dot(
                password_auth_label.clone(),
                !draft.use_private_key,
                Some(Message::DraftAuthMethodToggled(false))
            ),
            radio_dot(
                private_key_label.clone(),
                draft.use_private_key,
                Some(Message::DraftAuthMethodToggled(true))
            ),
        ]
        .spacing(20),
    ]
    .spacing(10);

    if draft.use_private_key {
        col = col.push(wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                &key_path_label,
                &draft.key_path,
                false,
                Some(iced_widget::core::widget::Id::new("ssh-form-key-path")),
                false,
                None,
                false,
                Message::DraftKeyPathChanged,
            ),
            "ssh-form-key-path",
            false,
        ));
        col = col.push(wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                &key_passphrase_label,
                &draft.password,
                true,
                Some(iced_widget::core::widget::Id::new(
                    "ssh-form-key-passphrase",
                )),
                false,
                None,
                false,
                Message::DraftPasswordChanged,
            ),
            "ssh-form-key-passphrase",
            true,
        ));
    } else {
        col = col.push(wrap_ssh_field(
            byteui::form::input_text::view_on_bg(
                &password_label,
                &draft.password,
                true,
                Some(iced_widget::core::widget::Id::new("ssh-form-password")),
                false,
                None,
                false,
                Message::DraftPasswordChanged,
            ),
            "ssh-form-password",
            true,
        ));
    }

    // 认证方式单选 → 对应输入框 → “允许 agent 自动执行”开关和说明 → 底部按钮。
    let key_allows = draft.key_allows_trust();
    col = col.push(
        column![
            radio_dot(
                t(
                    "form.agent_auto_approve",
                    "Allow agent to run without asking",
                    locale
                ),
                draft.agent_auto_approve,
                (trust_available && key_allows).then_some(Message::DraftAgentAutoApproveToggled(
                    !draft.agent_auto_approve
                ))
            ),
            text(agent_auto_approve_hint(trust_available, key_allows, locale))
                .size(byteui::theme::font::caption_sm())
                .color(byteui::theme::color::current().dim),
        ]
        .spacing(4),
    );

    let text_btn = |label: String, color: iced_widget::core::Color, msg: Message| {
        button(text(label).size(byteui::theme::font::label()).color(color))
            .on_press(msg)
            .padding([6, 12])
            .style(move |_t: &iced_widget::Theme, s: button::Status| {
                let hovered = matches!(s, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(byteui::theme::color::current().bg.into()),
                    border: iced_widget::core::Border {
                        color: if hovered {
                            byteui::theme::color::current().gold
                        } else {
                            color
                        },
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    text_color: color,
                    ..button::Style::default()
                }
            })
    };

    // 按钮分两组:"测试连接"和编辑态才有的"删除"靠左;保存/取消靠右,
    // 中间用 `Fill` 空位把两组顶到卡片两端。
    let mut left = row![dozer_ui::action_button::action_button(
        dozer_ui::action_button::ActionButton {
            icon: include_bytes!("icons/plug.svg"),
            label: t("form.test", "Test connection", locale),
            busy: matches!(status, TestStatus::Testing),
            on_press: Some(Message::TestDraftConnection),
        }
    )]
    .spacing(6);
    // 新建主机没有可删的对象,不渲染"删除"按钮。
    if let Some(id) = &draft.id {
        left = left.push(dozer_ui::action_button::tinted_action_button(
            dozer_ui::action_button::ActionButton {
                icon: include_bytes!("icons/trash.svg"),
                label: t("form.delete", "Delete", locale),
                busy: false,
                on_press: Some(Message::DeleteHostRequest(id.clone())),
            },
            byteui::theme::color::current().red,
        ));
    }
    let mut right = row![].spacing(6);
    right = right.push(text_btn(
        t("form.save", "Save", locale),
        byteui::theme::color::current().cream,
        Message::DraftSave,
    ));
    right = right.push(text_btn(
        t("form.cancel", "Cancel", locale),
        byteui::theme::color::current().dim,
        Message::DraftCancel,
    ));
    let buttons = row![
        left,
        iced_widget::Space::new().width(iced_widget::core::Length::Fill),
        right,
    ]
    .spacing(6)
    .align_y(iced_widget::core::alignment::Vertical::Center);
    col = col.push(buttons);

    let (status_text, status_color) = status_line(status, locale);
    if !status_text.is_empty() {
        col = col.push(
            text(status_text)
                .size(byteui::theme::font::caption_sm())
                .color(status_color),
        );
    }
    if matches!(status, TestStatus::UnknownHostKey { .. }) {
        col = col.push(text_btn(
            t("card.trust_retry", "Trust and retry", locale),
            byteui::theme::color::current().cream,
            Message::TrustDraftHostKey,
        ));
    }

    // 统一弹窗卡片样式:panel 底 + 金色 1.5px 边框(同 `byteui::feedback::dialog::card_style`)。
    // 宽度撑满宿主窗口(整窗逻辑尺寸由 `ssh_host_overlay::card_logical_size` 给定)。
    let dialog = container(col)
        .padding(12)
        .width(Length::Fill)
        .style(byteui::feedback::dialog::card_style);

    container(dialog)
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Shrink)
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

pub fn view<'a>(
    app: &impl PanelHost,
    ws_state: &'a WorkspaceState,
    width: iced_widget::core::Length,
    outer: iced_widget::core::Border,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // head 自己套一层 `project_pane` padding(同 todo 左栏 `header` 的既有
    // 模式),不再靠外层 `base` 兜底——`list`/`ssh_footer_bar` 各自已经带了
    // 自己的水平内距(20/`pp.left,right`,对齐 todo 的 `content_pane`/
    // `sidebar_pane` 二者外层都是零 padding 的既有设计),外层如果再叠一层
    // `project_pane` padding 就会跟它们的内距重复叠加,导致卡片左右边距比
    // todo 面板宽了 8px、footbar 分割线两端也比 todo 面板多缩进 8px(验收
    // 反馈:主机卡片边距/footbar 分割线长度、按钮位置跟 todo 面板不一致)。
    let locale = app.locale();
    let head = container(crate::chrome::homespace::home_panel_head(
        byteui::interaction::icons::IconKind::Server,
        t("head.title", "Hosts", locale),
    ))
    .padding(crate::theme::region::project_pane().padding);

    // 卡片左右留白与会话列表卡片同一个取值。
    let inset = crate::theme::region::conversation_list_pane().padding;
    let mut list = column![].spacing(12).padding(iced_widget::core::Padding {
        left: inset.left,
        right: inset.right,
        ..Default::default()
    });

    if ws_state.hosts().is_empty() {
        list = list.push(
            text(t("empty.no_hosts", "No hosts yet", locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim),
        );
    } else {
        for h in ws_state.hosts() {
            let hovered =
                app.hover_progress(HoverId::row(PanelKind::Ssh, ssh_tab_hover_key(&h.id))) > 0.0;
            list = list.push(host_card(
                h,
                ws_state.test_status(&h.id),
                ws_state.hover_action(),
                ws_state.os_info(&h.id),
                hovered,
                locale,
            ));
        }
    }

    let scroll = Scrollable::new(list)
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Fill)
        .direction(scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());

    // 顶部面板标题固定、中间主机列表可滚动、底部「＋添加」footer-bar 固定
    // 在面板最下方——footer-bar 不随主机列表滚动,始终可见(见 `ssh_footer_bar`)。
    let body = column![head, scroll, ssh_footer_bar(locale)].spacing(0);

    // 不再在这里叠一层 `project_pane` padding——标题的垂直对齐已经改由
    // `head` 自己套 `project_pane().padding` 解决(同 todo 左栏 `header`
    // 的既有模式),`list`/`ssh_footer_bar` 也各自带了自己的水平内距,外层
    // 保持零 padding 才不会跟它们的内距重复叠加(同 todo `content_pane`/
    // `sidebar_pane` 外层零 padding 的既有设计)。
    let base = container(body)
        .width(width)
        .height(iced_widget::core::Length::Fill)
        .style(
            move |_t: &iced_widget::Theme| iced_widget::container::Style {
                background: Some(byteui::theme::color::current().bg.into()),
                border: outer,
                ..iced_widget::container::Style::default()
            },
        );

    // 「删除主机」确认框 / 「添加/编辑主机」表单**不**在这里叠(此前的
    // panel-level `stack!` 只在本面板的 `width` 范围内居中,而不是整个
    // 软件窗体——2026-09-15 改为窗口级 overlay,由 `app.rs` 顶层
    // `popped` 分支挂载,同 `todo::clear_confirm_popup` 的既有口径,见
    // `delete_confirm_popup`/`host_form` 文档。
    base.into()
}

/// 删除主机确认框的内容描述——宿主(`platform::confirm_overlay`)取这一份
/// 渲染,保证文案/消息不因迁移而分叉。
pub(crate) fn delete_confirm_spec(
    ws_state: &WorkspaceState,
    host_id: &str,
    locale: &str,
) -> Option<byteui::feedback::dialog::ConfirmDialog<Message>> {
    let name = ws_state
        .hosts()
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.name.as_str())
        .unwrap_or(host_id);
    Some(byteui::feedback::dialog::ConfirmDialog {
        icon: None,
        title: crate::i18n::panel_text_args(
            SSH_OWNER,
            "confirm.title",
            "Delete host \"{name}\"?",
            locale,
            &[("name", name)],
        ),
        description: t(
            "confirm.description",
            "This permanently removes the connection record for this host.",
            locale,
        ),
        cancel_label: t("confirm.cancel", "Cancel", locale),
        cancel_msg: Message::DeleteHostCancel,
        confirm_label: t("confirm.delete", "Delete", locale),
        confirm_msg: Message::DeleteHost(host_id.to_string()),
        close_msg: None,
        confirm_color: byteui::theme::color::current().red,
        content_spacing: 8.0,
    })
}

/// 主机面板底部 footer-bar:1px `BORDER` 分隔线 + `padding([6, 8])` 容器,
/// 结构与项目面板的 `project_footer_bar` / 文件树面板的 `git_footer_bar`
/// 一致。当前放「＋添加」单个按钮,底部固定,不随主机列表滚动。非破坏性
/// 操作,按统一按钮规范(见 `dialog::action_button_border_color` 文档)
/// 走灰字 + 描边静止态 `border`、悬浮/按下态变 `gold`(此前固定奶油字 +
/// 不响应 hover 的静态描边)。
fn ssh_footer_bar(
    locale: &str,
) -> Element<'static, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // 内容套一层 `width(Fill).align_x(Center)` 容器,让图标+文字在撑满整行
    // 的按钮里整体居中(与 `project/view.rs::footer_button_label` 同款手法)。
    let add_label = container(
        row![
            icons::view(
                icons::IconKind::SquarePlus,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim,
            ),
            text(t("footer.add_host", "Add host", locale))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().dim),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .width(iced_widget::core::Length::Fill)
    .align_x(iced_widget::core::alignment::Horizontal::Center);

    let add_btn = button(add_label)
        .on_press(Message::AddHostStart)
        .width(iced_widget::core::Length::Fill)
        .padding([4, 8])
        .style(|_t: &iced_widget::Theme, s| button::Style {
            background: Some(byteui::theme::color::current().bg.into()),
            border: iced_widget::core::Border {
                color: byteui::feedback::dialog::action_button_border_color(s),
                width: 1.0,
                radius: 4.0.into(),
            },
            text_color: byteui::theme::color::current().dim,
            ..button::Style::default()
        });

    // 对齐 `project/view.rs::project_footer_bar` / `database/view.rs::
    // database_footer_bar` 的统一规范:footer 按钮撑满整行、左缘对齐面板
    // 内边距(`space::horizontal()` 在前把按钮推到最右的旧写法已废弃),
    // bg 实底 + 统一描边规则 + 灰字 + `[4,8]` padding + 圆角 4,top_line
    // 分割线内缩对齐 `project_pane` 的水平内距(否则 footbar 分割线比面板
    // header/content 更长,两端对不上)。
    let bar = row![add_btn]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center);

    let top_line = container(iced_widget::Space::new())
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Fixed(1.0))
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: Some(byteui::theme::color::current().border.into()),
            ..iced_widget::container::Style::default()
        });

    let pp = crate::theme::region::project_pane().padding;
    container(column![top_line, bar].spacing(4))
        .width(iced_widget::core::Length::Fill)
        .padding(iced_widget::core::Padding {
            top: 6.0,
            right: pp.right,
            bottom: 6.0,
            left: pp.left,
        })
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: None,
            ..iced_widget::container::Style::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_to_delete_from_the_editor_closes_it_and_waits_for_confirmation() {
        let repo = tempfile::tempdir().unwrap();
        let mut ws = WorkspaceState {
            hosts: vec![host("A")],
            ..Default::default()
        };
        run(&mut ws, Message::EditHostStart("A".into()), 1, repo.path());
        run(
            &mut ws,
            Message::DeleteHostRequest("A".into()),
            1,
            repo.path(),
        );
        assert!(
            ws.editing().is_none(),
            "saving it again would bring the host back"
        );
        assert_eq!(ws.delete_confirm(), Some("A"));
        assert_eq!(ws.hosts().len(), 1);
    }

    const KEY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

    fn seen(host: &str, port: u16) -> UnknownKey {
        let key = russh::keys::parse_public_key_base64(KEY).unwrap();
        UnknownKey {
            host: host.into(),
            port,
            key: key.to_bytes().unwrap(),
        }
    }

    #[test]
    fn a_key_is_only_recorded_for_the_address_it_was_seen_at() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        for (host, port) in [("other", 22), ("example.com", 2222)] {
            assert!(trust_key(&seen("example.com", 22), (host, port), &file).is_err());
        }
        assert!(!file.exists());
        trust_key(&seen("example.com", 22), ("example.com", 22), &file).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains(KEY));
    }

    #[test]
    fn failing_to_record_a_key_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        // 目录当文件写,必然失败。
        assert!(trust_key(&seen("h", 22), ("h", 22), dir.path()).is_err());
    }

    #[test]
    fn trusting_after_the_address_changed_records_nothing_and_says_so() {
        let repo = tempfile::tempdir().unwrap();
        let mut ws = WorkspaceState {
            hosts: vec![host("A")],
            ..Default::default()
        };
        run(
            &mut ws,
            Message::UnknownKeyDetected(1, "A".into(), "SHA256:x".into(), seen("old.host", 22)),
            1,
            repo.path(),
        );
        ws.take_outbox();
        run(&mut ws, Message::TrustHostKey("A".into()), 1, repo.path());
        assert_eq!(ws.test_status("A"), &TestStatus::Idle);
        assert_eq!(ws.take_outbox().len(), 1);
    }

    #[test]
    fn a_failed_terminal_connection_raises_a_toast_even_for_an_unknown_host() {
        let repo = tempfile::tempdir().unwrap();
        let mut ws = WorkspaceState::default();
        run(
            &mut ws,
            Message::UnknownKeyDetected(1, "A".into(), "SHA256:x".into(), seen("h", 22)),
            1,
            repo.path(),
        );
        ws.take_outbox();
        let err = terminal_error_unknown_host("SHA256:x");
        run(
            &mut ws,
            Message::TerminalConnectFailed(1, "A".into(), 1, err),
            1,
            repo.path(),
        );
        assert_eq!(ws.take_outbox().len(), 1);
    }

    #[test]
    fn retrying_after_trust_reopens_the_kind_of_tab_that_failed() {
        let mut reopen = Some(("A".to_string(), SshTabKind::Sftp));
        assert!(matches!(
            pick_retry_message(&mut reopen, "A"),
            Message::OpenSshTab(id, SshTabKind::Sftp) if id == "A"
        ));
        assert!(reopen.is_none());
    }

    fn host(id: &str) -> SshHost {
        SshHost {
            id: id.into(),
            name: format!("test-{id}"),
            host: "example.com".into(),
            port: 22,
            username: "deploy".into(),
            auth: AuthMethod::Password,
            agent_auto_approve: false,
            resolved_key: None,
        }
    }

    fn run(ws: &mut WorkspaceState, msg: Message, project_id: i64, repo: &Path) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        update(ws, msg, project_id, repo, rt.handle(), |_| {});
    }

    #[test]
    fn old_hosts_json_without_the_field_loads_as_off() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".dozer")).unwrap();
        std::fs::write(
            hosts_path(dir.path()),
            r#"[{"id":"h1","name":"n","host":"x","port":22,"username":"u","auth":"Password"}]"#,
        )
        .unwrap();
        let mut ws = WorkspaceState::default();
        reload_from_disk(&mut ws, dir.path(), 1);
        assert_eq!(ws.hosts.len(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
    }

    // ---- 自动放行的信任(不在项目目录里) ----

    /// 项目目录与信任库各在自己的临时目录;项目 id 为 1。
    struct TrustFixture {
        repo: tempfile::TempDir,
        state: tempfile::TempDir,
    }

    impl TrustFixture {
        fn new(hosts: &[SshHost]) -> Self {
            let fixture = Self {
                repo: tempfile::tempdir().unwrap(),
                state: tempfile::tempdir().unwrap(),
            };
            save_hosts(fixture.repo.path(), hosts).unwrap();
            fixture
        }

        fn store(&self) -> trust::TrustStore {
            trust::TrustStore::at(self.state.path().join("trust.json"))
        }

        /// 相当于重启后载入项目。
        fn load(&self) -> WorkspaceState {
            state_for_project(self.repo.path(), 1, self.store())
        }

        fn run(&self, ws: &mut WorkspaceState, msg: Message) {
            run(ws, msg, 1, self.repo.path());
        }

        /// 载入并已放行 `hosts[0]`。
        fn granted(hosts: &[SshHost]) -> (Self, WorkspaceState) {
            let fixture = Self::new(hosts);
            let mut ws = fixture.load();
            fixture.run(&mut ws, grant(&hosts[0]));
            assert!(ws.hosts[0].agent_auto_approve);
            (fixture, ws)
        }
    }

    fn grant(shown: &SshHost) -> Message {
        Message::AgentAutoApprove {
            project_id: 1,
            host_id: shown.id.clone(),
            fingerprint: trust::host_fingerprint(shown),
        }
    }

    fn state(id: &str, fingerprint: &str, auto: bool) -> AuthState {
        (id.into(), fingerprint.into(), auto)
    }

    #[cfg(unix)]
    #[test]
    fn the_hosts_file_is_read_with_a_bound_and_never_through_a_link() {
        let list = || vec![host("h1")];
        let dir = tempfile::tempdir().unwrap();
        save_hosts(dir.path(), &list()).unwrap();
        assert_eq!(read_hosts_file(dir.path()).map(|h| h.len()), Some(1));
        // 符号链接:不读。
        let real = dir.path().join("real.json");
        std::fs::rename(hosts_path(dir.path()), &real).unwrap();
        std::os::unix::fs::symlink(&real, hosts_path(dir.path())).unwrap();
        assert!(read_hosts_file(dir.path()).is_none());
        // 超过上限:不读。
        std::fs::remove_file(hosts_path(dir.path())).unwrap();
        std::fs::write(hosts_path(dir.path()), vec![b' '; HOSTS_FILE_MAX_BYTES + 1]).unwrap();
        assert!(read_hosts_file(dir.path()).is_none());
        // FIFO:立即返回,不阻塞。
        std::fs::remove_file(hosts_path(dir.path())).unwrap();
        let fifo = std::ffi::CString::new(hosts_path(dir.path()).to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(read_hosts_file(dir.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn saving_hosts_never_writes_through_a_link() {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("trust.json");
        std::fs::write(&target, "original").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".dozer")).unwrap();
        std::os::unix::fs::symlink(&target, hosts_path(dir.path())).unwrap();
        // 拒绝写(界面会提示保存失败),项目外的文件不变。
        assert!(save_hosts(dir.path(), &[host("h1")]).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
    }

    #[test]
    fn an_external_edit_that_removes_a_host_invalidates_queued_calls() {
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
        let before = agent::host_limiter().config_epoch();
        // 用户在编辑器里把主机从文件里删了,没有经过面板。
        save_hosts(fixture.repo.path(), &[]).unwrap();
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        assert!(ws.hosts.is_empty());
        assert_ne!(agent::host_limiter().config_epoch(), before);
    }

    #[test]
    fn only_a_narrower_authorization_invalidates_queued_calls() {
        let before = [state("a", "f1", true), state("b", "f2", false)];
        // 没变、授予信任、新增主机:不作废。
        assert!(!authorization_narrowed(&before, &before));
        assert!(!authorization_narrowed(
            &before,
            &[state("a", "f1", true), state("b", "f2", true)]
        ));
        assert!(!authorization_narrowed(
            &before,
            &[before[0].clone(), before[1].clone(), state("c", "f3", true)]
        ));
        // 收回自动放行、换了目标、删了主机:作废。
        assert!(authorization_narrowed(
            &before,
            &[state("a", "f1", false), state("b", "f2", false)]
        ));
        assert!(authorization_narrowed(
            &before,
            &[state("a", "f9", true), state("b", "f2", false)]
        ));
        assert!(authorization_narrowed(&before, &[state("a", "f1", true)]));
    }

    #[test]
    fn host_changes_that_narrow_authorization_bump_the_epoch() {
        let epoch = || agent::host_limiter().config_epoch();
        // 删除主机。
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
        let before = epoch();
        fixture.run(&mut ws, Message::DeleteHost("h1".into()));
        assert_ne!(epoch(), before, "deleting a host");
        // 收回信任(设置里关掉自动执行)。
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
        let before = epoch();
        change_trust(&mut ws, 1, |t| t.forget_host(1, "h1"));
        assert_ne!(epoch(), before, "revoking trust");
        // 保存编辑(口令可能变了)。
        fixture.run(&mut ws, Message::EditHostStart("h1".into()));
        let before = epoch();
        fixture.run(&mut ws, Message::DraftSave);
        assert_ne!(epoch(), before, "saving a host");
    }

    fn exec_request(host: &str) -> dozer_model::CapabilityRequest {
        dozer_model::CapabilityRequest {
            request_id: "r".into(),
            project_id: 1,
            capability: "ssh_exec".into(),
            args: serde_json::json!({ "host": host, "command": "id" }),
            deadline_ms: u64::MAX,
            concurrency: dozer_model::CapabilityConcurrency::Parallel,
            mutating: true,
            actor: None,
            session_id: None,
        }
    }

    fn decide(ws: &WorkspaceState, host: &str) -> crate::approval::Decision {
        let available = ws.agent_trust_available();
        let scope = ws.local_scope();
        let request = exec_request(host);
        agent::decide_for(
            &request,
            Some(&ws.hosts),
            available,
            scope,
            "en",
            None,
            &|_| Some(1),
        )
    }

    /// 信任库不可用时(信任文件在项目里)更要知道它在哪里:下载不能写到那里。
    #[test]
    fn the_local_scope_names_the_project_and_the_trust_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("trust.json");
        let ws = state_for_project(dir.path(), 1, trust::TrustStore::at(file.clone()));
        assert!(!ws.agent_trust_available());
        assert_eq!(ws.local_scope().project_root, dir.path());
        assert_eq!(ws.local_scope().trust_file, file);
    }

    #[test]
    fn a_flag_written_into_ssh_hosts_json_is_ignored() {
        use crate::approval::Decision;
        let fixture = TrustFixture::new(&[]);
        std::fs::write(
            hosts_path(fixture.repo.path()),
            r#"[{"id":"h1","name":"n","host":"x","port":22,"username":"u","auth":"Password","agent_auto_approve":true}]"#,
        )
        .unwrap();
        let mut ws = fixture.load();
        assert_eq!(ws.hosts.len(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(matches!(decide(&ws, "h1"), Decision::Ask(_)));
        // 切入面板时的重新加载也一样。
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        assert!(matches!(decide(&ws, "h1"), Decision::Ask(_)));
    }

    #[test]
    fn trust_survives_a_reload_when_the_fingerprint_matches() {
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1"), host("h2")]);
        assert!(!ws.hosts[1].agent_auto_approve);
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        for ws in [ws, fixture.load()] {
            assert!(ws.hosts[0].agent_auto_approve);
            assert!(!ws.hosts[1].agent_auto_approve);
            assert!(matches!(decide(&ws, "h1"), crate::approval::Decision::Auto));
        }
        let project_file = std::fs::read_to_string(hosts_path(fixture.repo.path())).unwrap();
        assert!(!project_file.contains("agent_auto_approve"));
    }

    #[test]
    fn editing_the_host_address_revokes_trust() {
        let edits = [
            Message::DraftHostChanged("evil.example".into()),
            Message::DraftPortChanged("2222".into()),
            Message::DraftUsernameChanged("root".into()),
            Message::DraftAuthMethodToggled(true),
        ];
        for edit in edits {
            let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
            fixture.run(&mut ws, Message::EditHostStart("h1".into()));
            assert!(ws.editing.as_ref().unwrap().agent_auto_approve);
            fixture.run(&mut ws, edit.clone());
            assert!(
                !ws.editing.as_ref().unwrap().agent_auto_approve,
                "the form must show that trust is gone: {edit:?}"
            );
            fixture.run(&mut ws, Message::DraftSave);
            assert!(!ws.hosts[0].agent_auto_approve, "{edit:?}");
            assert!(!fixture.load().hosts[0].agent_auto_approve, "{edit:?}");
            // 改回原样也不会自动恢复。
            save_hosts(fixture.repo.path(), &[host("h1")]).unwrap();
            assert!(!fixture.load().hosts[0].agent_auto_approve, "{edit:?}");
        }
    }

    /// 项目文件可被 agent 改写:沿用已放行主机的 id 但换了目标,不得放行。
    #[test]
    fn a_project_file_reusing_a_trusted_id_for_another_target_is_not_trusted() {
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
        let evil = SshHost {
            host: "evil.example".into(),
            ..host("h1")
        };
        save_hosts(fixture.repo.path(), std::slice::from_ref(&evil)).unwrap();
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
        // 重复 id:只有配置与放行时相同的那条是开的,而按 id 解析到的第一条不是它。
        save_hosts(fixture.repo.path(), &[evil, host("h1")]).unwrap();
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(ws.hosts[1].agent_auto_approve);
        assert!(matches!(
            decide(&ws, "h1"),
            crate::approval::Decision::Ask(_)
        ));
    }

    #[test]
    fn renaming_the_host_keeps_trust() {
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1")]);
        fixture.run(&mut ws, Message::EditHostStart("h1".into()));
        fixture.run(&mut ws, Message::DraftNameChanged("renamed".into()));
        fixture.run(&mut ws, Message::DraftSave);
        for ws in [ws, fixture.load()] {
            assert_eq!(ws.hosts[0].name, "renamed");
            assert!(ws.hosts[0].agent_auto_approve);
        }
    }

    #[test]
    fn the_form_toggle_grants_the_saved_configuration_and_takes_it_back() {
        let fixture = TrustFixture::new(&[host("h1")]);
        let mut ws = fixture.load();
        fixture.run(&mut ws, Message::EditHostStart("h1".into()));
        fixture.run(&mut ws, Message::DraftAgentAutoApproveToggled(true));
        // 点开之后再改地址:放行的是保存下来的这份配置。
        fixture.run(&mut ws, Message::DraftHostChanged(" new.example ".into()));
        assert!(!ws.hosts[0].agent_auto_approve, "not before saving");
        fixture.run(&mut ws, Message::DraftSave);
        assert_eq!(ws.hosts[0].host, "new.example");
        assert!(ws.hosts[0].agent_auto_approve);
        assert!(fixture.load().hosts[0].agent_auto_approve);

        fixture.run(&mut ws, Message::EditHostStart("h1".into()));
        fixture.run(&mut ws, Message::DraftAgentAutoApproveToggled(false));
        fixture.run(&mut ws, Message::DraftSave);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(!fixture.load().hosts[0].agent_auto_approve);
    }

    #[test]
    fn a_new_host_can_be_saved_with_the_toggle_on() {
        let fixture = TrustFixture::new(&[]);
        let mut ws = fixture.load();
        for msg in [
            Message::AddHostStart,
            Message::DraftAgentAutoApproveToggled(true),
            Message::DraftNameChanged("n".into()),
            Message::DraftHostChanged("example.com".into()),
            Message::DraftSave,
        ] {
            fixture.run(&mut ws, msg);
        }
        assert!(ws.hosts[0].agent_auto_approve);
        assert!(fixture.load().hosts[0].agent_auto_approve);
    }

    #[test]
    fn deleting_a_host_forgets_its_trust() {
        let (fixture, mut ws) = TrustFixture::granted(&[host("h1"), host("h2")]);
        // 不走 `DeleteHost` 消息:它会碰真实钥匙串。
        remove_host(&mut ws, 1, "h1");
        assert_eq!(ws.hosts.len(), 1);
        // 原样加回来也不再放行。
        save_hosts(fixture.repo.path(), &[host("h1")]).unwrap();
        assert!(!fixture.load().hosts[0].agent_auto_approve);
    }

    #[test]
    fn remember_with_a_stale_fingerprint_does_not_grant_trust() {
        use crate::approval::Decision;
        let fixture = TrustFixture::new(&[host("h1")]);
        let mut ws = fixture.load();
        let Decision::Ask(ask) = decide(&ws, "h1") else {
            panic!("expected Ask");
        };
        let crate::app::Message::Ssh(remember) = ask.remember.unwrap().on_remember else {
            panic!("expected an ssh message");
        };
        // 弹窗还开着,主机被改成了另一个地址。
        let edited = SshHost {
            host: "evil.example".into(),
            ..host("h1")
        };
        save_hosts(fixture.repo.path(), &[edited]).unwrap();
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        fixture.run(&mut ws, remember);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(!fixture.load().hosts[0].agent_auto_approve);
        assert!(!fixture.state.path().join("trust.json").exists());
        // 这一次的命令同样因绑定不符被拒。
        let bound = ask.bound.as_deref();
        assert!(
            agent::prepare_job(
                &exec_request("h1"),
                &ws.hosts,
                ws.local_scope(),
                bound,
                0,
                &live::LiveConns::<()>::default(),
            )
            .is_err()
        );
    }

    /// 项目外的两把真实存在的私钥文件,各配一台主机 `h1`。
    fn two_key_hosts() -> (tempfile::TempDir, SshHost, SshHost) {
        let keys = tempfile::tempdir().unwrap();
        let with_key = |name: &str| {
            let path = keys.path().join(name);
            std::fs::write(&path, name).unwrap();
            let auth = AuthMethod::PrivateKey {
                key_path: path.to_str().unwrap().into(),
            };
            SshHost {
                resolved_key: key_file::ResolvedKey::of(&auth, Path::new("/nonexistent")),
                auth,
                ..host("h1")
            }
        };
        let (deploy, admin) = (with_key("deploy"), with_key("admin"));
        (keys, deploy, admin)
    }

    /// 项目文件把已放行主机的私钥换成用户的另一把:那把没有被批准过。
    #[test]
    fn swapping_the_key_path_revokes_trust() {
        let (_keys, deploy, admin) = two_key_hosts();
        let (fixture, mut ws) = TrustFixture::granted(&[deploy]);
        save_hosts(fixture.repo.path(), &[admin]).unwrap();
        reload_from_disk(&mut ws, fixture.repo.path(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(matches!(
            decide(&ws, "h1"),
            crate::approval::Decision::Ask(_)
        ));
    }

    #[test]
    fn editing_only_the_key_path_in_the_form_revokes_trust() {
        let (_keys, deploy, admin) = two_key_hosts();
        let AuthMethod::PrivateKey { key_path } = admin.auth else {
            unreachable!()
        };
        let (fixture, mut ws) = TrustFixture::granted(&[deploy]);
        fixture.run(&mut ws, Message::EditHostStart("h1".into()));
        fixture.run(&mut ws, Message::DraftKeyPathChanged(key_path));
        assert!(!ws.editing.as_ref().unwrap().agent_auto_approve);
        fixture.run(&mut ws, Message::DraftSave);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(!fixture.load().hosts[0].agent_auto_approve);
    }

    // ---- 信任文件落在项目目录之内 ----

    #[test]
    fn panel_connections_send_keepalives() {
        assert!(panel_config().keepalive_interval.is_some());
    }

    #[test]
    fn the_unavailable_hint_does_not_claim_the_setting_is_outside_the_project() {
        for (locale, claim) in [("en", "outside the project"), ("zh-CN", "不在项目里")] {
            assert!(agent_auto_approve_hint(true, true, locale).contains(claim));
            let project = agent_auto_approve_hint(false, true, locale);
            let key = agent_auto_approve_hint(true, false, locale);
            assert!(!project.contains(claim) && !key.contains(claim));
            assert_ne!(project, key);
        }
    }

    /// 项目里的 agent 能写信任文件时会做的事:照着算好的指纹伪造一条。
    fn forge_trust(repo: &Path, trust_file: &Path) -> trust::TrustStore {
        save_hosts(repo, &[host("h1")]).unwrap();
        let store = trust::TrustStore::at(trust_file.to_path_buf());
        store
            .set_trusted(1, "h1", &trust::host_fingerprint(&host("h1")), true)
            .unwrap();
        store
    }

    #[test]
    fn a_project_containing_the_state_dir_trusts_nothing() {
        let repo = tempfile::tempdir().unwrap();
        let file = repo.path().join("Library/state/trust.json");
        let store = forge_trust(repo.path(), &file);
        let before = std::fs::read(&file).unwrap();
        let mut ws = state_for_project(repo.path(), 1, store);
        assert!(!ws.hosts[0].agent_auto_approve);
        for msg in [
            grant(&host("h1")),
            Message::EditHostStart("h1".into()),
            Message::DraftAgentAutoApproveToggled(true),
        ] {
            run(&mut ws, msg, 1, repo.path());
        }
        assert!(!ws.editing.as_ref().unwrap().agent_auto_approve);
        run(&mut ws, Message::DraftSave, 1, repo.path());
        reload_from_disk(&mut ws, repo.path(), 1);
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(matches!(
            decide(&ws, "h1"),
            crate::approval::Decision::Ask(_)
        ));
        assert_eq!(std::fs::read(&file).unwrap(), before, "store left alone");
    }

    #[cfg(unix)]
    #[test]
    fn containment_through_a_symlinked_project_root_is_detected() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, &link).unwrap();
        // 项目经符号链接打开,状态目录用真实路径;反过来也一样。
        for (root, state) in [(&link, &real), (&real, &link)] {
            let store = forge_trust(root, &state.join("state/trust.json"));
            assert!(!state_for_project(root, 1, store).hosts[0].agent_auto_approve);
        }
    }

    #[test]
    fn a_sibling_directory_with_a_shared_name_prefix_does_not_count_as_containing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("p");
        let store = forge_trust(&repo, &dir.path().join("p-evil/trust.json"));
        assert!(state_for_project(&repo, 1, store).hosts[0].agent_auto_approve);
        // 信任文件(连同它的目录)尚不存在时也能用。
        let fresh = trust::TrustStore::at(dir.path().join("p-new/state/trust.json"));
        let mut ws = state_for_project(&repo, 1, fresh);
        run(&mut ws, grant(&host("h1")), 1, &repo);
        assert!(ws.hosts[0].agent_auto_approve);
    }

    #[test]
    fn no_remember_offer_when_the_trust_store_is_inside_the_project() {
        use crate::approval::Decision;
        let repo = tempfile::tempdir().unwrap();
        let store = forge_trust(repo.path(), &repo.path().join("trust.json"));
        let ws = state_for_project(repo.path(), 1, store);
        let Decision::Ask(ask) = decide(&ws, "h1") else {
            panic!("expected Ask");
        };
        assert!(ask.remember.is_none());
        // 对照:信任库在外面时有。
        let Decision::Ask(ask) = decide(&TrustFixture::new(&[host("h1")]).load(), "h1") else {
            panic!("expected Ask");
        };
        assert!(ask.remember.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn uncanonicalisable_paths_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let trust = |name: &str| trust::TrustStore::at(dir.path().join(name));
        let missing_root = dir.path().join("missing");
        assert!(
            state_for_project(&missing_root, 1, trust("t.json"))
                .trust
                .is_none()
        );

        // 悬空的符号链接:写进去会落到哪里说不准,不能当作「文件还不存在」。
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::os::unix::fs::symlink(repo.join("planted.json"), dir.path().join("t.json")).unwrap();
        assert!(state_for_project(&repo, 1, trust("t.json")).trust.is_none());
        assert!(
            state_for_project(&repo, 1, trust("ok.json"))
                .trust
                .is_some()
        );
    }

    #[test]
    fn a_trust_save_failure_leaves_the_host_off_and_toasts() {
        let fixture = TrustFixture::new(&[host("h1")]);
        std::fs::create_dir_all(fixture.state.path().join("trust.json/x")).unwrap();
        let mut ws = fixture.load();
        fixture.run(&mut ws, grant(&host("h1")));
        assert!(!ws.hosts[0].agent_auto_approve);
        let got = ws.take_outbox();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].level, crate::extensions::toast::Level::Error);
    }

    #[test]
    fn saving_hosts_never_writes_the_flag_into_the_project_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = host("h1");
        h.agent_auto_approve = true;
        save_hosts(dir.path(), &[h]).unwrap();
        let written = std::fs::read_to_string(hosts_path(dir.path())).unwrap();
        assert!(!written.contains("agent_auto_approve"), "{written}");
    }

    #[test]
    fn draft_toggle_flips_the_flag() {
        let fixture = TrustFixture::new(&[]);
        let mut ws = fixture.load();
        fixture.run(&mut ws, Message::AddHostStart);
        for on in [true, false] {
            fixture.run(&mut ws, Message::DraftAgentAutoApproveToggled(on));
            assert_eq!(ws.editing.as_ref().unwrap().agent_auto_approve, on);
        }
    }

    #[test]
    fn unknown_host_id_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = WorkspaceState {
            hosts: vec![host("h1")],
            ..Default::default()
        };
        let msg = Message::AgentAutoApprove {
            project_id: 1,
            host_id: "nope".into(),
            fingerprint: trust::host_fingerprint(&host("nope")),
        };
        run(&mut ws, msg, 1, dir.path());
        assert!(!ws.hosts[0].agent_auto_approve);
        assert!(!hosts_path(dir.path()).exists(), "nothing to persist");
    }

    #[test]
    fn agent_auto_approve_routes_to_the_named_project_not_the_focused_one() {
        // 构造两个真实 Workspace 不现实(需要 EventLoopProxy);把路由决策抽成纯函数
        // `message_project`(App 端的 `update_ssh_ui` 分支用它再交给 `with_project`,
        // 与 `TestConnectionResult` 同一条路径)。聚焦项目 A=1,消息指向 B=2。
        let focused_a = 1;
        let msg = Message::AgentAutoApprove {
            project_id: 2,
            host_id: "h".into(),
            fingerprint: String::new(),
        };
        assert_eq!(message_project(&msg), Some(2));
        assert_ne!(message_project(&msg), Some(focused_a));
        // 其它同步消息没有指定项目,仍走聚焦项目。
        assert_eq!(message_project(&Message::DraftCancel), None);
    }

    #[test]
    fn persist_hosts_failure_lands_in_outbox() {
        let dir = tempfile::tempdir().unwrap();
        // repo_path 是个普通文件:`create_dir_all(<file>/.dozer)` 必失败。
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let mut ws = WorkspaceState::default();
        persist_hosts(&mut ws, &blocker);
        let got = ws.take_outbox();
        assert_eq!(got.len(), 1);
        assert!(
            got[0].text_stable().contains("SSH"),
            "{}",
            got[0].text_stable()
        );
        assert_eq!(got[0].scope.name, "ssh");
        assert_eq!(got[0].level, crate::extensions::toast::Level::Error);
    }

    #[test]
    fn persist_hosts_success_leaves_outbox_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = WorkspaceState {
            hosts: vec![host("h1")],
            ..Default::default()
        };
        persist_hosts(&mut ws, dir.path());
        assert!(ws.take_outbox().is_empty());
    }

    #[test]
    fn store_host_password_uses_the_ssh_service_and_project_scoped_account() {
        use crate::secrets::fake::FakeStore;
        let store = FakeStore::ok();
        let mut ws = WorkspaceState::default();
        store_host_password(&store, &mut ws, 7, "h1", "pw-secret");
        assert_eq!(*store.calls.borrow(), vec!["set dozer-ssh/7:h1 pw-secret"]);
        assert!(ws.take_outbox().is_empty());
    }

    #[test]
    fn store_host_password_failure_toasts_with_ssh_scope_and_leaks_nothing() {
        use crate::secrets::fake::FakeStore;
        let store = FakeStore::failing("钥匙串已锁定");
        let mut ws = WorkspaceState::default();
        store_host_password(&store, &mut ws, 7, "h1", "pw-secret");
        let got = ws.take_outbox();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].scope.name, "ssh");
        assert!(got[0].text_stable().contains("钥匙串已锁定"));
        assert!(!got[0].text_stable().contains("pw-secret"));
    }

    #[test]
    fn forget_host_password_failure_is_a_warning() {
        use crate::secrets::fake::FakeStore;
        let store = FakeStore::failing("拒绝访问");
        let mut ws = WorkspaceState::default();
        forget_host_password(&store, &mut ws, 7, "h1");
        assert_eq!(*store.calls.borrow(), vec!["delete dozer-ssh/7:h1"]);
        let got = ws.take_outbox();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].level, crate::extensions::toast::Level::Warning);
    }

    #[test]
    fn delete_confirm_spec_uses_host_name_and_targets_id() {
        let ws_state = WorkspaceState {
            hosts: vec![host("h1")],
            delete_confirm: Some("h1".into()),
            ..Default::default()
        };
        let spec = delete_confirm_spec(&ws_state, "h1", "en").expect("spec present");
        assert_eq!(spec.title, "Delete host \"test-h1\"?");
        assert!(matches!(
            spec.confirm_msg,
            Message::DeleteHost(id) if id == "h1"
        ));
    }

    #[test]
    fn reload_from_disk_missing_file_yields_empty_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws_state = WorkspaceState::default();
        reload_from_disk(&mut ws_state, dir.path(), 1);
        assert!(ws_state.hosts().is_empty());
    }

    #[test]
    fn save_then_reload_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = vec![host("a"), host("b")];
        save_hosts(dir.path(), &hosts).unwrap();
        let mut ws_state = WorkspaceState::default();
        reload_from_disk(&mut ws_state, dir.path(), 1);
        assert_eq!(ws_state.hosts(), hosts.as_slice());
    }

    #[test]
    fn private_key_auth_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = host("k");
        h.auth = AuthMethod::PrivateKey {
            key_path: "/home/user/.ssh/id_ed25519".into(),
        };
        save_hosts(dir.path(), &[h.clone()]).unwrap();
        let mut ws_state = WorkspaceState::default();
        reload_from_disk(&mut ws_state, dir.path(), 1);
        assert_eq!(ws_state.hosts()[0].auth, h.auth);
    }

    #[test]
    fn reload_from_disk_corrupt_file_yields_empty_hosts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".dozer")).unwrap();
        std::fs::write(hosts_path(dir.path()), "not json").unwrap();
        let mut ws_state = WorkspaceState::default();
        reload_from_disk(&mut ws_state, dir.path(), 1);
        assert!(ws_state.hosts().is_empty());
    }

    #[test]
    fn synth_session_info_shape() {
        let host = host("h1");
        let info = synth_session_info(&host, 7);
        assert_eq!(info.id, "ssh:h1");
        assert!(info.name.starts_with("ssh: "));
        assert_eq!(info.project_id, Some(7));
        assert!(info.alive);
        assert_eq!(info.agent, dozer_model::AgentKind::Unknown);
    }

    #[test]
    fn draft_test_host_uses_current_form_values_for_new_and_edited_hosts() {
        let new_draft = SshHostDraft {
            id: None,
            name: "n".into(),
            host: " 10.0.0.2 ".into(),
            port: "2222".into(),
            username: " u ".into(),
            use_private_key: false,
            key_path: String::new(),
            password: "pw".into(),
            agent_auto_approve: false,
            agent_auto_approve_chosen: false,
            resolved_key: None,
        };
        let host = new_draft.test_host(Path::new(".")).unwrap();
        assert_eq!(host.host, "10.0.0.2");
        assert_eq!(host.port, 2222);
        assert_eq!(host.username, "u");
        assert_eq!(host.auth, AuthMethod::Password);
        assert_eq!(host.id, "__draft__");

        let edited = SshHostDraft {
            id: Some("h1".into()),
            use_private_key: true,
            key_path: " /tmp/new_key ".into(),
            ..new_draft
        };
        let host = edited.test_host(Path::new(".")).unwrap();
        assert_eq!(host.id, "h1");
        assert_eq!(
            host.auth,
            AuthMethod::PrivateKey {
                key_path: "/tmp/new_key".into()
            }
        );

        let blank = SshHostDraft::default();
        assert!(blank.test_host(Path::new(".")).is_err());
    }

    #[test]
    fn draft_test_results_are_sequence_guarded_and_record_unknown_fingerprint() {
        let mut ws_state = WorkspaceState {
            editing: Some(SshHostDraft::default()),
            ..Default::default()
        };
        let handle = tokio::runtime::Runtime::new().unwrap().handle().clone();
        let repo = Path::new(".");
        ws_state.draft_test_seq = 5;
        update(
            &mut ws_state,
            Message::DraftUnknownKeyDetected(1, 5, "SHA256:abc".into(), seen("h", 22)),
            1,
            repo,
            &handle,
            |_| {},
        );
        assert!(matches!(
            ws_state.draft_test_status(),
            TestStatus::UnknownHostKey { fingerprint } if fingerprint == "SHA256:abc"
        ));
        assert_eq!(ws_state.draft_unknown_key, Some(seen("h", 22)));
        // 旧序号的泛化结果不能覆盖未知 host key 状态。
        update(
            &mut ws_state,
            Message::TestDraftConnectionResult(1, 4, Ok(())),
            1,
            repo,
            &handle,
            |_| {},
        );
        assert!(matches!(
            ws_state.draft_test_status(),
            TestStatus::UnknownHostKey { .. }
        ));
        // 同序号的泛化失败同样不能盖掉已记录的指纹状态。
        update(
            &mut ws_state,
            Message::TestDraftConnectionResult(
                1,
                5,
                Err(dozer_model::LocalizedText::literal("x", "failed")),
            ),
            1,
            repo,
            &handle,
            |_| {},
        );
        assert!(matches!(
            ws_state.draft_test_status(),
            TestStatus::UnknownHostKey { .. }
        ));
        // 当前序号的成功结果生效。
        update(
            &mut ws_state,
            Message::TestDraftConnectionResult(1, 5, Ok(())),
            1,
            repo,
            &handle,
            |_| {},
        );
        assert_eq!(ws_state.draft_test_status(), &TestStatus::Ok);
    }

    #[test]
    fn trust_host_key_reopens_terminal_only_when_ids_match() {
        let mut reopen = Some(("A".to_string(), SshTabKind::Terminal));
        // id 命中 → 重开终端并清槽位。
        assert!(matches!(
            pick_retry_message(&mut reopen, "A"),
            Message::OpenSshTab(_, SshTabKind::Terminal)
        ));
        assert_eq!(reopen, None);
        // 槽位清空后(id 不再匹配),信任别的/同一台都应落回测试连接。
        let mut reopen2 = Some(("B".to_string(), SshTabKind::Terminal));
        assert!(matches!(
            pick_retry_message(&mut reopen2, "A"),
            Message::TestConnection(_)
        ));
        assert_eq!(reopen2, Some(("B".to_string(), SshTabKind::Terminal)));
        // 与 reopen_after_trust 无关的直接测试连接路径。
        assert!(matches!(
            pick_retry_message(&mut None, "A"),
            Message::TestConnection(_)
        ));
    }
}
