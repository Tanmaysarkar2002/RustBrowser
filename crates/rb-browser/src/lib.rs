//! The browser coordinator.
//!
//! Owns the [`TabStore`] and an [`Engine`], and is the only place where user
//! intent (activate, open, close), policy decisions ([`rb_lifecycle::plan`])
//! and engine events meet. It runs on the engine's UI thread.

use std::collections::{HashMap, HashSet};

use rb_core::{GroupId, Millis, TabId, TabState, WorkspaceId};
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

/// A page change the shell may record in the history (ADR 0012), in the
/// order the engine reported it. Each carries the address it applies to,
/// so a title is never put on the page after it.
#[derive(Clone, PartialEq, Eq)]
pub enum PageChange {
    /// A tab showed `url`.
    Visit { url: String },
    /// The page at `url` reported its title.
    Title { url: String, title: String },
}

/// Addresses and titles stay out of logs.
impl std::fmt::Debug for PageChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PageChange::Visit { .. } => "Visit",
            PageChange::Title { .. } => "Title",
        })
    }
}

#[derive(Debug)]
pub struct Browser<E: Engine> {
    tabs: TabStore,
    engine: E,
    policy: Policy,
    stats: Stats,
    /// Tabs whose page is loading.
    loading: HashSet<TabId>,
    /// Tabs showing an error page, by the address that failed. Chromium
    /// loads the error page after the failure: that load is no visit either.
    failed: HashMap<TabId, String>,
}

impl<E: Engine> Browser<E> {
    pub fn new(engine: E, policy: Policy) -> Self {
        Self {
            tabs: TabStore::new(),
            engine,
            policy,
            stats: Stats::default(),
            loading: HashSet::new(),
            failed: HashMap::new(),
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

        if act.from_state.is_loaded() {
            // A snapshot on a loaded tab was taken for a session save at a
            // quit that did not happen; the page itself is newer.
            self.tabs.tab_mut(id)?.snapshot = None;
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

    /// Close several tabs at once (a group). If the active tab is among
    /// them, the nearest tab left becomes active.
    pub fn close_tabs(&mut self, ids: &[TabId], now: Millis) -> Result<(), BrowserError> {
        let mut next = None;
        for &id in ids {
            let (tab, candidate) = self.tabs.close(id)?;
            if tab.state.is_loaded() {
                self.engine.execute(Command::Close { tab: id })?;
            }
            if candidate.is_some() {
                next = candidate;
            }
            // A candidate that is closed later in the loop is no good.
            next = next.filter(|n| self.tabs.tab(*n).is_ok());
        }
        if let Some(next) = next {
            self.activate(next, now)?;
        }
        Ok(())
    }

    /// Delete a group and close its tabs.
    pub fn close_group(&mut self, group: GroupId, now: Millis) -> Result<(), BrowserError> {
        let ws = self.tabs.group(group)?.workspace;
        let had_active = self.tabs.workspace(ws)?.active;
        let ids = self.tabs.group_tabs(group)?;
        self.close_tabs(&ids, now)?;
        // The active tab was in the group and no neighbour was suggested
        // after it: show the last tab left, if any.
        if had_active.is_some_and(|a| ids.contains(&a)) && self.tabs.workspace(ws)?.active.is_none()
        {
            if let Some(last) = self.tabs.workspace(ws)?.order.last().copied() {
                self.activate(last, now)?;
            }
        }
        Ok(())
    }

    /// Leave workspace `from` for `to`: hide what `from` shows and show the
    /// tab `to` showed last. Returns that tab, or `None` if `to` has no
    /// tabs (the caller opens one).
    pub fn switch_workspace(
        &mut self,
        from: WorkspaceId,
        to: WorkspaceId,
        now: Millis,
    ) -> Result<Option<TabId>, BrowserError> {
        let target = self.tabs.workspace(to)?;
        let show = target.active.or_else(|| target.order.first().copied());
        if from == to {
            return Ok(show);
        }
        self.hide_active(from, now)?;
        if let Some(tab) = show {
            self.activate(tab, now)?;
        }
        Ok(show)
    }

    /// Hide the tab workspace `ws` shows; it stays its remembered tab.
    fn hide_active(&mut self, ws: WorkspaceId, now: Millis) -> Result<(), BrowserError> {
        let Some(active) = self.tabs.workspace(ws)?.active else {
            return Ok(());
        };
        if self.tabs.tab(active)?.state == TabState::Active {
            self.engine.execute(Command::SetVisible {
                tab: active,
                visible: false,
            })?;
            self.tabs.set_state(active, TabState::Hidden, now)?;
        }
        Ok(())
    }

    /// Delete a workspace and close its tabs. Not the one on screen: switch
    /// away first.
    pub fn remove_workspace(&mut self, ws: WorkspaceId) -> Result<(), BrowserError> {
        for tab in self.tabs.remove_workspace(ws)? {
            if tab.state.is_loaded() {
                self.engine.execute(Command::Close { tab: tab.id })?;
            }
        }
        Ok(())
    }

    /// Move a tab to another workspace. If it was on screen, it is hidden
    /// and its neighbour takes its place.
    pub fn move_to_workspace(
        &mut self,
        id: TabId,
        to: WorkspaceId,
        now: Millis,
    ) -> Result<(), BrowserError> {
        let from = self.tabs.tab(id)?.workspace;
        let was_shown = self.tabs.tab(id)?.state == TabState::Active;
        if was_shown && from != to {
            self.engine.execute(Command::SetVisible {
                tab: id,
                visible: false,
            })?;
            self.tabs.set_state(id, TabState::Hidden, now)?;
        }
        if let Some(next) = self.tabs.move_to_workspace(id, to)? {
            if was_shown {
                self.activate(next, now)?;
            } else {
                self.tabs.remember_active(from, next)?;
            }
        }
        Ok(())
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

    /// The address that failed to load, while the tab shows its error page.
    pub fn failed_url(&self, tab: TabId) -> Option<&str> {
        self.failed.get(&tab).map(String::as_str)
    }

    /// The tab's page is loading.
    pub fn is_loading(&self, tab: TabId) -> bool {
        self.loading.contains(&tab)
    }

    /// The lifecycle policy in force.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Change the lifecycle policy (the Settings page); the next tick uses it.
    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
    }

    /// Put every hidden tab to sleep now, regardless of timers (the "sleep
    /// other tabs" command): freeze them, then discard them to free their
    /// memory. Every exemption still holds: a tab playing audio stays
    /// awake, one with unsaved work is only frozen. Returns how many tabs
    /// were discarded.
    pub fn sleep_hidden_tabs(&mut self, now: Millis) -> usize {
        let saved = self.policy.clone();
        self.policy = Policy {
            freeze_after: Millis::ZERO,
            discard_after: Millis::ZERO,
            keep_warm: 0,
            max_actions_per_tick: usize::MAX,
            ..saved.clone()
        };
        let system = SystemInfo {
            now,
            ..Default::default()
        };
        // The first tick freezes hidden tabs; the second discards the
        // frozen ones (only frozen tabs are discarded for being idle).
        let mut discarded = 0;
        for _ in 0..2 {
            discarded += self
                .tick(&system)
                .iter()
                .filter(|a| matches!(a, Action::Discard { .. }))
                .count();
        }
        self.policy = saved;
        discarded
    }

    /// Apply events reported by the engine. Returns the page changes among
    /// them; callers that keep no history drop them.
    pub fn pump_events(&mut self, now: Millis) -> Vec<PageChange> {
        let mut pages = Vec::new();
        for event in self.engine.drain_events() {
            if let Err(e) = self.apply_event(event, now, &mut pages) {
                // Events for tabs closed meanwhile are expected; anything else is a bug.
                debug!(error = %e, "ignored engine event");
            }
        }
        pages
    }

    fn apply_event(
        &mut self,
        event: EngineEvent,
        now: Millis,
        pages: &mut Vec<PageChange>,
    ) -> Result<(), TabError> {
        match event {
            // A visit is a page that loaded: redirects and failed loads pass
            // through the address without being one. Address changes with
            // no load (history.pushState, #fragments) are visits too.
            EngineEvent::UrlChanged { tab, url } => {
                self.tabs.tab_mut(tab)?.url.clone_from(&url);
                self.failed.remove(&tab);
                if !self.loading.contains(&tab) {
                    pages.push(PageChange::Visit { url });
                }
            }
            EngineEvent::LoadingChanged { tab, loading: true } => {
                self.tabs.tab(tab)?;
                self.loading.insert(tab);
            }
            EngineEvent::LoadingChanged {
                tab,
                loading: false,
            } => {
                self.loading.remove(&tab);
                let url = &self.tabs.tab(tab)?.url;
                if self.failed.get(&tab) != Some(url) {
                    pages.push(PageChange::Visit { url: url.clone() });
                }
            }
            // The address bar shows the address that failed, not the page
            // before it.
            EngineEvent::LoadFailed { tab, url } => {
                self.tabs.tab_mut(tab)?.url.clone_from(&url);
                self.failed.insert(tab, url);
            }
            EngineEvent::TitleChanged { tab, title } => {
                let t = self.tabs.tab_mut(tab)?;
                t.title.clone_from(&title);
                pages.push(PageChange::Title {
                    url: t.url.clone(),
                    title,
                });
            }
            EngineEvent::OpenRequested {
                opener,
                url,
                background,
            } => {
                let ws = self.tabs.tab(opener)?.workspace;
                let id = self.tabs.open(ws, url, Some(opener), now)?;
                if !background {
                    if let Err(e) = self.activate(id, now) {
                        warn!(%id, error = %e, "could not show a tab a page opened");
                    }
                }
            }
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
            EngineEvent::ViewCreated { .. } => {}
            EngineEvent::ViewClosed { tab } => {
                self.loading.remove(&tab);
                self.failed.remove(&tab);
            }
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
    fn switching_workspaces_hides_one_and_shows_the_other() {
        let (mut b, main) = browser();
        let work = b.add_workspace("Work");
        let a = b.open(main, "https://a.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        // An empty workspace: nothing to show, and a is hidden.
        assert_eq!(b.switch_workspace(main, work, Millis(1)).unwrap(), None);
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Hidden);
        assert!(!b.engine().views[&a].visible);
        let w = b.open(work, "https://w.example/", Millis(2)).unwrap();
        b.activate(w, Millis(2)).unwrap();
        // Back: a shows again, without a reload, and w is hidden.
        assert_eq!(b.switch_workspace(work, main, Millis(3)).unwrap(), Some(a));
        assert!(b.engine().views[&a].visible);
        assert!(!b.engine().views[&w].visible);
        assert_eq!(b.stats().reloads, 2);
        // Hidden tabs of other workspaces still go to sleep.
        b.tick(&SystemInfo {
            now: Millis::from_mins(30),
            ..Default::default()
        });
        assert_eq!(b.tabs().tab(w).unwrap().state, TabState::Frozen);
        // Removing the other workspace closes its views.
        b.remove_workspace(work).unwrap();
        assert!(!b.engine().views.contains_key(&w));
    }

    #[test]
    fn a_page_opening_a_window_gets_a_tab_next_to_it() {
        let (mut b, main) = browser();
        let a = b.open(main, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(main, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.engine_mut().emit(EngineEvent::OpenRequested {
            opener: a,
            url: "https://bg.example/".into(),
            background: true,
        });
        b.pump_events(Millis(1));
        let order = b.tabs().workspace(main).unwrap().order.clone();
        assert_eq!(order.len(), 3);
        assert_eq!((order[0], order[2]), (a, c));
        let bg = order[1];
        assert_eq!(b.tabs().tab(bg).unwrap().url, "https://bg.example/");
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Active);
        // Shown: it becomes the active tab, and the opener stays loaded.
        b.engine_mut().emit(EngineEvent::OpenRequested {
            opener: a,
            url: "https://fg.example/".into(),
            background: false,
        });
        b.pump_events(Millis(2));
        let fg = b.tabs().workspace(main).unwrap().order[1];
        assert_eq!(b.tabs().tab(fg).unwrap().state, TabState::Active);
        assert_eq!(b.engine().views[&fg].url, "https://fg.example/");
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Hidden);
    }

    #[test]
    fn moving_the_shown_tab_away_shows_its_neighbour() {
        let (mut b, main) = browser();
        let work = b.add_workspace("Work");
        let a = b.open(main, "https://a.example/", Millis::ZERO).unwrap();
        let c = b.open(main, "https://c.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        b.activate(c, Millis(1)).unwrap();
        b.move_to_workspace(c, work, Millis(2)).unwrap();
        assert_eq!(b.tabs().workspace(main).unwrap().active, Some(a));
        assert!(b.engine().views[&a].visible);
        assert!(!b.engine().views[&c].visible);
        assert_eq!(b.tabs().tab(c).unwrap().workspace, work);
    }

    #[test]
    fn closing_a_group_closes_its_tabs_and_shows_another() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        let g1 = b.open(ws, "https://g1.example/", Millis::ZERO).unwrap();
        let g2 = b.open(ws, "https://g2.example/", Millis::ZERO).unwrap();
        let g = b.tabs_mut().add_group(ws, "G", 0).unwrap();
        b.tabs_mut().set_group(g1, Some(g)).unwrap();
        b.tabs_mut().set_group(g2, Some(g)).unwrap();
        b.activate(g1, Millis::ZERO).unwrap();
        b.activate(g2, Millis(1)).unwrap();
        b.close_group(g, Millis(2)).unwrap();
        assert!(b.tabs().group(g).is_err());
        assert!(b.tabs().tab(g1).is_err() && b.tabs().tab(g2).is_err());
        assert!(b.engine().views.keys().all(|t| *t == a));
        assert_eq!(b.tabs().workspace(ws).unwrap().active, Some(a));
        assert!(b.engine().views[&a].visible);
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
            &mut Vec::new(),
        )
        .unwrap();
        b.apply_event(
            EngineEvent::RendererGone {
                tab: c,
                reason: RendererGoneReason::OutOfMemory,
            },
            Millis(1),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(b.tabs().tab(a).unwrap().state, TabState::Discarded);
        assert_eq!(b.tabs().tab(c).unwrap().state, TabState::Active);
        assert!(b.engine().views.contains_key(&c));
        assert_eq!(b.stats().renderer_crashes, 2);
    }

    #[test]
    fn sleep_hidden_tabs_discards_but_respects_audio() {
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
        b.tabs_mut().tab_mut(ids[2]).unwrap().signals.unsaved_form = true;
        assert_eq!(b.sleep_hidden_tabs(Millis(1)), 1);
        assert_eq!(b.tabs().tab(ids[0]).unwrap().state, TabState::Hidden);
        assert_eq!(b.tabs().tab(ids[1]).unwrap().state, TabState::Discarded);
        assert_eq!(b.tabs().tab(ids[2]).unwrap().state, TabState::Frozen);
        assert_eq!(b.tabs().tab(ids[3]).unwrap().state, TabState::Active);
        assert_eq!(b.stats().discards, 1);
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
    fn only_pages_that_load_are_visits() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        let url = |u: &str| EngineEvent::UrlChanged {
            tab: a,
            url: u.into(),
        };
        let loading = |l: bool| EngineEvent::LoadingChanged { tab: a, loading: l };
        let visit = |u: &str| PageChange::Visit { url: u.into() };
        let mut pages = Vec::new();
        for event in [
            // A redirect chain: only where it lands counts.
            loading(true),
            url("https://hop.example/"),
            url("https://land.example/"),
            loading(false),
            // A same-page address change (pushState) counts.
            url("https://land.example/#2"),
            // A failed load: the tab shows its address, which is no visit.
            loading(true),
            EngineEvent::LoadFailed {
                tab: a,
                url: "https://down.example/".into(),
            },
            loading(false),
            // Then Chromium loads its error page, at no new address.
            loading(true),
            loading(false),
        ] {
            b.apply_event(event, Millis(1), &mut pages).unwrap();
        }
        assert_eq!(
            pages,
            vec![
                visit("https://land.example/"),
                visit("https://land.example/#2")
            ]
        );
        assert_eq!(b.tabs().tab(a).unwrap().url, "https://down.example/");
    }

    #[test]
    fn page_changes_follow_the_event_order() {
        let (mut b, ws) = browser();
        let a = b.open(ws, "https://a.example/", Millis::ZERO).unwrap();
        b.activate(a, Millis::ZERO).unwrap();
        let mut pages = Vec::new();
        for event in [
            EngineEvent::TitleChanged {
                tab: a,
                title: "A".into(),
            },
            EngineEvent::UrlChanged {
                tab: a,
                url: "https://b.example/".into(),
            },
            EngineEvent::TitleChanged {
                tab: a,
                title: "B".into(),
            },
        ] {
            b.apply_event(event, Millis(1), &mut pages).unwrap();
        }
        let title = |url: &str, title: &str| PageChange::Title {
            url: url.into(),
            title: title.into(),
        };
        assert_eq!(
            pages,
            vec![
                title("https://a.example/", "A"),
                PageChange::Visit {
                    url: "https://b.example/".into()
                },
                title("https://b.example/", "B"),
            ]
        );
        // The mock engine reports the first load as a visit.
        assert_eq!(
            b.pump_events(Millis(2)),
            vec![PageChange::Visit {
                url: "https://a.example/".into()
            }]
        );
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
