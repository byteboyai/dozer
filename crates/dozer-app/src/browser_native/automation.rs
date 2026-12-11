//! Browser Use adapter. Only this layer touches native webview handles, on the GUI thread.
use super::*;

impl BrowserNative {
    /// Native v2 Browser Use request from the daemon. `state` is the browser
    /// panel of the project the request scoped to: the v2 tab actions change the
    /// tab list, which lives there rather than in the engine.
    #[cfg(feature = "cef-browser")]
    pub(crate) fn run_v2(
        &mut self,
        request: &dozer_core::browser_use::v2::BrowserRequestV2,
        state: Option<&mut browser::State>,
    ) -> Option<dozer_core::browser_use::v2::BrowserResultV2> {
        self.cef.run_v2(request, state)
    }

    #[cfg(not(feature = "cef-browser"))]
    pub(crate) fn run_v2(
        &mut self,
        request: &dozer_core::browser_use::v2::BrowserRequestV2,
        _state: Option<&mut browser::State>,
    ) -> Option<dozer_core::browser_use::v2::BrowserResultV2> {
        Some(dozer_core::browser_use::v2::BrowserResultV2::failure(
            request,
            dozer_core::browser_use::v2::OperationStateV2::Failed,
            dozer_core::browser_use::v2::BrowserErrorV2::new(
                dozer_core::browser_use::v2::ErrorClassV2::UnsupportedCapability,
                "CEF browser backend is not enabled",
            ),
        ))
    }

    /// Context and panel tab id for a v2 target ref, so a v2 navigation can be
    /// mirrored into the owning project's tab list. `None` when the engine does
    /// not know the target.
    #[cfg(feature = "cef-browser")]
    pub(crate) fn tab_for_v2_target(
        &self,
        target: &dozer_core::browser_use::v2::TargetRef,
    ) -> Option<(Context, usize)> {
        self.cef.tab_for_target(&target.target_id)
    }

    #[cfg(not(feature = "cef-browser"))]
    pub(crate) fn tab_for_v2_target(
        &self,
        _target: &dozer_core::browser_use::v2::TargetRef,
    ) -> Option<(Context, usize)> {
        None
    }
}
