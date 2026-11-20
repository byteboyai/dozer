//! Opt-in real-engine acceptance: four simultaneous targets across three scopes.
//! Only used with isolated fixture data and PROBE_SCOPE=project:p1.
use super::*;
use std::collections::HashMap;

pub struct MultiTargetProbe {
    targets: Vec<TargetIdentity>,
    checks: HashMap<i32, usize>,
    step: usize,
    detached: bool,
    finished: bool,
    shown: Option<usize>,
}

impl MultiTargetProbe {
    pub fn new() -> Self {
        Self {
            targets: Vec::new(),
            checks: HashMap::new(),
            step: 0,
            detached: false,
            finished: false,
            shown: None,
        }
    }

    pub fn complete(&self) -> bool {
        self.finished && self.step == 5
    }

    fn show(&mut self, runtime: &CefRuntime, index: usize) {
        if self.shown == Some(index) {
            return;
        }
        for (i, identity) in self.targets.iter().enumerate() {
            let hidden = i != index;
            let _ = runtime.set_hidden(identity, hidden);
            #[cfg(target_os = "macos")]
            if let Ok(handle) = runtime.view_handle(&identity.target)
                && handle != 0
            {
                unsafe {
                    let view = &*(handle as *const objc2::runtime::AnyObject);
                    let _: () =
                        objc2::msg_send![view, setHidden: objc2::runtime::Bool::new(hidden)];
                }
            }
        }
        let _ = runtime.resize(&self.targets[index]);
        self.shown = Some(index);
    }

    pub fn tick(
        &mut self,
        runtime: &CefRuntime,
        window: &Window,
        report: &mut Report,
        initial_checks_complete: bool,
    ) {
        if self.finished || !self.checks.is_empty() {
            return;
        }
        let live = runtime.targets();
        if self.targets.is_empty() {
            let Some(first) = live.first() else { return };
            if first.identity.scope != ProfileScope::project("p1").unwrap() {
                self.fail(report, "initial target must use project:p1");
                return;
            }
            self.targets.push(first.identity.clone());
        }
        if self.targets.len() < 4 {
            if runtime.pending_creation() {
                return;
            }
            let scope = match self.targets.len() {
                1 => ProfileScope::project("p1").unwrap(),
                2 => ProfileScope::project("p2").unwrap(),
                _ => ProfileScope::Global,
            };
            // Repeat tab-1 across scopes to exercise independent owner identities.
            let tab = TabId::new(if self.targets.len() == 1 {
                "tab-2"
            } else {
                "tab-1"
            })
            .unwrap();
            let url = std::env::var("PROBE_URL").expect("fixture URL");
            match runtime.create_target(window_parent_view(window).unwrap(), scope, tab, &url) {
                Ok(info) => self.targets.push(info.identity),
                Err(error) => self.fail(report, &format!("create target: {error}")),
            }
            return;
        }
        if live.len() != 4 && self.step < 4 {
            return;
        }
        if live.iter().any(|target| target.loading) {
            return;
        }
        // The generic probe captures target 0. Keep it visible and alive until
        // its compositor readback and all required CDP callbacks have finished.
        // Merely receiving Runtime.evaluate is not a screenshot completion.
        if !initial_checks_complete {
            self.show(runtime, 0);
            return;
        }
        if self.step == 4 && !self.detached {
            // Same native-child close protocol as the product adapter, never
            // CloseBrowser (which can close the shared top-level NSWindow).
            if let Ok(handle) = runtime.view_handle(&self.targets[0].target) {
                #[cfg(target_os = "macos")]
                unsafe {
                    objc2::rc::autoreleasepool(|_| {
                        let view = &*(handle as *const objc2::runtime::AnyObject);
                        let _: () = objc2::msg_send![view, removeFromSuperview];
                    });
                }
                self.detached = true;
            }
            return;
        }
        if self.step == 4 && live.iter().any(|target| target.identity == self.targets[0]) {
            return;
        }
        if self.step == 4 && live.len() != 3 {
            self.fail(report, "closing one child changed another target");
            return;
        }
        let index = if self.step < 4 { self.step } else { 1 };
        self.show(runtime, index);
        let expression = if self.step < 4 {
            let write = match index {
                0 => "localStorage.setItem('multi-scope','p1');",
                2 => "localStorage.setItem('multi-scope','p2');",
                3 => "localStorage.setItem('multi-scope','global');",
                _ => "",
            };
            format!(
                "(() => {{ const before = localStorage.getItem('multi-scope'); {write} const input=document.createElement('input'); input.id='multi-form'; input.value='retained-{index}'; document.body.append(input); return {{before,storage:localStorage.getItem('multi-scope'),form:input.value}}; }})()"
            )
        } else {
            let _ = runtime.set_hidden(&self.targets[index], true);
            let _ = runtime.set_hidden(&self.targets[index], false);
            "({storage:localStorage.getItem('multi-scope'),form:document.getElementById('multi-form').value})".into()
        };
        match runtime.send_devtools(
            &self.targets[index].target,
            "Runtime.evaluate",
            Some(&serde_json::json!({"expression":expression,"returnByValue":true,"timeout":1000})),
        ) {
            Ok(id) => {
                self.checks.insert(id, self.step);
            }
            Err(error) => self.fail(report, &format!("evaluate: {error}")),
        }
    }

    pub fn result(&mut self, id: i32, body: &serde_json::Value, report: &mut Report) {
        let Some(step) = self.checks.remove(&id) else {
            return;
        };
        let value = &body["result"]["result"]["value"];
        let expected = match step {
            0 | 1 | 4 => "p1",
            2 => "p2",
            _ => "global",
        };
        let pass = devtools_succeeded(body)
            && value["storage"] == expected
            && value["form"] == format!("retained-{}", if step == 4 { 1 } else { step })
            && (step == 4
                || (step == 1 && value["before"] == "p1")
                || (step != 1 && value["before"].is_null()));
        report.record(
            "multi_assert",
            serde_json::json!({"step":step,"passed":pass}),
        );
        if !pass {
            self.fail(
                report,
                "scope isolation/shared storage/form retention assertion failed",
            );
            return;
        }
        self.step += 1;
        if self.step == 5 {
            self.finished = true;
            report.record(
                "multi_complete",
                serde_json::json!({"passed":true,"remaining_targets":3}),
            );
        }
    }

    fn fail(&mut self, report: &mut Report, reason: &str) {
        self.finished = true;
        report.record("fatal", serde_json::json!({"reason":reason}));
    }
}
