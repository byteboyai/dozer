//! SFTP 文件传输(阶段 3):数据模型 + 驱动逻辑,独立子模块避免
//! `extensions/ssh.rs` 继续膨胀(镜像 `extensions/project/links.rs`
//! 的既有拆分先例)。

use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) use super::sftp_ops::Outcome;
use super::sftp_ops::{TransferError, download_path, upload_path};

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// 远程文件树状态:展开集合 + 子项缓存,镜像 `crate::project::FileTree`
/// 的形状,但独立成自己的类型——本地是同步 `std::fs::read_dir`,远程是
/// 异步 SFTP `readdir` 结果回填,两者填充时机不同,不共用同一个类型。
#[derive(Debug, Default)]
pub struct RemoteTree {
    root: String,
    /// 登录用户的主目录;根换到别处后靠它回来。
    home: String,
    expanded: HashSet<String>,
    children: HashMap<String, Vec<RemoteEntry>>,
    /// 展开但读取失败的目录 → 错误文案,渲染层据此显示"⚠ 无法读取"而
    /// 不是无限 loading。
    errors: HashMap<String, String>,
}

impl RemoteTree {
    pub fn new(root: impl Into<String>) -> Self {
        let root = root.into();
        Self {
            home: root.clone(),
            root,
            ..Self::default()
        }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// 用连接建立后 SFTP `canonicalize(".")` 解析出的真实远程 home 目录
    /// 替换构造时的占位 root(构造时还没握手,不知道远程用户的真实 home
    /// 路径;之前误用字面 `"~"` 当 root——SFTP 协议的 `opendir`/`realpath`
    /// 不做 shell 语义的 tilde 展开,服务端会原样当文件名去找,几乎总是
    /// "No such file"导致远程文件树读不出来)。同时把占位 root 的展开态
    /// 迁到新 root 上,不然树看起来像"收起"的。
    pub fn set_root(&mut self, root: String) {
        if self.expanded.remove(&self.root) {
            self.expanded.insert(root.clone());
        }
        self.home = root.clone();
        self.root = root;
    }

    /// 换一个目录当根(可以在主目录之外),主目录不变。
    pub fn reveal(&mut self, dir: String) {
        self.expanded.insert(dir.clone());
        self.errors.remove(&dir);
        self.root = dir;
    }

    /// 根不是主目录时返回主目录。
    pub fn away_from_home(&self) -> Option<&str> {
        (self.root != self.home).then_some(self.home.as_str())
    }

    /// 展开/收起某个远程目录。已展开 → 收起(返回 `None`,不需要重新
    /// 请求)。未展开且缓存里没有 → 展开并返回 `Some(path)`(调用方据此
    /// 发起一次异步 `readdir`)。未展开但已有缓存(比如收起后再展开)
    /// → 展开但返回 `None`(不重复请求,直接用缓存)。
    pub fn toggle(&mut self, dir: &str) -> Option<String> {
        if self.expanded.remove(dir) {
            return None;
        }
        self.expanded.insert(dir.to_string());
        if self.children.contains_key(dir) {
            None
        } else {
            Some(dir.to_string())
        }
    }

    /// 异步 `readdir` 结果回填。`Err` 时记进 `errors`,不清 `expanded`
    /// (目录仍显示为"已展开",只是子项区域显示错误文案)。
    pub fn set_children(&mut self, dir: &str, result: Result<Vec<RemoteEntry>, String>) {
        self.errors.remove(dir);
        match result {
            Ok(mut entries) => {
                entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    _ => a.name.cmp(&b.name),
                });
                self.children.insert(dir.to_string(), entries);
            }
            Err(e) => {
                self.errors.insert(dir.to_string(), e);
            }
        }
    }

    /// 渲染用可见行,形状对齐 `crate::project::TreeRow`,复用同一个行
    /// 渲染函数(见 Task 5)。深度优先遍历 `expanded` 集合,只展开
    /// `expanded` 里存在的目录。
    pub fn visible_rows(&self) -> Vec<crate::project::TreeRow> {
        let mut rows = Vec::new();
        self.push_children(&self.root, 0, &mut rows);
        rows
    }

    fn push_children(&self, dir: &str, depth: usize, out: &mut Vec<crate::project::TreeRow>) {
        let Some(entries) = self.children.get(dir) else {
            return;
        };
        for entry in entries {
            let expanded = self.expanded.contains(&entry.path);
            out.push(crate::project::TreeRow {
                path: std::path::PathBuf::from(&entry.path),
                name: entry.name.clone(),
                depth,
                is_dir: entry.is_dir,
                expanded,
            });
            if entry.is_dir && expanded {
                self.push_children(&entry.path, depth + 1, out);
            }
        }
    }

    /// 某个已展开目录读取失败时的错误文案。
    pub fn error_for(&self, dir: &str) -> Option<&str> {
        self.errors.get(dir).map(String::as_str)
    }
}

/// 建一条独立 SSH 连接 + 打开 SFTP 子系统 channel。每个 SFTP tab 调用
/// 一次,不复用同一主机终端 tab 的连接(brainstorming 阶段已确认的
/// 决定)。`handle`(`russh::client::Handle`)必须存活到 `SftpSession`
/// 不再使用为止——`into_stream()` 消费了 `channel`,但 `handle` 是
/// 另一个值,调用方(`Workspace::spawn_sftp_tab`)必须把 `handle` 一起
/// 存进某个长期持有的位置(实际上留在 spawn 出去的异步任务内部),不能
/// 让它在这个函数返回后被提前析构(同阶段 2 终端连接的既有约束)。
pub(crate) async fn open_sftp_session(
    host: &super::SshHost,
    password: Option<String>,
) -> Result<
    (
        russh::client::Handle<super::TestHandler>,
        russh_sftp::client::SftpSession,
    ),
    super::SshError,
> {
    let handle = super::handshake(host, password).await?;
    let sftp = open_sftp_on(&handle).await?;
    Ok((handle, sftp))
}

/// 在已认证的连接上打开 SFTP 子系统;`handle` 的存活要求同 [`open_sftp_session`]。
pub(super) async fn open_sftp_on<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
) -> Result<russh_sftp::client::SftpSession, super::SshError> {
    russh_sftp::client::SftpSession::new(sftp_stream(handle).await?)
        .await
        .map_err(|e| super::SshError::Sftp(e.to_string()))
}

/// 同 [`open_sftp_on`],但返回逐个收发请求的底层会话,以及服务端报告的版本与扩展。
pub(super) async fn open_raw_sftp_on<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
) -> Result<
    (
        russh_sftp::client::RawSftpSession,
        russh_sftp::protocol::Version,
    ),
    super::SshError,
> {
    let session = russh_sftp::client::RawSftpSession::new(sftp_stream(handle).await?);
    let version = session
        .init()
        .await
        .map_err(|e| super::SshError::Sftp(e.to_string()))?;
    Ok((session, version))
}

/// 一条新 channel 上的 SFTP 子系统字节流,还没有做协议初始化。
async fn sftp_stream<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
) -> Result<russh::ChannelStream<russh::client::Msg>, super::SshError> {
    let channel = handle.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    Ok(channel.into_stream())
}

/// 一个 SFTP tab 的完整状态。挂在 `Workspace.sftp_tabs`
/// (`HashMap<host_id, SftpTabState>`),不是 `SessionTab`
/// ——没有 `TerminalModel`,是"两棵文件树 + 选中态"而不是字节流查看器。
pub struct SftpTabState {
    pub host_id: String,
    pub local_tree: crate::project::FileTree,
    pub remote_tree: RemoteTree,
    pub selected_local: Option<std::path::PathBuf>,
    pub selected_remote: Option<String>,
    pub status: Option<(dozer_model::LocalizedText, bool)>, // 文案 + 是否为错误(true=红)
    /// 右键菜单展开态:`true` = 本地行触发,`false` = 远程行触发,配上
    /// 那一行的路径。`None` = 未展开(Task 8)。
    pub context_menu: Option<(bool, String)>,
    /// 命令通道:`None` = 连接还没建好(或已断开)。`Some` 时 UI 侧发
    /// `SftpCmd`,真正的 IO 在 `Workspace::spawn_sftp_tab` 起的异步
    /// 任务里跑。
    pub(crate) cmd_tx: Option<tokio::sync::mpsc::UnboundedSender<SftpCmd>>,
    /// 等用户确认覆盖的传输,先撞名的先问。
    pub overwrite: VecDeque<PendingOverwrite>,
    /// 后台任务发现连接断了就置位。不走消息:用户此时可能停在别的项目上。
    pub(crate) link_down: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 随页签一起丢弃,进行中的传输据此中止。
    pub(crate) cancel: Option<tokio::sync::watch::Sender<()>>,
}

/// SFTP 任务内部的命令(UI 侧通过这个通道请求 IO,不直接持有
/// `SftpSession`)。
pub(crate) enum SftpCmd {
    ReadDir(String /* dir */),
    Transfer { transfer: Transfer, overwrite: bool },
}

impl SftpTabState {
    /// 正在建连或连接还通着。
    pub(crate) fn connected(&self) -> bool {
        !self.link_down.load(std::sync::atomic::Ordering::Relaxed)
            && self.cmd_tx.as_ref().is_some_and(|tx| !tx.is_closed())
    }

    pub fn new(host_id: String, local_root: std::path::PathBuf, remote_root: String) -> Self {
        let mut remote_tree = RemoteTree::new(remote_root.clone());
        remote_tree.toggle(&remote_root);
        Self {
            host_id,
            local_tree: crate::project::FileTree::new(local_root),
            remote_tree,
            context_menu: None,
            selected_local: None,
            selected_remote: None,
            status: None,
            cmd_tx: None,
            overwrite: VecDeque::new(),
            cancel: None,
            link_down: Default::default(),
        }
    }
}

/// PFTP tab 内部交互消息:每个变体都带 `host_id` 首字段——
/// `sftp_tabs` 是 `HashMap<host_id, SftpTabState>`,`route()` 靠这个
/// 字段直接 `get_mut(&host_id)` 定位到具体 tab,不需要在多个同时打开的
/// SFTP tab 之间"猜"消息属于哪一个。
#[derive(Debug, Clone)]
pub enum Message {
    /// 把远端树的根换到这个目录(agent 的 `ssh_sftp_reveal`)。
    Reveal(String, String),
    /// 远端树回到主目录。
    RemoteHome(String),
    /// 异步连接结果。`Ok` 携带 `canonicalize(".")` 解析出的远程 home
    /// 绝对路径,用它替换构造时的占位 root 再触发一次根目录
    /// `readdir`;`Err` 落 `status` 错误文案(握手失败或 canonicalize
    /// 本身失败都走这条,后者复用同一条错误展示路径,不值得单独分错误
    /// 类型)。
    Connected(
        String, /* host_id */
        Result<String /* remote home 绝对路径 */, dozer_model::LocalizedText>,
    ),
    LocalToggle(String /* host_id */, std::path::PathBuf),
    LocalSelect(String /* host_id */, std::path::PathBuf),
    RemoteToggle(String /* host_id */, String /* remote dir */),
    RemoteDirLoaded(
        String, /* host_id */
        String, /* dir */
        Result<Vec<RemoteEntry>, String>,
    ),
    RemoteSelect(String /* host_id */, String /* remote path */),
    Upload(String /* host_id */),
    Download(String /* host_id */),
    TransferResult(
        String, /* host_id */
        Transfer,
        Result<Outcome, dozer_model::LocalizedText>,
    ),
    OverwriteConfirm(String /* host_id */),
    OverwriteCancel(String /* host_id */),
    ContextMenuOpen {
        host_id: String,
        is_local: bool,
        path: String,
    },
    ContextMenuClose,
}

fn start_transfer(state: &mut SftpTabState, transfer: Transfer, overwrite: bool) {
    let Some(tx) = &state.cmd_tx else {
        return;
    };
    state.status = Some((transfer.progress_text(), false));
    let _ = tx.send(SftpCmd::Transfer {
        transfer,
        overwrite,
    });
}

/// 每个 `sftp::Message` 变体都带 `host_id`,`route()` 里每个分支都是
/// "`sftp_tabs.get_mut(&host_id)` 精确定位到具体 tab,再改字段/发
/// `SftpCmd`"这个统一模式。
pub(crate) fn route(
    sftp_tabs: &mut HashMap<String, SftpTabState>,
    _io: &crate::workspace::ShellIo,
    msg: Message,
) {
    apply(sftp_tabs, msg)
}

fn show_remote_dir(sftp_tabs: &mut HashMap<String, SftpTabState>, host_id: &str, dir: String) {
    let Some(state) = sftp_tabs.get_mut(host_id) else {
        return;
    };
    state.selected_remote = None;
    state.remote_tree.reveal(dir.clone());
    if let Some(tx) = &state.cmd_tx {
        let _ = tx.send(SftpCmd::ReadDir(dir));
    }
}

pub(crate) fn apply(sftp_tabs: &mut HashMap<String, SftpTabState>, msg: Message) {
    match msg {
        Message::Connected(host_id, result) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            match result {
                // 连接建好后,cmd_tx 已经由 spawn_sftp_tab 结尾同步设置好
                // (它在异步任务 spawn 之后立刻做的,不需要等 Connected
                // 消息才设置)。用解析出的真实 home 路径替换占位 root,
                // 再触发一次根目录 readdir。
                Ok(remote_home) => {
                    state.remote_tree.set_root(remote_home.clone());
                    if let Some(tx) = &state.cmd_tx {
                        let _ = tx.send(SftpCmd::ReadDir(remote_home));
                    }
                }
                Err(e) => {
                    state.status = Some((e, true));
                }
            }
        }
        Message::LocalToggle(host_id, dir) => {
            if let Some(state) = sftp_tabs.get_mut(&host_id) {
                state.local_tree.toggle(&dir);
            }
        }
        Message::LocalSelect(host_id, path) => {
            if let Some(state) = sftp_tabs.get_mut(&host_id) {
                state.selected_local = Some(path);
            }
        }
        Message::RemoteToggle(host_id, dir) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            if let Some(need_fetch) = state.remote_tree.toggle(&dir)
                && let Some(tx) = &state.cmd_tx
            {
                let _ = tx.send(SftpCmd::ReadDir(need_fetch));
            }
        }
        Message::RemoteDirLoaded(host_id, dir, result) => {
            if let Some(state) = sftp_tabs.get_mut(&host_id) {
                state.remote_tree.set_children(&dir, result);
            }
        }
        Message::Reveal(host_id, dir) => show_remote_dir(sftp_tabs, &host_id, dir),
        Message::RemoteHome(host_id) => {
            if let Some(home) = sftp_tabs
                .get(&host_id)
                .and_then(|s| s.remote_tree.away_from_home().map(str::to_owned))
            {
                show_remote_dir(sftp_tabs, &host_id, home);
            }
        }
        Message::RemoteSelect(host_id, path) => {
            if let Some(state) = sftp_tabs.get_mut(&host_id) {
                state.selected_remote = Some(path);
            }
        }
        Message::Upload(host_id) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            let Some(local) = state.selected_local.clone() else {
                return;
            };
            // 上传目标目录:远程树根目录(v1 简化处理,不支持"上传到
            // 当前展开的子目录"——右键菜单本身触发在本地行上,不天然
            // 带一个"目标是哪个远程目录"的选择)。
            let remote_dir = state.remote_tree.root().to_string();
            start_transfer(state, Transfer::Upload { local, remote_dir }, false);
        }
        Message::Download(host_id) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            let Some(remote) = state.selected_remote.clone() else {
                return;
            };
            let local_dir = state.local_tree.root().to_path_buf();
            start_transfer(state, Transfer::Download { remote, local_dir }, false);
        }
        Message::OverwriteConfirm(host_id) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            if let Some(pending) = state.overwrite.pop_front() {
                start_transfer(state, pending.transfer, true);
            }
        }
        Message::OverwriteCancel(host_id) => {
            if let Some(state) = sftp_tabs.get_mut(&host_id) {
                state.overwrite.pop_front();
                state.status = None;
            }
        }
        Message::TransferResult(host_id, transfer, result) => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            let status = match result {
                Ok(Outcome::Conflict { name }) => {
                    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    state.status = None;
                    state.overwrite.push_back(PendingOverwrite {
                        seq: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                        name,
                        transfer,
                    });
                    return;
                }
                Ok(Outcome::Done { skipped: 0 }) => (
                    crate::i18n::panel_keyed(super::SSH_OWNER, "sftp.done", "Transfer complete"),
                    false,
                ),
                Ok(Outcome::Done { skipped }) => (
                    crate::i18n::panel_keyed_args(
                        super::SSH_OWNER,
                        "sftp.done_skipped",
                        "Transfer complete, {n} items skipped (links to folders or special files)",
                        &[("n", &skipped.to_string())],
                    ),
                    false,
                ),
                Err(e) => (e, true),
            };
            state.status = Some(status);
            // 目录传到一半失败也可能已经落了文件,两边根目录都重读一层。
            if let Some(tx) = &state.cmd_tx {
                let _ = tx.send(SftpCmd::ReadDir(state.remote_tree.root().to_string()));
            }
            state.local_tree.reload_from_disk();
        }
        Message::ContextMenuOpen {
            host_id,
            is_local,
            path,
        } => {
            let Some(state) = sftp_tabs.get_mut(&host_id) else {
                return;
            };
            if is_local {
                state.selected_local = Some(std::path::PathBuf::from(&path));
            } else {
                state.selected_remote = Some(path.clone());
            }
            // mac 上这条消息只借这个分支做"选中该行"的副作用,右键菜单本身
            // 走原生 NSMenu(见 app.rs 对应分支)——`context_menu` 这个状态
            // 只有非 mac 的 iced 弹层路径需要,写在 mac 上会导致原生菜单
            // 用完后,下一帧还是会因为这个状态非空而把旧版 iced 弹层渲染
            // 出来,叠在原地残留一个没人清理的浮层。
            #[cfg(not(target_os = "macos"))]
            {
                state.context_menu = Some((is_local, path));
            }
        }
        Message::ContextMenuClose => {
            for state in sftp_tabs.values_mut() {
                state.context_menu = None;
            }
        }
    }
}

/// 用户发起的一次传输(文件或整个目录)。
#[derive(Debug, Clone, PartialEq)]
pub enum Transfer {
    Upload {
        local: std::path::PathBuf,
        remote_dir: String,
    },
    Download {
        remote: String,
        local_dir: std::path::PathBuf,
    },
}

impl Transfer {
    fn progress_text(&self) -> dozer_model::LocalizedText {
        let (key, fallback) = match self {
            Transfer::Upload { .. } => ("sftp.uploading", "Uploading…"),
            Transfer::Download { .. } => ("sftp.downloading", "Downloading…"),
        };
        crate::i18n::panel_keyed(super::SSH_OWNER, key, fallback)
    }
}

/// 目标位置已有同名项,正在等用户确认要不要覆盖。
#[derive(Debug, Clone)]
pub struct PendingOverwrite {
    /// 每次冲突都不同,确认框靠它区分要不要换内容。
    pub seq: u64,
    pub name: String,
    transfer: Transfer,
}

/// 在页签的连接上做一次传输。`cancel` 的发送端丢弃(页签关了)即中止。
pub(crate) async fn run_transfer<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    sftp: &russh_sftp::client::SftpSession,
    transfer: &Transfer,
    overwrite: bool,
    cancel: &mut tokio::sync::watch::Receiver<()>,
) -> Result<Outcome, dozer_model::LocalizedText> {
    let result = match transfer {
        Transfer::Upload { local, remote_dir } => {
            upload_path(handle, sftp, local, remote_dir, overwrite, cancel).await
        }
        Transfer::Download { remote, local_dir } => {
            let open = open_raw_sftp_on(handle);
            match tokio::time::timeout(super::agent::OPEN_TIMEOUT, open).await {
                Ok(Ok((raw, _))) => {
                    download_path(sftp, &raw, remote, local_dir, overwrite, cancel).await
                }
                Ok(Err(e)) => Err(TransferError::Remote(e.to_string())),
                Err(_) => Err(TransferError::Remote("timeout".to_string())),
            }
        }
    };
    result.map_err(transfer_error_text)
}

fn transfer_error_text(error: TransferError) -> dozer_model::LocalizedText {
    use crate::i18n::{panel_keyed, panel_keyed_args};
    let owner = super::SSH_OWNER;
    match error {
        TransferError::UnsafeName(name) => panel_keyed_args(
            owner,
            "sftp.unsafe_name",
            "\"{name}\" is not a usable file name",
            &[("name", &name)],
        ),
        TransferError::Exists(name) => panel_keyed_args(
            owner,
            "sftp.exists",
            "\"{name}\" already exists and cannot be replaced",
            &[("name", &name)],
        ),
        TransferError::TooDeep => {
            panel_keyed(owner, "sftp.too_deep", "Folders are nested too deeply")
        }
        TransferError::Cancelled => panel_keyed(owner, "sftp.cancelled", "Transfer cancelled"),
        TransferError::KeepOwnership => panel_keyed(
            owner,
            "sftp.keep_ownership",
            "Cannot keep the original file's permissions or owner; it was not replaced",
        ),
        TransferError::Local(e) => panel_keyed_args(
            owner,
            "sftp.local_error",
            "Local file error: {e}",
            &[("e", &e)],
        ),
        TransferError::Remote(e) => panel_keyed_args(
            owner,
            "sftp.remote_error",
            "Remote error: {e}",
            &[("e", &e)],
        ),
    }
}

/// 覆盖确认框的内容。
pub(crate) fn overwrite_confirm_spec(
    host_id: &str,
    pending: &PendingOverwrite,
    locale: &str,
) -> byteui::feedback::dialog::ConfirmDialog<super::Message> {
    byteui::feedback::dialog::ConfirmDialog {
        icon: None,
        title: crate::i18n::panel_text_args(
            super::SSH_OWNER,
            "sftp.overwrite_title",
            "Overwrite \"{name}\"?",
            locale,
            &[("name", &pending.name)],
        ),
        description: super::t(
            "sftp.overwrite_description",
            "It already exists at the destination. Files with the same name will be replaced.",
            locale,
        ),
        cancel_label: super::t("confirm.cancel", "Cancel", locale),
        cancel_msg: super::Message::Sftp(Message::OverwriteCancel(host_id.to_string())),
        confirm_label: super::t("sftp.overwrite_confirm", "Overwrite", locale),
        confirm_msg: super::Message::Sftp(Message::OverwriteConfirm(host_id.to_string())),
        close_msg: None,
        confirm_color: byteui::theme::color::current().red,
        content_spacing: 8.0,
    }
}

/// [`tree_column`] 的输入。
struct TreeColumn<'s, E, T, S, C> {
    title: String,
    /// 标题右侧的“回到主目录”:文字与点击消息。
    home: Option<(String, Message)>,
    rows: Vec<crate::project::TreeRow>,
    selected: Option<&'s std::path::Path>,
    error_for: E,
    on_toggle: T,
    on_select: S,
    on_context: C,
}

/// 精简版行渲染:展开箭头 + 文件夹/文件图标 + 名称。不带 git 状态染色/
/// 重命名编辑态/右键菜单(那些是 Files 面板自己的功能),本地/远程两侧
/// 共用同一份实现。`on_toggle`(仅目录行触发)/`on_select` 由调用方
/// 传入,决定发的是 `Local*` 还是 `Remote*` 消息。
fn tree_column<'a, E, T, S, C>(
    column_spec: TreeColumn<'_, E, T, S, C>,
) -> iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>
where
    E: Fn(&str) -> Option<String> + 'a,
    T: Fn(std::path::PathBuf) -> Message + 'a,
    S: Fn(std::path::PathBuf) -> Message + 'a,
    C: Fn(String) -> Message + 'a,
{
    let TreeColumn {
        title,
        home,
        rows,
        selected,
        error_for,
        on_toggle,
        on_select,
        on_context,
    } = column_spec;
    use iced_widget::{MouseArea, Scrollable, column, container, row, scrollable, text};
    // 标题固定在上,只有条目滚动;两棵树各有自己的滚动位置。
    let title = text(title)
        .size(byteui::theme::font::subtitle())
        .color(byteui::theme::color::current().cream);
    let mut head = row![container(title).width(iced_widget::core::Length::Fill)].spacing(6);
    if let Some((label, message)) = home {
        head = head.push(
            MouseArea::new(
                text(label)
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().cyan),
            )
            .on_press(message),
        );
    }
    let mut col = column![].spacing(4).width(iced_widget::core::Length::Fill);
    for r in rows {
        let indent = "  ".repeat(r.depth);
        let icon = if r.is_dir {
            if r.expanded {
                byteui::interaction::icons::IconKind::FolderOpen
            } else {
                byteui::interaction::icons::IconKind::Folder
            }
        } else {
            byteui::interaction::icons::IconKind::FileGeneric
        };
        let is_selected = selected == Some(r.path.as_path());
        let path_for_toggle = r.path.clone();
        let path_for_select = r.path.clone();
        let path_for_context = r.path.to_string_lossy().into_owned();
        // 展开但读取失败的目录:行尾缀一个红色 ⚠ 提示文案(`errors`),让
        // 用户看清"不是加载中、是真读不出来",而不是无限转圈(plan Task 9
        // Step 5 的验收条目)。本地树没有这套状态,`error_for` 恒返回 None。
        let dir_err = if r.is_dir {
            error_for(&path_for_context)
        } else {
            None
        };
        let name_el = text(r.name.clone())
            .size(byteui::theme::font::body())
            .color(if is_selected {
                byteui::theme::color::current().cream
            } else {
                byteui::theme::color::current().dim
            });
        let mut label = row![
            text(indent),
            byteui::interaction::icons::view(
                icon,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim
            ),
            name_el,
        ]
        .spacing(4)
        .align_y(iced_widget::core::alignment::Vertical::Center);
        if let Some(err) = dir_err {
            label = label.push(
                text(format!("⚠ {err}"))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().red),
            );
        }
        let row_el: iced_widget::core::Element<
            'a,
            Message,
            iced_widget::Theme,
            iced_renderer::Renderer,
        > = MouseArea::new(container(label).width(iced_widget::core::Length::Fill))
            .on_press(if r.is_dir {
                on_toggle(path_for_toggle)
            } else {
                on_select(path_for_select)
            })
            .on_right_press(on_context(path_for_context))
            .into();
        col = col.push(row_el);
    }
    let scroll = Scrollable::new(col)
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Fill)
        .direction(scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());
    container(column![head, scroll].spacing(4))
        .padding(8)
        .width(iced_widget::core::Length::FillPortion(1))
        .height(iced_widget::core::Length::Fill)
        .into()
}

/// SFTP tab 主视图:左右两栏文件树(本地项目 / 远程主机)。
pub fn sftp_pane_view<'a>(
    state: &'a SftpTabState,
    locale: &str,
) -> iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    use iced_widget::{MouseArea, column, container, row, stack, text};
    let local_rows = state.local_tree.visible_rows();
    let remote_rows = state.remote_tree.visible_rows();
    let host_id = state.host_id.clone();
    let host_id2 = state.host_id.clone();
    let remote_title = match state.remote_tree.away_from_home() {
        Some(_) => crate::i18n::panel_text_args(
            super::SSH_OWNER,
            "sftp.remote_tree_at",
            "Remote host files · {path}",
            locale,
            &[("path", state.remote_tree.root())],
        ),
        None => super::t("sftp.remote_tree", "Remote host files", locale),
    };
    let home_button = state.remote_tree.away_from_home().map(|_| {
        (
            super::t("sftp.go_home", "Back to home", locale),
            Message::RemoteHome(state.host_id.clone()),
        )
    });
    // 根目录换过之后,它自己读不出来也要看得见(行内错误只挂在子目录上)。
    let root_error = state.remote_tree.error_for(state.remote_tree.root());
    let trees: iced_widget::core::Element<
        'a,
        Message,
        iced_widget::Theme,
        iced_renderer::Renderer,
    > = row![
        tree_column(TreeColumn {
            title: super::t("sftp.local_tree", "Local project files", locale),
            home: None,
            rows: local_rows,
            selected: state.selected_local.as_deref(),
            error_for: |_p: &str| None,
            on_toggle: move |p: std::path::PathBuf| Message::LocalToggle(host_id.clone(), p),
            on_select: move |p: std::path::PathBuf| Message::LocalSelect(host_id2.clone(), p),
            on_context: {
                let h = state.host_id.clone();
                move |path: String| Message::ContextMenuOpen {
                    host_id: h.clone(),
                    is_local: true,
                    path,
                }
            },
        }),
        tree_column(TreeColumn {
            title: remote_title,
            home: home_button,
            rows: remote_rows,
            selected: state.selected_remote.as_deref().map(std::path::Path::new),
            error_for: |p: &str| state.remote_tree.error_for(p).map(str::to_string),
            on_toggle: {
                let h = state.host_id.clone();
                move |p: std::path::PathBuf| {
                    Message::RemoteToggle(h.clone(), p.to_string_lossy().into_owned())
                }
            },
            on_select: {
                let h = state.host_id.clone();
                move |p: std::path::PathBuf| {
                    Message::RemoteSelect(h.clone(), p.to_string_lossy().into_owned())
                }
            },
            on_context: {
                let h = state.host_id.clone();
                move |path: String| Message::ContextMenuOpen {
                    host_id: h.clone(),
                    is_local: false,
                    path,
                }
            },
        }),
    ]
    .height(iced_widget::core::Length::Fill)
    .into();

    // 连接失败 / 上传下载进度的文案(`state.status`)之前一直只写不读,
    // 用户建连出错时树是空的又没有任何提示,跟"读不出来但看着像没做"
    // 长得一模一样。补一条状态条:错误红字、进度态用普通文字。
    let mut base_col = column![].spacing(6).height(iced_widget::core::Length::Fill);
    if let Some((msg, is_err)) = &state.status {
        base_col = base_col.push(
            text(crate::i18n::render_localized(msg, locale))
                .size(byteui::theme::font::caption())
                .color(if *is_err {
                    byteui::theme::color::current().red
                } else {
                    byteui::theme::color::current().dim
                }),
        );
    }
    if let Some(err) = root_error {
        base_col = base_col.push(
            text(format!("⚠ {err}"))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().red),
        );
    }
    let base: iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        base_col.push(trees).into();

    if state.context_menu.is_none() {
        return base;
    }

    // 右键菜单开着:垫一层全尺寸透明 MouseArea 承接"点菜单外任何地方收起"
    // (与 Files 面板 `App::view` 的 dismiss 层同款约定),上面再叠菜单本体。
    let dismiss: iced_widget::core::Element<
        'a,
        Message,
        iced_widget::Theme,
        iced_renderer::Renderer,
    > = MouseArea::new(
        container(column![])
            .width(iced_widget::core::Length::Fill)
            .height(iced_widget::core::Length::Fill),
    )
    .on_press(Message::ContextMenuClose)
    .into();
    let popup: iced_widget::core::Element<
        'a,
        Message,
        iced_widget::Theme,
        iced_renderer::Renderer,
    > = sftp_context_menu(state, locale);

    stack![base, dismiss, popup]
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Fill)
        .into()
}

/// 右键菜单浮层:按 `context_menu` 的 `is_local` 决定只出现"上传"(本地行)
/// 或"下载"(远程行)——不渲染无意义的禁用态(见 plan 的 UI 简化决定)。
/// 菜单本身固定叠在面板左上角,不追光标像素定位(v1 简化,够用即可)。
/// 表面/单项样式统一走 `crate::chrome::menu`(基准即文件树右键菜单)。
fn sftp_context_menu<'a>(
    state: &'a SftpTabState,
    locale: &str,
) -> iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    use iced_widget::{column, container};
    let Some((is_local, _path)) = &state.context_menu else {
        return container(column![]).into();
    };
    let host_id = state.host_id.clone();
    let (icon, label, msg) = if *is_local {
        (
            byteui::interaction::icons::IconKind::ChevronUp,
            super::t("sftp.upload", "Upload", locale),
            Message::Upload(host_id),
        )
    } else {
        (
            byteui::interaction::icons::IconKind::ChevronDown,
            super::t("sftp.download", "Download", locale),
            Message::Download(host_id),
        )
    };
    let item: iced_widget::core::Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        crate::chrome::menu::item(Some(icon), label, msg);
    crate::chrome::menu::shell_frosted(
        vec![item],
        iced_widget::core::Length::Fixed(byteui::theme::geometry::menu_item_width()),
    )
}

/// `sftp_context_menu` 的原生菜单版本,纯数据组装——本地行只出"上传"、
/// 远程行只出"下载"。仅 macOS 编译。
#[cfg(target_os = "macos")]
pub(crate) fn context_menu_items(
    host_id: &str,
    is_local: bool,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    let (icon, label, msg) = if is_local {
        (
            byteui::interaction::icons::IconKind::ChevronUp,
            super::t("sftp.upload", "Upload", locale),
            Message::Upload(host_id.to_string()),
        )
    } else {
        (
            byteui::interaction::icons::IconKind::ChevronDown,
            super::t("sftp.download", "Download", locale),
            Message::Download(host_id.to_string()),
        )
    };
    vec![crate::chrome::native_menu::Item::entry(
        Some(icon),
        label,
        msg,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_conflict_waits_for_confirmation_before_overwriting() {
        let mut state = SftpTabState::new("h".into(), "/tmp".into(), "/r".into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);
        let transfer = Transfer::Upload {
            local: "/tmp/f".into(),
            remote_dir: "/r".into(),
        };
        let mut tabs = HashMap::from([("h".to_string(), state)]);
        let conflict = Ok(Outcome::Conflict { name: "f".into() });
        apply(
            &mut tabs,
            Message::TransferResult("h".into(), transfer.clone(), conflict.clone()),
        );
        assert_eq!(tabs["h"].overwrite[0].name, "f");
        assert!(
            rx.try_recv().is_err(),
            "nothing is sent before the user answers"
        );
        apply(&mut tabs, Message::OverwriteCancel("h".into()));
        assert!(tabs["h"].overwrite.is_empty() && rx.try_recv().is_err());

        apply(
            &mut tabs,
            Message::TransferResult("h".into(), transfer.clone(), conflict),
        );
        apply(&mut tabs, Message::OverwriteConfirm("h".into()));
        assert!(matches!(
            rx.try_recv(),
            Ok(SftpCmd::Transfer { overwrite: true, transfer: sent }) if sent == transfer
        ));
    }

    #[tokio::test]
    async fn a_second_conflict_does_not_drop_the_one_still_waiting() {
        let mut state = SftpTabState::new("h".into(), "/tmp".into(), "/r".into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);
        let mut tabs = HashMap::from([("h".to_string(), state)]);
        let upload = |name: &str| Transfer::Upload {
            local: format!("/tmp/{name}").into(),
            remote_dir: "/r".into(),
        };
        for name in ["a", "b"] {
            let conflict = Ok(Outcome::Conflict { name: name.into() });
            apply(
                &mut tabs,
                Message::TransferResult("h".into(), upload(name), conflict),
            );
        }
        for name in ["a", "b"] {
            apply(&mut tabs, Message::OverwriteConfirm("h".into()));
            assert!(matches!(
                rx.try_recv(),
                Ok(SftpCmd::Transfer { overwrite: true, transfer }) if transfer == upload(name)
            ));
        }
    }

    #[test]
    fn reveal_moves_the_root_and_home_is_remembered() {
        let mut tree = RemoteTree::new("~");
        tree.toggle("~");
        tree.set_root("/home/u".into());
        assert_eq!(tree.away_from_home(), None);
        tree.reveal("/etc/nginx".into());
        assert_eq!(tree.root(), "/etc/nginx");
        assert_eq!(tree.away_from_home(), Some("/home/u"));
        tree.set_children(
            "/etc/nginx",
            Ok(vec![RemoteEntry {
                path: "/etc/nginx/ssl".into(),
                name: "ssl".into(),
                is_dir: true,
            }]),
        );
        assert_eq!(tree.visible_rows().len(), 1);
        tree.reveal("/home/u".into());
        assert_eq!(tree.away_from_home(), None);
    }

    #[test]
    fn a_tab_whose_connection_dropped_is_not_reused() {
        let mut state = SftpTabState::new("h".into(), "/tmp".into(), "/r".into());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);
        assert!(state.connected());
        state
            .link_down
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(
            !state.connected(),
            "the task is still there but its link is gone"
        );
    }

    fn entry(path: &str, name: &str, is_dir: bool) -> RemoteEntry {
        RemoteEntry {
            path: path.to_string(),
            name: name.to_string(),
            is_dir,
        }
    }

    #[test]
    fn toggle_expands_and_requests_on_first_open() {
        let mut tree = RemoteTree::new("/root");
        assert_eq!(tree.toggle("/root"), Some("/root".to_string()));
    }

    #[test]
    fn set_root_migrates_expanded_state_to_new_root() {
        // 占位 root("")在构造时已展开(`SftpTabState::new` 的既有行为);
        // `Connected` 解析出真实 home 路径后调用 `set_root`,展开态要
        // 跟着迁到新 root 上,否则树在换根后看起来像被收起了。
        let mut tree = RemoteTree::new("");
        tree.toggle("");
        assert_eq!(tree.root(), "");
        tree.set_root("/home/alice".to_string());
        assert_eq!(tree.root(), "/home/alice");
        // 换根后对新 root 再 toggle 应该是"收起"(说明它确实处于展开态),
        // 不是"首次展开"(那样会返回 `Some` 触发一次多余的 readdir)。
        assert_eq!(tree.toggle("/home/alice"), None);
    }

    #[test]
    fn set_root_on_unexpanded_placeholder_does_not_force_expand() {
        let mut tree = RemoteTree::new("");
        tree.set_root("/home/alice".to_string());
        assert_eq!(tree.root(), "/home/alice");
        assert_eq!(tree.toggle("/home/alice"), Some("/home/alice".to_string()));
    }

    #[test]
    fn toggle_collapses_without_requesting() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        assert_eq!(tree.toggle("/root"), None); // 收起
    }

    #[test]
    fn toggle_reopen_with_cache_does_not_request() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        tree.set_children("/root", Ok(vec![entry("/root/a", "a", false)]));
        tree.toggle("/root"); // 收起
        assert_eq!(tree.toggle("/root"), None); // 重新展开,缓存还在,不重复请求
    }

    #[test]
    fn set_children_sorts_dirs_before_files_then_by_name() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        tree.set_children(
            "/root",
            Ok(vec![
                entry("/root/z.txt", "z.txt", false),
                entry("/root/bdir", "bdir", true),
                entry("/root/a.txt", "a.txt", false),
                entry("/root/adir", "adir", true),
            ]),
        );
        let rows = tree.visible_rows();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["adir", "bdir", "a.txt", "z.txt"]);
    }

    #[test]
    fn set_children_err_recorded_and_does_not_panic_on_visible_rows() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        tree.set_children("/root", Err("权限拒绝".to_string()));
        assert_eq!(tree.error_for("/root"), Some("权限拒绝"));
        assert!(tree.visible_rows().is_empty()); // 没有子项缓存,可见行为空,不 panic
    }

    #[test]
    fn nested_expansion_shows_grandchildren() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        tree.set_children("/root", Ok(vec![entry("/root/sub", "sub", true)]));
        tree.toggle("/root/sub");
        tree.set_children("/root/sub", Ok(vec![entry("/root/sub/f", "f", false)]));
        let rows = tree.visible_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "sub");
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[1].name, "f");
        assert_eq!(rows[1].depth, 1);
    }

    #[test]
    fn collapsed_dir_hides_its_children_from_visible_rows() {
        let mut tree = RemoteTree::new("/root");
        tree.toggle("/root");
        tree.set_children("/root", Ok(vec![entry("/root/sub", "sub", true)]));
        tree.toggle("/root/sub");
        tree.set_children("/root/sub", Ok(vec![entry("/root/sub/f", "f", false)]));
        tree.toggle("/root/sub"); // 收起
        let rows = tree.visible_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "sub");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn context_menu_items_local_row_offers_upload() {
        let items = context_menu_items("host-1", true, "en");
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0],
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Upload(_),
                ..
            }
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn context_menu_items_remote_row_offers_download() {
        let items = context_menu_items("host-1", false, "en");
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0],
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Download(_),
                ..
            }
        ));
    }
}
