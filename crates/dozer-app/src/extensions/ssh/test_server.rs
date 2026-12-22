//! 测试用的进程内最小 SSH 服务端(只监听回环地址):接受 `test` 用户的任意口令,
//! 按 `exec` 的命令字符串返回预设的输出与退出方式,不真的执行任何命令;`sftp` 子系统见
//! `test_sftp_server`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use russh::server::{self, Auth, Msg, Server as _, Session};
use russh::{Channel, ChannelId, Sig};

use super::test_sftp_server::{Quirks, SftpServer};

/// 放行任何主机密钥的客户端 handler;不读写用户的 `known_hosts`。
pub(crate) struct PermissiveHandler;

impl russh::client::Handler for PermissiveHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::ssh_key::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// 起一台服务端并完成一次真实握手 + 口令认证,返回端口与已连接的客户端 handle。
/// 服务端任务随测试的 tokio 运行时一起结束。
pub(crate) async fn start_and_connect() -> (u16, russh::client::Handle<PermissiveHandler>) {
    start_with(Quirks::default()).await
}

pub(super) async fn start_with(quirks: Quirks) -> (u16, russh::client::Handle<PermissiveHandler>) {
    let key = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
        .expect("generate host key");
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    tokio::spawn(async move { TestServer(quirks).run_on_socket(config, &listener).await });

    let mut handle = russh::client::connect(
        Arc::new(russh::client::Config::default()),
        ("127.0.0.1", port),
        PermissiveHandler,
    )
    .await
    .expect("connect to the test server");
    let auth = handle
        .authenticate_password("test", "any")
        .await
        .expect("authenticate");
    assert!(matches!(auth, russh::client::AuthResult::Success));
    (port, handle)
}

struct TestServer(Quirks);

impl server::Server for TestServer {
    type Handler = Connection;

    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Connection {
        Connection {
            quirks: self.0,
            ..Connection::default()
        }
    }
}

#[derive(Default)]
struct Connection {
    quirks: Quirks,
    /// 已打开、还没有请求子系统的 channel。
    channels: HashMap<ChannelId, Channel<Msg>>,
    opened: usize,
    /// 故意不回应的打开请求;丢弃它会自动回绝。
    unanswered: Vec<server::ChannelOpenHandle>,
    /// 正在"读 stdin"的 `cat`:收到客户端 EOF 才退出。
    waiting_for_eof: HashSet<ChannelId>,
}

fn finish(session: &mut Session, channel: ChannelId, code: u32) -> Result<(), russh::Error> {
    session.exit_status_request(channel, code)?;
    session.eof(channel)?;
    session.close(channel)
}

impl server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, _password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == "test" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.opened += 1;
        if self.quirks.silent_after_first_channel && self.opened > 1 {
            self.unanswered.push(reply);
            return Ok(());
        }
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.channels.remove(&channel) {
            Some(opened) if name == "sftp" => {
                session.channel_success(channel)?;
                russh_sftp::server::run(opened.into_stream(), SftpServer::new(self.quirks)).await;
                Ok(())
            }
            _ => session.channel_failure(channel),
        }
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match data {
            // 完全不回应,用来触发超时。
            b"sleep" => return Ok(()),
            b"refuse" => return session.channel_failure(channel),
            // 让整条连接在命令执行中途断开。
            b"drop" => return Err(russh::Error::Disconnect),
            _ => session.channel_success(channel)?,
        }
        match data {
            b"echo hi" => {
                session.data(channel, &b"hi\n"[..])?;
                finish(session, channel, 0)
            }
            b"fail" => {
                session.extended_data(channel, 1, &b"boom\n"[..])?;
                finish(session, channel, 3)
            }
            b"both" => {
                session.data(channel, &b"out\n"[..])?;
                session.extended_data(channel, 1, &b"err\n"[..])?;
                finish(session, channel, 0)
            }
            b"cat" => {
                self.waiting_for_eof.insert(channel);
                Ok(())
            }
            // 先吐一点输出,然后一直不结束。
            b"partial" => session.data(channel, &b"so far\n"[..]),
            b"big" => {
                session.data(channel, vec![b'x'; 200_000])?;
                finish(session, channel, 0)
            }
            b"badutf8" => {
                session.data(channel, &[0x66u8, 0x6f, 0xff, 0xfe, 0x6f][..])?;
                finish(session, channel, 0)
            }
            // 输出后直接关闭,不上报任何退出状态(有的服务器就是这样)。
            b"nostatus" => {
                session.data(channel, &b"quiet\n"[..])?;
                session.eof(channel)?;
                session.close(channel)
            }
            b"killed" => {
                session.exit_signal_request(channel, Sig::KILL, false, "", "")?;
                session.eof(channel)?;
                session.close(channel)
            }
            _ => finish(session, channel, 127),
        }
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.waiting_for_eof.remove(&channel) {
            finish(session, channel, 0)?;
        }
        Ok(())
    }
}
