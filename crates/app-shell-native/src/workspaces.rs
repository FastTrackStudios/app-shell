//! On niri, a workspace switch need not cause a Wayland surface leave
//! or suspension. Only suppress presentation when the compositor accounts
//! for every window of this process on known, inactive workspaces.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct State {
    // Workspace id to output and active flag. Each output has its own active workspace.
    spaces: HashMap<u64, (String, bool)>,
    windows: HashMap<u64, Option<u64>>,
    overview: Option<bool>,
}

impl State {
    fn hidden(&self) -> bool {
        self.overview == Some(false)
            && !self.windows.is_empty()
            && self.windows.values().all(|space| {
                space
                    .and_then(|id| self.spaces.get(&id))
                    .is_some_and(|(_, active)| !active)
            })
    }

    fn window(&mut self, w: &Value) -> Option<()> {
        let id = w["id"].as_u64()?;
        if w["pid"].as_u64() == Some(std::process::id().into()) {
            self.windows.insert(id, w["workspace_id"].as_u64());
        } else {
            self.windows.remove(&id);
        }
        Some(())
    }

    fn update(&mut self, event: &Value) -> Option<()> {
        if let Some(all) = event.get("WorkspacesChanged") {
            self.spaces.clear();
            for w in all["workspaces"].as_array()? {
                if let Some(output) = w["output"].as_str() {
                    self.spaces.insert(
                        w["id"].as_u64()?,
                        (output.to_owned(), w["is_active"].as_bool()?),
                    );
                }
            }
        } else if let Some(change) = event.get("WorkspaceActivated") {
            let id = change["id"].as_u64()?;
            let output = self.spaces.get(&id)?.0.clone();
            for (key, (screen, active)) in &mut self.spaces {
                if *screen == output {
                    *active = id == *key;
                }
            }
        } else if let Some(all) = event.get("WindowsChanged") {
            self.windows.clear();
            for w in all["windows"].as_array()? {
                self.window(w)?;
            }
        } else if let Some(change) = event.get("WindowOpenedOrChanged") {
            self.window(&change["window"])?;
        } else if let Some(close) = event.get("WindowClosed") {
            self.windows.remove(&close["id"].as_u64()?);
        } else if let Some(overview) = event.get("OverviewOpenedOrClosed") {
            self.overview = overview["is_open"].as_bool();
        }
        Some(())
    }
}

pub(super) struct Visibility {
    hidden: Arc<AtomicBool>,
    applied: bool,
}

impl Visibility {
    pub(super) fn watch(wake: impl Fn() + Send + 'static) -> Self {
        let hidden = Arc::new(AtomicBool::new(false));
        if let Some(path) = std::env::var_os("NIRI_SOCKET") {
            let flag = hidden.clone();
            let _ = std::thread::Builder::new()
                .name("workspace visibility".into())
                .spawn(move || {
                    let set = |value| {
                        if flag.swap(value, Ordering::Relaxed) != value {
                            wake();
                        }
                    };
                    let Ok(mut stream) = UnixStream::connect(path) else {
                        return;
                    };
                    if stream.write_all(b"\"EventStream\"\n").is_err() {
                        return;
                    }
                    let mut state = State::default();
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let Ok(event) = serde_json::from_str(&line) else {
                            break;
                        };
                        if state.update(&event).is_none() {
                            break;
                        }
                        set(state.hidden());
                    }
                    set(false);
                });
        }
        Self {
            hidden,
            applied: false,
        }
    }

    pub(super) fn suppressed(&self) -> bool {
        self.applied
    }

    pub(super) fn change(&mut self) -> Option<bool> {
        let hidden = self.hidden.load(Ordering::Relaxed);
        (std::mem::replace(&mut self.applied, hidden) != hidden).then_some(hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_output_and_window_must_be_hidden() {
        let mut s = State::default();
        let pid = std::process::id();
        s.update(&json!({"WorkspacesChanged":{"workspaces":[
            {"id":1,"output":"a","is_active":true},{"id":2,"output":"a","is_active":false},
            {"id":3,"output":"b","is_active":true}]}}))
            .unwrap();
        s.update(&json!({"WindowsChanged":{"windows":[{"id":10,"pid":pid,"workspace_id":1},{"id":11,"pid":pid,"workspace_id":3}]}})).unwrap();
        s.update(&json!({"OverviewOpenedOrClosed":{"is_open":false}}))
            .unwrap();
        s.update(&json!({"WorkspaceActivated":{"id":2}})).unwrap();
        assert!(!s.hidden());
        s.update(&json!({"WindowClosed":{"id":11}})).unwrap();
        assert!(s.hidden());
        s.update(&json!({"OverviewOpenedOrClosed":{"is_open":true}}))
            .unwrap();
        assert!(!s.hidden());
        s.update(&json!({"OverviewOpenedOrClosed":{"is_open":false}}))
            .unwrap();
        s.update(&json!({"WindowOpenedOrChanged":{"window":{"id":10,"pid":pid,"workspace_id":9}}}))
            .unwrap();
        assert!(!s.hidden());
    }

    #[test]
    fn one_request_on_return_after_many_applied_frames() {
        let mut v = Visibility {
            hidden: Arc::new(AtomicBool::new(true)),
            applied: false,
        };
        assert_eq!(v.change(), Some(true));
        assert_eq!((0..600).filter(|_| v.change().is_some()).count(), 0);
        v.hidden.store(false, Ordering::Relaxed);
        assert_eq!(v.change(), Some(false));
        assert_eq!(v.change(), None);
    }
}
