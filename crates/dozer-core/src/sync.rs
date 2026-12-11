//! 互斥锁的毒化恢复。
//!
//! `std::sync::Mutex` 在持锁线程 panic 后进入"毒化"状态,之后每次
//! `lock().unwrap()` 都会 panic——dozerd 里一个后台任务崩在临界区内,整个
//! daemon 就会被后续所有请求连锁打死。但临界区里的数据几乎都是"最后一次
//! 成功写入的缓存/表",按现有内容继续读比整进程死掉好得多,所以这里统一
//! 改成"记一条 warn,拿 guard 继续"。
//!
//! 不引入 `parking_lot`:行为差异(不毒化)会让这类故障静默,失去诊断线索。

crate::scope!(LOG, module, "sync");

/// 加锁失败时按现有数据继续,不 panic。
pub trait LockRecover<T> {
    /// 加锁;若锁已被 panic 毒化,记一条 warn 并返回内部 guard。
    ///
    /// `what` 是调用方给的锁位置描述(如 `"session.pty_pool"`),进日志用于
    /// 定位是哪把锁被打断过。
    fn lock_recover(&self, what: &'static str) -> std::sync::MutexGuard<'_, T>;
}

impl<T> LockRecover<T> for std::sync::Mutex<T> {
    fn lock_recover(&self, what: &'static str) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| {
            crate::log_warn!(
                LOG,
                "锁被毒化,按现有数据继续(持锁线程 panic 时可能有半更新状态): {what}"
            );
            poisoned.into_inner()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::LockRecover;
    use std::sync::{Arc, Mutex};

    #[test]
    fn lock_recover_on_healthy_mutex_is_plain_lock() {
        let m = Mutex::new(42);
        assert_eq!(*m.lock_recover("healthy"), 42);
        *m.lock_recover("healthy") = 43;
        assert_eq!(*m.lock_recover("healthy"), 43);
    }

    #[test]
    fn lock_recover_returns_guard_after_poison() {
        let m = Arc::new(Mutex::new(vec![1, 2, 3]));
        let poisoned = Arc::clone(&m);
        // 在持锁时 panic,把锁毒化。
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock().unwrap();
            panic!("持锁 panic");
        })
        .join();
        assert!(m.is_poisoned(), "前提:锁确实被毒化");

        // 毒化后普通 lock 会 Err,lock_recover 必须仍然给出 guard 且数据可读。
        assert!(m.lock().is_err());
        let guard = m.lock_recover("test.vec");
        assert_eq!(*guard, vec![1, 2, 3]);
        drop(guard);
        // 恢复一次之后,后续还能正常写,不会因为 poison 标记继续失败。
        *m.lock_recover("test.vec") = vec![9];
        assert_eq!(*m.lock_recover("test.vec"), vec![9]);
    }
}
