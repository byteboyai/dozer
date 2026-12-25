//! 记忆详情网页(`dozer://memory-content/`)的宿主侧:固定单槽 webview 的状态
//! 推送与事件处理。协议与事件映射在 `dozer_panel_project::memory_web`。

use dozer_panel_project::memory_web::{self, PROTOCOL_VERSION, WebEvent};

use super::*;

dozer_core::scope!(LOG, panel, "project");

/// 页面是否就绪、上次送达的载荷。
#[derive(Debug, Default)]
pub(crate) struct MemoryWebPush {
    ready: bool,
    revision: u64,
    sent: Option<String>,
}

impl MemoryWebPush {
    /// 需要推送时返回要执行的脚本。webview 不在时清掉状态,重建后重新补推。
    fn script(&mut self, available: bool, payload: Option<String>) -> Option<String> {
        if !available {
            self.ready = false;
            self.sent = None;
            return None;
        }
        let payload = payload.filter(|p| self.ready && self.sent.as_ref() != Some(p))?;
        self.revision += 1;
        let envelope = format!(
            r#"{{"protocol_version":{PROTOCOL_VERSION},"revision":{},"payload":{payload}}}"#,
            self.revision
        );
        self.sent = Some(payload);
        let literal = serde_json::to_string(&envelope).ok()?;
        Some(format!("window.__dozer?.dispatch({literal});"))
    }
}

impl App {
    pub fn memory_content_scripts(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        let available = available_webview_ids.contains(&MEMORY_CONTENT_ID_OFFSET);
        let locale = self.locale.active_locale();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let payload = available
            .then(|| self.active_workspace())
            .flatten()
            .and_then(|ws| memory_web::payload(&ws.project_panel, locale, now))
            .map(|v| v.to_string());
        self.memory_web
            .script(available, payload)
            .into_iter()
            .map(|s| (MEMORY_CONTENT_ID_OFFSET, s))
            .collect()
    }

    pub(crate) fn on_memory_webview_event(&mut self, event: WebEvent) {
        match &event {
            WebEvent::Ready => {
                self.memory_web.ready = true;
                self.memory_web.sent = None;
                return;
            }
            WebEvent::Failed { reason } => {
                dozer_core::log_warn!(LOG, %reason, "记忆详情网页报错");
                return;
            }
            _ => {}
        }
        let Some(ws) = self.active_workspace() else {
            return;
        };
        for message in memory_web::messages_for(&ws.project_panel, event) {
            self.update(Message::Project(message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pushes_only_when_ready_and_changed_and_again_after_rebuild() {
        let mut push = MemoryWebPush::default();
        let p = || Some(r#"{"id":1}"#.to_string());
        assert!(push.script(true, p()).is_none(), "未就绪不推");
        push.ready = true;
        assert!(push.script(true, p()).unwrap().contains("revision"));
        assert!(push.script(true, p()).is_none(), "没变化不重推");
        assert!(push.script(false, p()).is_none());
        assert!(!push.ready, "webview 没了要等新页面重新报就绪");
    }
}
