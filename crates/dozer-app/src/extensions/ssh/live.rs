//! SSH 面板已经连上的连接。agent 的工具只能用这里登记着的:页签任务握手成功后登记,
//! 任务结束(关页签、断线)即查不到。表里只有弱引用,不延长连接的寿命。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use dozer_core::sync::LockRecover;
use tokio::sync::watch;

use super::SshTabKind;

pub(crate) type PanelHandle = russh::client::Handle<super::TestHandler>;

struct Link<H> {
    handle: Option<Weak<H>>,
    /// 取走(丢弃)即通知所有在用这条连接的人。
    closed: Option<watch::Sender<()>>,
}

type Slot<H> = Arc<Mutex<Link<H>>>;

fn close<H>(slot: &Slot<H>) {
    slot.lock_recover("ssh.live").closed = None;
}

struct Entry<H> {
    instance: u64,
    fingerprint: String,
    link: Slot<H>,
    closed: watch::Receiver<()>,
}

pub(crate) struct LiveConns<H = PanelHandle> {
    entries: HashMap<(String, SshTabKind), Entry<H>>,
    next_instance: u64,
}

impl<H> Default for LiveConns<H> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next_instance: 0,
        }
    }
}

/// 能问出"会话是不是已经断了"的连接。
pub(crate) trait Closable {
    fn is_closed(&self) -> bool;
}

impl Closable for PanelHandle {
    fn is_closed(&self) -> bool {
        russh::client::Handle::is_closed(self)
    }
}

/// 测试里顶替连接用。
#[cfg(test)]
impl Closable for () {
    fn is_closed(&self) -> bool {
        false
    }
}

#[cfg(test)]
impl Closable for u8 {
    fn is_closed(&self) -> bool {
        false
    }
}

const CLOSED_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// 会话断开时丢掉登记,叫停正在借用它的操作,再告诉页签。永不返回,和页签自己的
/// 循环一起 `select!`。
pub(crate) async fn release_when_closed<H: Closable>(
    handle: &H,
    writer: LiveWriter<H>,
    on_closed: impl FnOnce(),
) {
    while !handle.is_closed() {
        tokio::time::sleep(CLOSED_POLL).await;
    }
    drop(writer);
    on_closed();
    std::future::pending::<()>().await;
}

/// 由页签任务持有;丢弃即表示这条连接不能再用。
pub(crate) struct LiveWriter<H = PanelHandle> {
    link: Slot<H>,
}

impl<H> LiveWriter<H> {
    /// 握手(终端还要等 shell 就绪)之后登记。
    pub(crate) fn connected(&self, handle: &Arc<H>) {
        self.link.lock_recover("ssh.live").handle = Some(Arc::downgrade(handle));
    }
}

impl<H> Drop for LiveWriter<H> {
    fn drop(&mut self) {
        close(&self.link);
    }
}

/// 一条可借用的连接;`closed.changed()` 返回错误表示页签任务结束了。
pub(crate) struct Conn<H = PanelHandle> {
    pub handle: Arc<H>,
    pub closed: watch::Receiver<()>,
}

impl<H> LiveConns<H> {
    pub(crate) fn open(
        &mut self,
        host_id: &str,
        kind: SshTabKind,
        fingerprint: String,
    ) -> LiveWriter<H> {
        let (tx, rx) = watch::channel(());
        let link: Slot<H> = Arc::new(Mutex::new(Link {
            handle: None,
            closed: Some(tx),
        }));
        self.next_instance += 1;
        let replaced = self.entries.insert(
            (host_id.to_owned(), kind),
            Entry {
                instance: self.next_instance,
                fingerprint,
                link: link.clone(),
                closed: rx,
            },
        );
        if let Some(old) = replaced {
            close(&old.link);
        }
        LiveWriter { link }
    }

    /// 页签关了:立即失效,正在用它的操作会被叫停。
    pub(crate) fn remove(&mut self, host_id: &str, kind: SshTabKind) {
        if let Some(entry) = self.entries.remove(&(host_id.to_owned(), kind)) {
            close(&entry.link);
        }
    }
}

impl<H: Closable> LiveConns<H> {
    /// 这台主机的页签正在握手:任务还在,还没登记连接。
    pub(crate) fn opening(&self, host_id: &str, kind: SshTabKind) -> bool {
        self.entries
            .get(&(host_id.to_owned(), kind))
            .is_some_and(|entry| {
                entry.closed.has_changed().is_ok()
                    && entry.link.lock_recover("ssh.live").handle.is_none()
            })
    }

    /// 主机配置与建连时不一致(指纹不同)的连接不算。
    fn live(&self, host_id: &str, kind: SshTabKind, fingerprint: &str) -> Option<(u64, Conn<H>)> {
        let entry = self.entries.get(&(host_id.to_owned(), kind))?;
        if entry.fingerprint != fingerprint || entry.closed.has_changed().is_err() {
            return None;
        }
        let handle = entry
            .link
            .lock_recover("ssh.live")
            .handle
            .as_ref()?
            .upgrade()?;
        if handle.is_closed() {
            return None;
        }
        let closed = entry.closed.clone();
        Some((entry.instance, Conn { handle, closed }))
    }

    /// 终端页签优先,其次 SFTP 页签。
    pub(crate) fn connection(&self, host_id: &str, fingerprint: &str) -> Option<Conn<H>> {
        [SshTabKind::Terminal, SshTabKind::Sftp]
            .into_iter()
            .find_map(|kind| self.live(host_id, kind, fingerprint))
            .map(|(_, conn)| conn)
    }

    /// 已连上的终端页签的实例号;每次打开页签都不同。
    pub(crate) fn terminal_instance(&self, host_id: &str, fingerprint: &str) -> Option<u64> {
        self.live(host_id, SshTabKind::Terminal, fingerprint)
            .map(|(instance, _)| instance)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::extensions::ssh::SshTabKind::{Sftp, Terminal};

    #[test]
    fn a_connection_is_visible_only_between_login_and_the_end_of_its_task() {
        let mut live = LiveConns::<u8>::default();
        let writer = live.open("h", Terminal, "fp".into());
        assert!(live.connection("h", "fp").is_none());
        assert!(live.terminal_instance("h", "fp").is_none());

        let handle = Arc::new(1u8);
        writer.connected(&handle);
        assert_eq!(*live.connection("h", "fp").unwrap().handle, 1);
        assert!(live.connection("h", "other").is_none());
        assert!(live.connection("g", "fp").is_none());

        drop(writer);
        assert!(live.connection("h", "fp").is_none());

        let writer = live.open("h", Terminal, "fp".into());
        writer.connected(&handle);
        drop(handle);
        assert!(live.connection("h", "fp").is_none());
    }

    #[test]
    fn the_terminal_wins_over_sftp_and_each_open_is_a_new_instance() {
        let mut live = LiveConns::<u8>::default();
        let (one, two) = (Arc::new(1u8), Arc::new(2u8));
        let sftp = live.open("h", Sftp, "fp".into());
        sftp.connected(&two);
        assert_eq!(*live.connection("h", "fp").unwrap().handle, 2);
        assert!(live.terminal_instance("h", "fp").is_none());

        let terminal = live.open("h", Terminal, "fp".into());
        terminal.connected(&one);
        assert_eq!(*live.connection("h", "fp").unwrap().handle, 1);
        let first = live.terminal_instance("h", "fp").unwrap();

        let reopened = live.open("h", Terminal, "fp".into());
        reopened.connected(&one);
        assert_ne!(live.terminal_instance("h", "fp").unwrap(), first);
        // 旧页签任务结束不能带走新页签。
        drop(terminal);
        assert!(live.terminal_instance("h", "fp").is_some());

        live.remove("h", Terminal);
        assert_eq!(*live.connection("h", "fp").unwrap().handle, 2);
    }

    #[tokio::test]
    async fn closing_the_tab_wakes_watchers_even_while_its_task_still_runs() {
        let mut live = LiveConns::<u8>::default();
        let writer = live.open("h", Sftp, "fp".into());
        let handle = Arc::new(1u8);
        writer.connected(&handle);
        let mut closed = live.connection("h", "fp").unwrap().closed;
        live.remove("h", Sftp);
        assert!(closed.changed().await.is_err());
    }

    #[tokio::test]
    async fn dropping_the_writer_wakes_whoever_watches_the_connection() {
        let mut live = LiveConns::<u8>::default();
        let writer = live.open("h", Terminal, "fp".into());
        let handle = Arc::new(1u8);
        writer.connected(&handle);
        let mut closed = live.connection("h", "fp").unwrap().closed;
        drop(writer);
        assert!(closed.changed().await.is_err());
    }

    #[derive(Default)]
    struct Flag(std::sync::atomic::AtomicBool);

    impl Closable for Flag {
        fn is_closed(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    #[test]
    fn a_closed_session_is_not_a_connection() {
        let mut live = LiveConns::<Flag>::default();
        let writer = live.open("h", Sftp, "fp".into());
        let handle = Arc::new(Flag::default());
        writer.connected(&handle);
        assert!(live.connection("h", "fp").is_some());
        handle.0.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(live.connection("h", "fp").is_none());
    }

    /// 没有别的读写盯着连接的页签(SFTP):会话一断就叫停正在用它的操作。
    #[tokio::test(start_paused = true)]
    async fn a_closed_session_releases_the_writer() {
        let mut live = LiveConns::<Flag>::default();
        let writer = live.open("h", Sftp, "fp".into());
        let handle = Arc::new(Flag::default());
        writer.connected(&handle);
        let mut closed = live.connection("h", "fp").unwrap().closed;
        let session = handle.clone();
        let (told, heard) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            release_when_closed(&*session, writer, || {
                let _ = told.send(());
            })
            .await
        });
        handle.0.store(true, std::sync::atomic::Ordering::Relaxed);
        let woke = tokio::time::timeout(std::time::Duration::from_secs(10), closed.changed());
        assert!(woke.await.expect("released").is_err());
        heard.await.expect("the tab is told");
    }

    #[test]
    fn a_tab_still_connecting_counts_as_opening() {
        let mut live = LiveConns::<Flag>::default();
        assert!(!live.opening("h", Terminal));
        let writer = live.open("h", Terminal, "fp".into());
        assert!(live.opening("h", Terminal));
        let handle = Arc::new(Flag::default());
        writer.connected(&handle);
        assert!(!live.opening("h", Terminal));
        let failed = live.open("h", Terminal, "fp".into());
        drop(failed);
        assert!(!live.opening("h", Terminal));
    }
}
