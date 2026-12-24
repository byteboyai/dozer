//! 守护进程自己的"发布版本":启动时读一次所在 `.app` 的版本,握手时报给 GUI。
//!
//! 换了 `.app` 之后常驻的旧 `dozerd` 还在旧代码上跑,而 crate 版本不随发版升,所以版本取包的
//! `Info.plist`。必须在启动时读并缓存:包被替换之后再读,读到的就是新包的版本,会把"落后"藏起来。

use dozer_core::protocol::Reply;
use std::sync::OnceLock;

static START_RELEASE: OnceLock<Option<String>> = OnceLock::new();

/// 本进程启动时所在 `.app` 的发布版本;不在 `.app` 里(开发构建)为 `None`。第一次调用时读取。
pub fn start_release() -> Option<String> {
    START_RELEASE
        .get_or_init(dozer_core::bundle::current_bundle_release)
        .clone()
}

/// `Request::Hello` 的应答。
pub fn hello_reply(release: Option<String>) -> Reply {
    Reply::Hello {
        protocol: dozer_core::protocol::PROTOCOL_VERSION,
        product: dozer_core::paths::product().name.to_string(),
        release,
        fingerprint: Some(dozer_fingerprint::DOZERD.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_reports_the_release_the_daemon_started_with() {
        let Reply::Hello {
            protocol,
            product,
            release,
            fingerprint,
        } = hello_reply(Some("0.5.394".into()))
        else {
            panic!("expected hello");
        };
        assert_eq!(protocol, dozer_core::protocol::PROTOCOL_VERSION);
        assert_eq!(product, dozer_core::paths::product().name);
        assert_eq!(release.as_deref(), Some("0.5.394"));
        assert_eq!(fingerprint.as_deref(), Some(dozer_fingerprint::DOZERD));
    }

    #[test]
    fn a_daemon_outside_a_bundle_reports_no_release() {
        let Reply::Hello { release, .. } = hello_reply(None) else {
            panic!("expected hello");
        };
        assert_eq!(release, None);
    }

    /// 缓存:第二次读不会重新去读磁盘上(可能已被替换的)包。
    #[test]
    fn the_start_release_is_read_once() {
        assert_eq!(start_release(), start_release());
    }
}
