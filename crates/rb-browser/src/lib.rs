//! The browser coordinator.
//!
//! Owns the [`TabStore`] and an [`Engine`], and is the only place where user
//! intent (activate, open, close), policy decisions ([`rb_lifecycle::plan`])
//! and engine events meet. It runs on the engine's UI thread.

use rb_core::{Millis, TabId, TabState, WorkspaceId};
use rb_engine::{Command, Engine, EngineError, EngineEvent};
use rb_lifecycle::{Action, Policy, SystemInfo, plan};
use rb_tabs::{TabError, TabStore};
use tracing::{debug, warn};

#[derive(Debug, thiserror::Error)]
pub enum BrowserError {
    #[error(transparent)]
    Tab(#[from] TabError),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// Counters for the memory UI and the simulator.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub freezes: u64,
    pub discards: u64,
    /// Activations served from a frozen page (instant).
    pub resumes: u64,
    /// Activations that needed a reload (discarded or never loaded).
    pub reloads: u64,
    pub renderer_crashes: u64,
    /// Discards called off because the page's state could not be saved.
    pub discards_aborted: u64,
    /// Restores that brought back a snapshot.
    pub snapshots_restored: u64,
}

#[derive(Debug)]
pub struct Browser<E: Engine> {
    tabs: TabStore,
    engine: E,
    policy: Policy,
    stats: Stats,
}

impl<E: Engine> Browser<E> {
    pub fn new(engine: E, policy: Policy) -> Self {
        Self {
            tabs: TabStore::new(),
            engine,
            policy,
            stats: Stats::default(),
        }
    }

    pub fn tabs(&self) -> &TabStore {
        &self.tabs
    }

    pub fn tabs_mut(&mut self) -> &mut TabStore {
        &mut self.tabs
    }

    pub fn engine(&self) -> &E {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn policy_mut(&mut self) -> &mut Policy {
        &mut self.policy
    }

    pub fn add_workspace(&mut self, name: &str) -> WorkspaceId {
        self.tabs.add_workspace(name)
    }

    /// Open a tab. It stays `Unloaded` (no renderer) until activated.
    pub fn open(&mut self, ws: WorkspaceId, url: &str, now: Millis) -> Result<TabId, BrowserError> {
        Ok(self.tabs.open(ws, url, None, now)?)
    }

    /// Switch to a tab, doing the least work the tab's state allows.
    pub fn activate(&mut self, id: TabId, now: Millis) -> Result<(), BrowserError> {
        let url = self.tabs.tab(id)?.url.clone();
        let act = self.tabs.activate(id, now)?;
        // The user is back on the tab: a past failure to snapshot it no
        // longer needs to protect it from being discarded.
        self.tabs.tab_mut(id)?.signals.unsaved_form = false;

        if let Some(prev) = act.previous {
            if self.tabs.tab(prev)?.state.is_loaded() {
                self.engine.execute(Command::SetVisible {
                    tab: prev,
                    visible: false,
                })?;
            }
        }

        match act.from_state {
            TabState::Active => {}
            TabState::Hidden => self.engine.execute(Command::SetVisible {
                tab: id,
                visible: true,
            })?,
            TabState::Frozen => {
                self.engine.execute(Command::Resume { tab: id })?;
                self.engine.execute(Command::SetVisible {
                    tab: id,
                    visible: true,
                })?;
                self.stats.resumes += 1;
            }
            TabState::Discarded | TabState::Unloaded => {
                // Form fields and scroll come back from the snapshot.
                // TODO(patch P1): navigation history too.
                self.engine.execute(Command::CreateView {
                    tab: id,
                    url,
                    visible: true,
                })?;
                self.stats.reloads += 1;
                if let Some(snapshot) = self.tabs.tab_mut(id)?.snapshot.take() {
                    debug!(tab = %id, fields = snapshot.fields, "restoring snapshot");
                    self.engine
                        .execute(Command::Restore { tab: id, snapshot })?;
                    self.stats.snapshots_restored += 1;
                }
            }
        }
        Ok(())
    }

    pub fn close(&mut self, id: TabId, now: Millis) -> Result<Option<TabId>, BrowserError> {
        let (tab, next) = self.tabs.close(id)?;
        if tab.state.is_loaded() {
            self.engine.execute(Command::Close { tab: id })?;
        }
        if let Some(next) = next {
            self.activate(next, now)?;
        }
        Ok(next)
    }

    /// "Never sleep this tab". Turning it on also wakes the tab if it is
    /// frozen; a discarded tab stays asleep until opened.
    pub fn set_keep_awake(&mut self, id: TabId, on: bool, now: Millis) -> Result<(), BrowserError> {
        self.tabs.tab_mut(id)?.signals.keep_awake = on;
        if on && self.tabs.tab(id)?.state == TabState::Frozen {
            self.engine.execute(Command::Resume { tab: id })?;
            self.tabs.set_state(id, TabState::Hidden, now)?;
        }
        Ok(())
    }

    /// Run the lifecycle planner once and carry out its decisions.
    /// A failed engine call leaves that tab's state unchanged; the planner
    /// will reconsider it next tick.
    pub fn tick(&mut self, system: &SystemInfo) -> Vec<Action> {
        let actions = plan(&self.policy, system, &self.tabs.lifecycle_snapshot());
        let mut applied = Vec::with_capacity(actions.len());
        for action in actions {
            let (cmd, state) = match action {
                Action::Freeze { tab, .. } => (Command::Freeze { tab }, TabState::Frozen),
                Action::Discard { tab, .. } => (Command::Discard { tab }, TabState::Discarded),
            };
            match self.engine.execute(cmd) {
                Ok(()) => {
                    self.tabs
                        .set_state(action.tab(), state, system.now)
                        .expect("planner only names known tabs");
                    match action {
                        Action::Freeze { .. } => self.stats.freezes += 1,
                        Action::Discard { .. } => self.stats.discards += 1,
                    }
                    debug!(?action, "lifecycle action applied");
                    applied.push(action);
                }
                Err(e) => warn!(?action, error = %e, "lifecycle action failed"),
            }
        }
        applied
    }

    /// Freeze every hidden tab now, regardless of timers (the "sleep other
    /// tabs" command). Never discards, and still honours every exemption.
    pub fn sleep_hidden_tabs(&mut self, now: Millis) -> usize {
        let saved = self.policy.clone();
        self.policy = Policy {
            freeze_after: Millis::ZERO,
            discard_after: Millis(u64::MAX / 4),
            keep_warm: 0,
            max_actions_per_tick: usize::MAX,
            ..saved.clone()
        };
        let n = self
            .tick(&SystemInfo {
                now,
                ..Default::default()
            })
            .len();
        self.policy = saved;
        n
    }

    /// Apply events reported by the engine.
    pub fn pump_events(&mut self, now: Millis) {
        for event in self.engine.drain_events() {
            if let Err(e) = self.apply_event(event, now) {
                // Events for tabs closed meanwhile are expected; anything else is a bug.
                debug!(error = %e, "ignored engine event");
            }
        }
    }

    fn apply_event(&mut self, event: EngineEvent, now: Millis) -> Result<(), TabError> {
        match event {
            EngineEvent::UrlChanged { tab, url } => self.tabs.tab_mut(tab)?.url = url,
            EngineEvent::TitleChanged { tab, title } => self.tabs.tab_mut(tab)?.title = title,
            EngineEvent::DevToolsChanged { tab, open } => {
                self.tabs.tab_mut(tab)?.signals.devtools_attached = open
            }
            EngineEvent::AudibleChanged { tab, audible } => {
                self.tabs.tab_mut(tab)?.signals.audible = audible
            }
            EngineEvent::Snapshot { tab, snapshot } => {
                debug!(%tab, fields = snapshot.fields, "snapshot saved");
                self.tabs.tab_mut(tab)?.snapshot = Some(snapshot);
            }
            EngineEvent::DiscardAborted { tab } => {
                warn!(%tab, "discard aborted: page state could not be saved");
                self.stats.discards = self.stats.discards.saturating_sub(1);
                self.stats.discards_aborted += 1;
                if self.tabs.tab(tab)?.state == TabState::Discarded {
                    self.tabs.set_state(tab, TabState::Hidden, now)?;
                }
                // Until the user comes back, do not try again (it would fail
                // the same way); freezing is still fine.
                self.tabs.tab_mut(tab)?.signals.unsaved_form = true;
            }
            EngineEvent::RendererGone { tab, reason } => {
                warn!(%tab, ?reason, "renderer gone");
                self.stats.renderer_crashes += 1;
                let state = self.tabs.tab(tab)?.state;
                if state.is_loaded() {
                    self.tabs.set_state(tab, TabState::Discarded, now)?;
                    // The active tab reloads straight away; background tabs reload on activation.
                    if state == TabState::Active {
                        let url = self.tabs.tab(tab)?.url.clone();
                        if let Err(e) = self.engine.execute(Command::CreateView {
                            tab,
                            url,
                            visible: true,
                        }) {
                            warn!(%tab, error = %e, "could not reload crashed tab");
                        } else {
                            self.tabs.set_state(tab, TabState::Active, now)?;
                        }
                    }
                }
            }
            EngineEvent::ViewCreated { .. }
            | EngineEvent::LoadingChanged { .. }
            | EngineEvent::ViewClosed { .. } => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rb_core::Pressure;
    use rb_engine::RendererGoneReason;
    use rb_engine::mock::MockEngine;

    fn browser() -> (Browser<MockEngine>, WorkspaceId) {
        let mut b = Browser::new(
            MockEngine::default(),
            Policy {
                keep_warm: 0,
                ..Policy::default()
            },
        );
        let ws = b.add_workspace("Main");
        (b, ws)
    }

    #[test]
    fn opening_tabs_loads_nothing_until_activated() {
        let (mut b, ws) = browser();
        for i in 0..10 {
            b.open(ws, &format!("https://site{i}.example/"), Millis::ZERO)
                .unwrap();
        }
        assert!(b.engine().views.is_empty());
    }

    #[test]
    fn freeze_then_resume_on_activation_without_reload() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(ws, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.activate(c, Millis::from_secs(1)).unwrap();

        let actions = b.tick(&SystemInfo {
            now: Millis::from_mins(10),
            ..Default::default()
        });
        assert_eq!(actions.len(), 1);
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Frozen);
        assert!(b.engine().views[&a].frozen);

        b.activate(a, Millis::from_mins(11)).unwrap();
        assert_eq!(b.stats().resumes, 1);
        assert_eq!(b.stats().reloads, 2, "only the two first loads");
        assert!(!b.engine().views[&a].frozen);
        assert!(b.engine().views[&a].visible);
    }

    #[test]
    fn critical_pressure_frees_memory() {
        let (mut b, ws) = browser();
        let ids: Vec<_> = (0..20)
            .map(|i| {
                b.open(ws, &format!("https://s{i}.example/"), Millis::ZERO)
                    .unwrap()
            })
            .collect();
        for (i, id) in ids.iter().enumerate() {
            b.activate(*id, Millis(i as u64)).unwrap();
        }
        let before = b.engine().total_bytes();
        let sys = SystemInfo {
            now: Millis::from_secs(30),
            pressure: Pressure::Critical,
            browser_bytes: Some(before),
            ..Default::default()
        };
        b.tick(&sys);
        b.tick(&sys);
        assert!(b.engine().total_bytes() < before);
        assert_eq!(
            b.tabs().tab(*ids.last().unwrap()).unwrap().state,
            TabState::Active
        );
    }

    #[test]
    fn failed_engine_call_leaves_state_unchanged() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(ws, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.activate(c, Millis::ZERO).unwrap();
        b.engine_mut().fail_next = true;
        assert!(
            b.tick(&SystemInfo {
                now: Millis::from_mins(10),
                ..Default::default()
            })
            .is_empty()
        );
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Hidden);
    }

    #[test]
    fn crashed_active_tab_reloads_and_background_tab_waits() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(ws, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.activate(c, Millis::ZERO).unwrap();
        // Simulate both renderers dying.
        b.engine_mut().views.clear();
        b.apply_event(
            EngineEvent::RendererGone {
                tab: a,
                reason: RendererGoneReason::Crashed,
            },
            Millis(1),
        )
        .unwrap();
        b.apply_event(
            EngineEvent::RendererGone {
                tab: c,
                reason: RendererGoneReason::OutOfMemory,
            },
            Millis(1),
        )
        .unwrap();
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Discarded);
        assert_eq!(b.tabs().tab(c).unwrap().state, TabState::Active);
        assert!(b.engine().views.contains_key(&c));
        assert_eq!(b.stats().renderer_crashes, 2);
    }

    #[test]
    fn sleep_hidden_tabs_freezes_but_respects_audio() {
        let (mut b, ws) = browser();
        let ids: Vec<_> = (0..4)
            .map(|i| {
                b.open(ws, &format!("https://s{i}.example/"), Millis::ZERO)
                    .unwrap()
            })
            .collect();
        for id in &ids {
            b.activate(*id, Millis::ZERO).unwrap();
        }
        b.tabs_mut().tab_mut(ids[0]).unwrap().signals.audible = true;
        assert_eq!(b.sleep_hidden_tabs(Millis(1)), 2);
        assert_eq!(b.tabs().tab(ids[0]).unwrap().state, TabState::Hidden);
        assert_eq!(b.tabs().tab(ids[1]).unwrap().state, TabState::Frozen);
        assert_eq!(b.tabs().tab(ids[3]).unwrap().state, TabState::Active);
        assert_eq!(b.stats().discards, 0);
    }

    fn hidden_frozen_tab(b: &mut Browser<MockEngine>, ws: WorkspaceId) -> (TabId, TabId) {
        let a = b.open(ws, "https://a.example/form", Millis::ZERO).unwrap();
        let c = b.open(ws, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.activate(c, Millis::ZERO).unwrap();
        b.tick(&SystemInfo {
            now: Millis::from_mins(10),
            ..Default::default()
        });
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Frozen);
        (a, c)
    }

    fn discard_now(b: &mut Browser<MockEngine>) {
        b.tick(&SystemInfo {
            now: Millis::from_mins(200),
            ..Default::default()
        });
        b.pump_events(Millis::from_mins(200));
    }

    #[test]
    fn discard_keeps_snapshot_and_restore_applies_it() {
        let (mut b, ws) = browser();
        let (a, _) = hidden_frozen_tab(&mut b, ws);
        discard_now(&mut b);
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Discarded);
        let saved = b
            .tabs()
            .tab(a)
            .unwrap()
            .snapshot
            .clone()
            .expect("snapshot kept");
        assert_eq!(saved.url, "https://a.example/form");

        b.activate(a, Millis::from_mins(201)).unwrap();
        assert_eq!(b.engine().restored, vec![(a, saved)]);
        assert!(b.tabs().tab(a).unwrap().snapshot.is_none());
        assert_eq!(b.stats().snapshots_restored, 1);
    }

    #[test]
    fn failed_snapshot_aborts_discard_and_protects_the_tab() {
        let (mut b, ws) = browser();
        let (a, _) = hidden_frozen_tab(&mut b, ws);
        b.engine_mut().fail_next_snapshot = true;
        discard_now(&mut b);
        let tab = b.tabs().tab(a).unwrap();
        assert_eq!(tab.state, TabState::Hidden);
        assert!(tab.signals.unsaved_form);
        assert!(b.engine().views.contains_key(&a), "page kept");
        assert_eq!((b.stats().discards, b.stats().discards_aborted), (0, 1));

        // Not retried while the user stays away.
        discard_now(&mut b);
        assert_ne!(b.tabs().tab(a).unwrap().state, TabState::Discarded);
    }

    #[test]
    fn keep_awake_wakes_a_frozen_tab_and_stops_the_planner() {
        let (mut b, ws) = browser();
        let (a, _) = hidden_frozen_tab(&mut b, ws);
        b.set_keep_awake(a, true, Millis::from_mins(11)).unwrap();
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Hidden);
        assert!(!b.engine().views[&a].frozen);
        discard_now(&mut b);
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Hidden);
    }

    #[test]
    fn closing_active_tab_activates_neighbour() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(ws, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        assert_eq!(b.close(a, Millis(1)).unwrap(), Some(c));
        assert_eq!(b.tabs().tab(c).unwrap().state, TabState::Active);
        assert!(!b.engine().views.contains_key(&a));
    }
}
