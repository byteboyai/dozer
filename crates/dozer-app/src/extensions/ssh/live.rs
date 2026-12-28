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
}
