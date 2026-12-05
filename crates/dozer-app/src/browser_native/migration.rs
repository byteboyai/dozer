//! 一次性「浏览器已升级,需要重新登录」说明条的宿主侧判据与「已读」持久化。
//!
//! - 判据只检测旧 WebKit 数据是否**存在**,不读内容、不删除:默认 `WKWebsiteDataStore`(wry 浏览器面板
//!   没有设置独立标识时用的那个)的 Cookie 文件 `~/Library/Cookies/<bundle>.binarycookies`,或
//!   `~/Library/WebKit/<bundle>/WebsiteData/{LocalStorage,IndexedDB}` 里有条目。
//! - tab / 书签与它无关:tab 是面板内存状态(不落盘),书签在 dozerd 的数据库;所以升级后书签原样保留。
//! - 「已读」是 `<state>/browser/cef/migration-notice-dismissed` 一个空文件(面板没有现成的偏好持久化通道,
//!   与 CEF profile 标记同处 state 目录,随 `DOZER_STATE_DIR` 隔离)。

use std::path::{Path, PathBuf};

/// 旧 WebKit 数据所属的应用 bundle id(`packaging/macos/Info.plist`)。
const BUNDLE_ID: &str = "com.byteboy.dozer";

fn dir_has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// 旧 WebKit 数据是否存在(只检测存在)。`library` 是 `~/Library`。
pub(crate) fn legacy_webkit_data_present(library: &Path, bundle_id: &str) -> bool {
    if library
        .join("Cookies")
        .join(format!("{bundle_id}.binarycookies"))
        .is_file()
    {
        return true;
    }
    let data = library.join("WebKit").join(bundle_id).join("WebsiteData");
    ["LocalStorage", "IndexedDB"]
        .iter()
        .any(|name| dir_has_entries(&data.join(name)))
}

pub(crate) fn dismissed_marker(state_dir: &Path) -> PathBuf {
    state_dir.join("browser/cef/migration-notice-dismissed")
}

/// 说明条是否该显示:检测到旧数据,且还没读过。
pub(crate) fn notice_pending(library: &Path, state_dir: &Path, bundle_id: &str) -> bool {
    legacy_webkit_data_present(library, bundle_id) && !dismissed_marker(state_dir).exists()
}

/// 持久化「已读」。
pub(crate) fn mark_dismissed(state_dir: &Path) -> std::io::Result<()> {
    let marker = dismissed_marker(state_dir);
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(marker, b"")
}

/// 生产入口:用真实的 `~/Library` 与产品 state 目录。
pub(crate) fn notice_pending_now() -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    notice_pending(
        &Path::new(&home).join("Library"),
        &dozer_core::paths::state_dir(),
        BUNDLE_ID,
    )
}

pub(crate) fn mark_dismissed_now() -> std::io::Result<()> {
    mark_dismissed(&dozer_core::paths::state_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dozer-migration-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detection_needs_cookies_or_stored_site_data_and_never_modifies_it() {
        let library = scratch("detect-lib");
        assert!(
            !legacy_webkit_data_present(&library, "x.y"),
            "空目录没有旧数据"
        );
        // 空的 LocalStorage 目录不算(WebKit 总会建出空目录)。
        let data = library.join("WebKit/x.y/WebsiteData");
        std::fs::create_dir_all(data.join("LocalStorage")).unwrap();
        assert!(!legacy_webkit_data_present(&library, "x.y"));
        std::fs::write(data.join("LocalStorage/site.localstorage"), b"keep me").unwrap();
        assert!(legacy_webkit_data_present(&library, "x.y"));
        assert_eq!(
            std::fs::read(data.join("LocalStorage/site.localstorage")).unwrap(),
            b"keep me",
            "检测不得改动旧数据"
        );
        // 只有 Cookie 文件也算。
        let library2 = scratch("detect-cookie");
        std::fs::create_dir_all(library2.join("Cookies")).unwrap();
        std::fs::write(library2.join("Cookies/x.y.binarycookies"), b"c").unwrap();
        assert!(legacy_webkit_data_present(&library2, "x.y"));
        assert!(!legacy_webkit_data_present(&library2, "other.app"));
    }

    #[test]
    fn notice_is_pending_once_then_stays_dismissed_across_restarts() {
        let library = scratch("once-lib");
        let state = scratch("once-state");
        std::fs::create_dir_all(library.join("Cookies")).unwrap();
        std::fs::write(library.join("Cookies/x.y.binarycookies"), b"c").unwrap();
        assert!(notice_pending(&library, &state, "x.y"), "首次启动提示");
        mark_dismissed(&state).unwrap();
        // 「重启」:全部从磁盘重新判断。
        assert!(!notice_pending(&library, &state, "x.y"), "已读后不再提示");
        // 旧数据仍在(没有被删)。
        assert!(legacy_webkit_data_present(&library, "x.y"));
    }

    #[test]
    fn fresh_install_without_legacy_data_never_shows_the_notice() {
        let library = scratch("fresh-lib");
        let state = scratch("fresh-state");
        assert!(!notice_pending(&library, &state, "x.y"));
    }
}
