//! 从 `.app` 包里读出"这是哪个版本发的包"。
//!
//! `dozerd` 是常驻进程,换了 `.app` 之后它还在旧版本上跑;GUI 与它握手时要比较双方的发布版本,
//! 才能提醒用户重启(见 `Reply::Hello::release`)。守护进程自己的 crate 版本不随发版升,
//! 所以拿包的 `Info.plist` 里的 `CFBundleShortVersionString` 当发布版本。

use std::path::Path;

/// `exe` 是 `<X>.app/Contents/MacOS/<bin>` 时,返回 `<X>.app/Contents/Info.plist` 里的
/// `CFBundleShortVersionString`;不在 `.app` 里(开发构建)、读不到或不规范都返回 `None`。
pub fn bundle_release(exe: &Path) -> Option<String> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    if macos.file_name()? != "MacOS"
        || contents.file_name()? != "Contents"
        || app.extension()? != "app"
    {
        return None;
    }
    let plist = std::fs::read_to_string(contents.join("Info.plist")).ok()?;
    short_version(&plist)
}

/// `<key>CFBundleShortVersionString</key>` 后面紧跟的 `<string>` 的内容。plist 是我们自己的打包脚本
/// 写的 XML,结构固定,不值得为这一个字段引入 plist 解析依赖。
fn short_version(plist: &str) -> Option<String> {
    let after_key = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let value = after_key
        .split("<string>")
        .nth(1)?
        .split("</string>")
        .next()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// 当前进程所在 `.app` 的发布版本。包会在进程运行期间被替换,所以调用方要在**启动时**读一次并缓存,
/// 不要之后再读(那时读到的是新包的版本)。
pub fn current_bundle_release() -> Option<String> {
    bundle_release(&std::env::current_exe().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(plist: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let macos = dir.path().join("Dozer AI Coder.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        if let Some(text) = plist {
            std::fs::write(macos.parent().unwrap().join("Info.plist"), text).unwrap();
        }
        let exe = macos.join("dozerd");
        (dir, exe)
    }

    const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Dozer AI Coder</string>
<key>CFBundleShortVersionString</key>
<string>0.5.394</string>
<key>CFBundleVersion</key><string>394</string>
</dict></plist>"#;

    #[test]
    fn reads_the_short_version_from_the_bundle_plist() {
        let (_dir, exe) = bundle(Some(PLIST));
        assert_eq!(bundle_release(&exe).as_deref(), Some("0.5.394"));
    }

    #[test]
    fn a_binary_outside_an_app_bundle_has_no_release() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("target/debug/dozerd");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(bundle_release(&exe), None);
    }

    #[test]
    fn a_missing_or_unusable_plist_has_no_release() {
        let (_a, exe) = bundle(None);
        assert_eq!(bundle_release(&exe), None);
        let (_b, exe) = bundle(Some("<plist><dict></dict></plist>"));
        assert_eq!(bundle_release(&exe), None);
        let (_c, exe) = bundle(Some(
            "<key>CFBundleShortVersionString</key><string>  </string>",
        ));
        assert_eq!(bundle_release(&exe), None);
    }
}
