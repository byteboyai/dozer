//! Git 提交详情网页的固定单槽 Surface 包装。
//!
//! 与 `CodeHealthSurface`/`UsageSurface` 同构:身份为
//! `(instance, SurfaceSlot(GIT_COMMIT_CONTENT_ID_OFFSET), generation)`,
//! 原生实例销毁重建时递增 generation,旧代的 ready/IPC 被路由层拒绝;
//! `revision` 跨重建单调递增,新 host 实例从零开始恒接受。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytehost_core::{PanelInstanceId, SurfaceId, SurfaceSlot};
use dozer_panel_host::SingleSlotSurface;

use super::detail::{GitCommitViewPayload, encode_git_commit_push};

type GitCommitStamped = dozer_model::Stamped<GitCommitViewPayload>;

pub(crate) const GIT_COMMIT_SURFACE_SLOT: u32 = crate::app::GIT_COMMIT_CONTENT_ID_OFFSET as u32;

pub(crate) struct GitCommitSurface {
    inner: SingleSlotSurface<GitCommitStamped>,
}

impl Default for GitCommitSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl GitCommitSurface {
    pub(crate) fn new() -> Self {
        let instance = PanelInstanceId::new(0, 0);
        let slot = SurfaceSlot(GIT_COMMIT_SURFACE_SLOT);
        let revision = Arc::new(AtomicU64::new(0));
        let factory_revision = Arc::clone(&revision);
        let inner = SingleSlotSurface::new(instance, slot, move || {
            let revision = Arc::clone(&factory_revision);
            Box::new(move |stamped: &GitCommitStamped| {
                let rev = revision.fetch_add(1, Ordering::Relaxed) + 1;
                let (locale, payload) = stamped.clone().into_parts();
                crate::preview::dispatch_script(&encode_git_commit_push(rev, Some(locale), payload))
            })
        });
        Self { inner }
    }

    pub(crate) fn id(&self) -> SurfaceId {
        self.inner.id()
    }

    pub(crate) fn observe_instance(&mut self, in_pool: bool, native_replaced: bool) {
        self.inner.observe_instance(in_pool, native_replaced);
    }

    pub(crate) fn apply_ready(&mut self) {
        self.inner.apply_ready();
    }

    pub(crate) fn set_desired(&mut self, payload: GitCommitStamped) {
        self.inner.set_desired(payload);
    }

    pub(crate) fn take_pending_script(&mut self) -> Option<(usize, String)> {
        self.inner
            .take_pending_script()
            .map(|(slot, script)| (slot as usize, script))
    }

    pub(crate) fn accepts(&self, id: Option<SurfaceId>) -> bool {
        self.inner.accepts(id)
    }

    #[cfg(test)]
    pub(crate) fn route_of(&self, id: SurfaceId) -> bytehost_desktop::surface::Routed {
        self.inner.route_of(id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::detail::CommitViewDto;
    use super::*;
    use crate::app::GitDiffMode;

    fn payload() -> GitCommitStamped {
        dozer_model::Stamped::new(
            dozer_model::LocaleStamp {
                ui_locale: dozer_model::Locale::default_locale(),
                locale_revision: 0,
            },
            GitCommitViewPayload {
                mode: GitDiffMode::Split,
                selected_file: None,
                view: CommitViewDto::Empty,
                full_file: None,
            },
        )
    }

    #[test]
    fn pending_push_requires_ready_and_changes() {
        let mut s = GitCommitSurface::new();
        s.observe_instance(true, false);
        s.set_desired(payload());
        assert!(s.take_pending_script().is_none(), "未 ready 不推");
        s.apply_ready();
        assert!(s.take_pending_script().is_some(), "ready 首推");
        s.set_desired(payload());
        assert!(s.take_pending_script().is_none(), "同值不重推");
    }

    #[test]
    fn stale_generation_ipc_is_rejected_after_rebuild() {
        let mut s = GitCommitSurface::new();
        s.observe_instance(true, false);
        s.apply_ready();
        let old = s.id();
        s.observe_instance(false, false);
        s.observe_instance(true, false);
        assert!(!s.route_of(old).is_accepted(), "旧代数归属被拒");
        assert!(s.route_of(s.id()).is_accepted(), "当前代数接受");
        assert!(!s.accepts(Some(old)));
        assert!(!s.accepts(None));
        assert!(s.accepts(Some(s.id())));
    }

    #[test]
    fn revision_is_monotonic_across_rebuilds() {
        let mut s = GitCommitSurface::new();
        s.observe_instance(true, false);
        s.apply_ready();
        s.set_desired(payload());
        let (_, first) = s.take_pending_script().expect("首推");
        assert!(first.contains(r#"revision\":1"#), "{first}");
        s.observe_instance(false, false);
        s.observe_instance(true, false);
        s.apply_ready();
        s.set_desired(payload());
        let (_, second) = s.take_pending_script().expect("重建后重发");
        assert!(second.contains(r#"revision\":2"#), "{second}");
    }
}
