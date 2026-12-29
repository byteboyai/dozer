//! 界面上显示的时间一律用本机时区。各面板自己做民用历换算(不引入
//! chrono/time),换算前先在这里把 Unix 秒平移到本地。

/// 把 Unix 秒平移成"本机时区的秒数",按 UTC 公式换算它就得到本地墙上时间。
/// 偏移按 `unix_secs` 那一刻取(跨夏令时正确);取不到时区时原样返回。
pub fn to_local_secs(unix_secs: i64) -> i64 {
    let t = unix_secs as libc::time_t;
    // SAFETY: `localtime_r` 只写入我们传入的、已零初始化的 `tm`,线程安全。
    let offset = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i64
        }
    };
    unix_secs.saturating_add(offset)
}
