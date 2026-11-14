//! Suggestions combine global domains with the current project's history cache.
//! Persistence is owned by the injected browser service, never by the panel.
use crate::{Message, State};
use dozer_panel_host::RequestTokenWrapExt;
use dozer_services::BookmarkService;
use std::sync::Arc;

const LIMIT: usize = 6;
const HISTORY_LIMIT: usize = 500;

#[derive(Default)]
pub(crate) struct Autocomplete {
    pub history: Vec<String>,
    pub domains: Vec<String>,
    pub suggestions: Vec<String>,
    pub selected: Option<usize>,
    scope: Option<Option<i64>>,
    requested: bool,
    loading: bool,
    loaded: bool,
}

fn searchable(url: &str) -> String {
    url.trim()
        .to_lowercase()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.")
        .to_owned()
}

pub(crate) fn history_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    url.len() <= 8192
        && !rest.is_empty()
        && !rest.split('/').next().unwrap_or_default().contains('@')
}

impl State {
    pub(crate) fn ensure_address_data(
        &mut self,
        project_id: Option<i64>,
        service: &Arc<dyn BookmarkService>,
        handle: &tokio::runtime::Handle,
        emit: impl Fn(Message) + Send + 'static,
    ) {
        if self.autocomplete.scope != Some(project_id) {
            self.requests.invalidate("browser-address-data");
            self.autocomplete = Autocomplete {
                scope: Some(project_id),
                ..Default::default()
            };
        }
        if self.autocomplete.loaded || self.autocomplete.loading {
            return;
        }
        self.autocomplete.loading = true;
        let emit = self
            .requests
            .begin(project_id, "browser-address-data")
            .wrap(emit, Message::AsyncResult);
        let service = service.clone();
        handle.spawn(async move {
            let domains = service.list_browser_domains().await;
            let history = match project_id {
                Some(id) => service.list_browser_history(id).await,
                None => Ok(Vec::new()),
            };
            emit(Message::AddressDataLoaded(project_id, domains, history));
        });
    }

    pub(crate) fn apply_address_data(
        &mut self,
        project_id: Option<i64>,
        domains: Result<Vec<String>, dozer_services::ServiceError>,
        history: Result<Vec<String>, dozer_services::ServiceError>,
    ) {
        if self.autocomplete.scope != Some(project_id) {
            return;
        }
        self.autocomplete.loading = false;
        self.autocomplete.loaded = domains.is_ok() && history.is_ok();
        match domains {
            Ok(domains) => self.autocomplete.domains = domains,
            Err(error) => {
                tracing::debug!(target: "dozer::panel::web", error = %error, "Could not load common domains")
            }
        }
        match history {
            Ok(history) => {
                // Visits received while the initial read was in flight stay at the front.
                for url in history {
                    if !self.autocomplete.history.contains(&url) {
                        self.autocomplete.history.push(url);
                    }
                }
                self.autocomplete.history.truncate(HISTORY_LIMIT);
            }
            Err(error) => {
                tracing::debug!(target: "dozer::panel::web", error = %error, "Could not load project browser history")
            }
        }
        if self.autocomplete.requested {
            self.suggest_addresses();
        }
    }

    pub(crate) fn record_address(
        &mut self,
        project_id: Option<i64>,
        url: &str,
        service: &Arc<dyn BookmarkService>,
        handle: &tokio::runtime::Handle,
    ) {
        let Some(project_id) = project_id else {
            return;
        };
        if !history_url(url) {
            return;
        }
        self.autocomplete.history.retain(|entry| entry != url);
        self.autocomplete.history.insert(0, url.to_owned());
        self.autocomplete.history.truncate(HISTORY_LIMIT);
        let service = service.clone();
        let url = url.to_owned();
        handle.spawn(async move {
            if let Err(error) = service.record_browser_visit(project_id, url).await {
                tracing::warn!(target: "dozer::panel::web", error = %error, "Could not save project browser history");
            }
        });
    }

    pub(crate) fn suggest_addresses(&mut self) {
        self.autocomplete.suggestions.clear();
        self.autocomplete.selected = None;
        self.autocomplete.requested = true;
        let query = searchable(self.tabs.addr_buffer());
        if query.is_empty() {
            return;
        }
        for prefix in [true, false] {
            for url in &self.autocomplete.history {
                let candidate = searchable(url);
                if candidate.contains(&query) && candidate.starts_with(&query) == prefix {
                    self.autocomplete.suggestions.push(url.clone());
                }
            }
        }
        for domain in &self.autocomplete.domains {
            let domain = searchable(domain);
            if domain.starts_with(&query)
                && !self
                    .autocomplete
                    .suggestions
                    .iter()
                    .any(|s| searchable(s).trim_end_matches('/') == domain)
            {
                self.autocomplete
                    .suggestions
                    .push(format!("https://{domain}"));
            }
        }
        self.autocomplete.suggestions.truncate(LIMIT);
    }

    pub fn addr_suggestions_open(&self) -> bool {
        !self.autocomplete.suggestions.is_empty()
    }

    pub fn dismiss_addr_suggestions(&mut self) {
        self.autocomplete.suggestions.clear();
        self.autocomplete.selected = None;
        self.autocomplete.requested = false;
    }

    pub(crate) fn step_addr_suggestion(&mut self, backwards: bool) {
        let len = self.autocomplete.suggestions.len();
        if len == 0 {
            return;
        }
        self.autocomplete.selected = Some(match self.autocomplete.selected {
            None => {
                if backwards {
                    len - 1
                } else {
                    0
                }
            }
            Some(i) => {
                if backwards {
                    (i + len - 1) % len
                } else {
                    (i + 1) % len
                }
            }
        });
    }

    /// Shared by the view and the host's native webview bounds.
    pub fn addr_suggestions_extra_px(&self, gap: f32) -> f32 {
        if !self.addr_suggestions_open() {
            return 0.0;
        }
        self.autocomplete.suggestions.len() as f32 * Self::addr_suggestion_row_px() + gap
    }

    pub(crate) fn addr_suggestion_row_px() -> f32 {
        byteui::theme::geometry::tab_button_size() + 8.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{testing, update};

    fn loaded(scope: Option<i64>) -> State {
        let mut state = State::default();
        state.autocomplete.scope = Some(scope);
        state.autocomplete.loaded = true;
        state.autocomplete.domains = vec![
            "github.com".into(),
            "google.com".into(),
            "bilibili.com".into(),
        ];
        state.set_addr_focused(true);
        state
    }

    #[test]
    fn suggestions_combine_global_domains_with_only_current_project_history() {
        let mut state = loaded(Some(1));
        state.autocomplete.history = vec![
            "https://github.com/byteboyai".into(),
            "https://example.com/github".into(),
        ];
        state.tabs.set_addr_buffer("GI".into());
        state.suggest_addresses();
        assert_eq!(
            state.autocomplete.suggestions,
            vec![
                "https://github.com/byteboyai",
                "https://example.com/github",
                "https://github.com"
            ]
        );
        state.tabs.set_addr_buffer("https://www.git".into());
        state.suggest_addresses();
        assert_eq!(
            state.autocomplete.suggestions[0],
            "https://github.com/byteboyai"
        );
        state
            .autocomplete
            .history
            .push("https://github.com/".into());
        state.suggest_addresses();
        assert!(
            !state
                .autocomplete
                .suggestions
                .contains(&"https://github.com".into())
        );
    }

    #[test]
    fn late_reads_keep_new_visits_and_do_not_reopen_dismissed_suggestions() {
        let mut state = loaded(Some(1));
        state.autocomplete.history = vec!["https://github.com/new".into()];
        state.tabs.set_addr_buffer("git".into());
        state.suggest_addresses();
        state.apply_address_data(
            Some(1),
            Ok(vec!["github.com".into()]),
            Ok(vec!["https://github.com/old".into()]),
        );
        assert_eq!(
            state.autocomplete.history,
            vec!["https://github.com/new", "https://github.com/old"]
        );
        state.dismiss_addr_suggestions();
        state.apply_address_data(Some(1), Ok(vec![]), Ok(vec![]));
        assert!(!state.addr_suggestions_open());
        state.apply_address_data(
            Some(2),
            Ok(vec!["wrong.com".into()]),
            Ok(vec!["https://wrong.com".into()]),
        );
        assert!(
            !state
                .autocomplete
                .history
                .contains(&"https://wrong.com".into())
        );
    }

    #[test]
    fn keyboard_submit_click_and_escape_preserve_navigation_behavior() {
        let runtime = testing::runtime();
        let service = testing::FakeBookmark::default().into_service();
        let mut state = loaded(Some(1));
        let send = |state: &mut State, msg| {
            update(state, msg, Some(1), &service, runtime.handle(), |_| {})
        };
        send(&mut state, Message::AddrInput("gi".into()));
        send(&mut state, Message::AddrSuggestionStep(true));
        assert_eq!(state.autocomplete.selected, Some(0));
        send(&mut state, Message::AddrSubmit);
        assert_eq!(state.tabs.tabs()[0].url, "https://github.com");
        assert_eq!(state.tab_count(), 1);
        send(&mut state, Message::AddrInput("goo".into()));
        send(&mut state, Message::AddrSuggestionsDismiss);
        assert_eq!(state.addr_text(), "goo");
        send(&mut state, Message::AddrSubmit);
        assert_eq!(state.tabs.tabs()[0].url, "https://goo");
        send(&mut state, Message::AddrInput("gi".into()));
        let chosen = state.autocomplete.suggestions[0].clone();
        state.set_addr_focused(false);
        send(&mut state, Message::AddrSuggestionAccept(chosen));
        assert_eq!(state.tabs.tabs()[0].url, "https://github.com");
        assert_eq!(state.addr_suggestions_extra_px(4.0), 0.0);
    }

    #[test]
    fn homepage_does_not_record_history_and_scope_changes_clear_cache() {
        let runtime = testing::runtime();
        let service = testing::FakeBookmark::default().into_service();
        let mut state = loaded(None);
        state.record_address(None, "https://example.com/home", &service, runtime.handle());
        assert!(state.autocomplete.history.is_empty());
        state
            .autocomplete
            .history
            .push("https://project-a.com".into());
        state.ensure_address_data(Some(2), &service, runtime.handle(), |_| {});
        assert!(state.autocomplete.history.is_empty());
        assert!(state.autocomplete.domains.is_empty());
    }
}

#[cfg(test)]
mod service_tests {
    use super::*;
    use crate::{testing, update};

    #[test]
    fn async_data_load_refreshes_typed_query_and_saves_only_project_visits() {
        let runtime = testing::runtime();
        let fake = testing::FakeBookmark::default().with_browser_data(
            vec!["github.com".into()],
            7,
            vec!["https://github.com/project-seven".into()],
        );
        let service = fake.clone().into_service();
        let mut state = State::default();
        state.set_addr_focused(true);
        let (tx, rx) = std::sync::mpsc::channel();
        update(
            &mut state,
            Message::AddrInput("git".into()),
            Some(7),
            &service,
            runtime.handle(),
            move |msg| {
                tx.send(msg).unwrap();
            },
        );
        let response = rx.recv_timeout(testing::TIMEOUT).unwrap();
        update(
            &mut state,
            response,
            Some(7),
            &service,
            runtime.handle(),
            |_| {},
        );
        assert_eq!(
            state.autocomplete.suggestions,
            vec!["https://github.com/project-seven", "https://github.com"]
        );
        let id = state.active_webview_id().unwrap();
        update(
            &mut state,
            Message::Loaded(id, "https://github.com/new".into()),
            Some(7),
            &service,
            runtime.handle(),
            |_| {},
        );
        // Wait for the queued service call before checking its project identity.
        runtime.block_on(async {
            tokio::time::timeout(testing::TIMEOUT, async {
                while fake.browser_visits().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        });
        assert_eq!(
            fake.browser_visits(),
            vec![(7, "https://github.com/new".into())]
        );
    }
}
