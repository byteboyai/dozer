//! `Message::Settings` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_settings_ui(&mut self, msg: settings::Message) {
        // 关闭由共享对话框控制器驱动:先发 Destroy,等驱动确认实例
        // 销毁后才释放内容与敏感输入。
        if matches!(msg, settings::Message::Close) {
            self.close_settings_dialog();
            return;
        }
        // 主题切换要在设置 update(它会 set_scheme 改全局配色)之后,把
        // 所有已开预览 webview 按新主题重载——flyfish 的 theme 是 URL
        // 参数(见 preview::flyfish_url),不重载不会跟着变。两个预览
        // 面板(Files/Project)各推进各自 wry tab 的 reload_nonce。
        let theme_changed = matches!(msg, settings::Message::ThemeSelected(_));
        // 停止/重新启动 dozerd 的结果要顺带更新 `daemon_unavailable`——
        // 这是"daemon 连不上"的整程序共享状态(`app/view.rs`/
        // `term/terminal.rs` 已经在读),不新建 UI 组件(spec「复用
        // App.daemon_unavailable」)。跟 `theme_changed` 一样,要在
        // `msg` 被 move 进 `settings::update` 之前取值。
        let stop_succeeded = matches!(msg, settings::Message::AdvancedStopResult(Ok(())));
        let restart_succeeded = matches!(msg, settings::Message::AdvancedRestartResult(Ok(())));
        // 卸载"连数据一起删":在请求发出前记下意图(id 取自确认步骤),结果回来时据此清数据存储。
        // 意图存在 `App` 上而不是设置状态里,所以确认后立刻关窗也不丢。
        if let settings::Message::Apps(
            crate::extensions::settings_apps::Message::UninstallConfirmed(
                bytehost_apps::registry::UninstallMode::ProgramAndData,
            ),
        ) = &msg
            && let Some(crate::extensions::settings_apps::Flow::ConfirmUninstall { id, .. }) =
                self.settings.as_ref().map(|s| &s.apps.flow)
        {
            self.purge_intents.insert(id.clone());
        }
        let uninstall_result = match &msg {
            settings::Message::Apps(crate::extensions::settings_apps::Message::ActionDone(
                id,
                crate::extensions::settings_apps::ActKind::Uninstall,
                result,
            )) => Some((id.clone(), result.is_ok())),
            _ => None,
        };
        // 语言写入结果(i18n Task 05):App 先采纳权威快照(更新
        // 显示语言/广播/清缓存),再交给设置状态机更新它的 UI 状态。
        if let settings::Message::LanguageSaveOutcome(outcome) = &msg {
            match outcome {
                settings::LanguageSaveOutcome::Applied(snapshot)
                | settings::LanguageSaveOutcome::Conflict(snapshot) => {
                    let effect = self.locale.apply_local_write(snapshot.clone());
                    self.locale_cache_save();
                    if effect.active_changed {
                        self.locale_broadcast_change();
                    }
                }
                settings::LanguageSaveOutcome::Failed(_)
                | settings::LanguageSaveOutcome::Unsupported => {}
            }
        }
        // 用户在语言页点了新偏好:设置状态机做乐观显示,真正的
        // `set_locale` 由下面这段发起(需要权威 revision + 系统候选)。
        let language_selected = match &msg {
            settings::Message::LanguageSelected(p) => Some(p.clone()),
            _ => None,
        };
        // 设置窗口已经关了(状态是 `None`)时才到达的安装/停止/卸载结果:状态机不在了,事情照样发生了,
        // 仍要刷新应用宿主、把结果告诉用户(见 `settings_apps::orphan_result_effects`)。
        let orphan_effects = match (&self.settings, &msg) {
            (None, settings::Message::Apps(m)) => {
                crate::extensions::settings_apps::orphan_result_effects(m)
            }
            _ => Vec::new(),
        };
        let daemon = crate::host_adapters::services::services_for(&self.client).daemon;
        let apps = self.client.clone();
        let handle = self.handle.clone();
        let admission = self.settings_git_admission();
        let proxy = self.proxy.clone();
        let emit = move |m| {
            let _ = proxy.send_event(Message::Settings(m));
        };
        settings::update(
            &mut self.settings,
            msg,
            daemon,
            apps,
            admission,
            &handle,
            emit,
        );
        if let Some((id, ok)) = uninstall_result
            && self.purge_intents.remove(&id)
            && ok
        {
            self.purge_app_data_store(&id);
        }
        for effect in orphan_effects {
            match effect {
                crate::extensions::settings_apps::Effect::HostChanged => {
                    self.app_host_update(crate::extensions::app_host::Message::Refresh);
                }
                crate::extensions::settings_apps::Effect::Notice { level, text, key } => {
                    let level = crate::extensions::app_host::notice_level(level);
                    self.push_toast_keyed(
                        LOG,
                        level,
                        crate::extensions::toast::literal(text),
                        &key,
                    );
                }
                _ => {}
            }
        }
        // 设置里的安装/停止/卸载改了已安装集合或运行状态:立刻刷新应用宿主的列表(同步图标栏)。
        if self
            .settings
            .as_mut()
            .is_some_and(|s| s.take_host_changed())
        {
            self.app_host_update(crate::extensions::app_host::Message::Refresh);
        }
        // 语言页提交:用权威 revision + 系统候选发起 set_locale;结果经
        // `Message::Settings(LanguageSaveOutcome(..))` 回灌。
        if let Some(pref) = language_selected {
            self.spawn_locale_write(pref);
        }
        if stop_succeeded {
            self.daemon_unavailable = Some(crate::app::DaemonUnavailable::Stopped);
        }
        if restart_succeeded {
            self.daemon_unavailable = None;
            // 新拉起的 dozerd 是当前版本:丢掉握手缓存,"过旧"徽标随下次
            // 握手重新判定(不丢的话会一直显示旧结果)。
            self.client.forget_version_check();
            // dozerd 刚被重新拉起:立刻拉一次应用列表(同步图标栏),不等下一次轮询。
            self.app_host_update(crate::extensions::app_host::Message::Refresh);
            // i18n Task 04:连接换代——重建 revision 基线并立即刷新语言快照。
            self.on_locale_reconnect();
        }
        if theme_changed {
            self.with_focused_project(|ws, io| {
                ws.preview.reload_all_webviews_for_theme();
                ws.project_preview.reload_all_webviews_for_theme();
                ws.spawn_pending_plantuml_reloads(PanelKind::Files, io);
                ws.spawn_pending_plantuml_reloads(PanelKind::Project, io);
            });
        }
    }
}
