//! An in-memory engine for tests and the lifecycle simulator.
//!
//! It models memory very roughly — a per-URL footprint, a partial reclaim on
//! freeze, everything back on discard — so the coordinator and policy can be
//! exercised end to end. **Its numbers are a model, not a measurement.**

use crate::{Command, Engine, EngineError, EngineEvent};
use rb_core::{PageSnapshot, TabId};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockView {
    pub url: String,
    pub visible: bool,
    pub frozen: bool,
    /// Full footprint of the page while running.
    pub live_bytes: u64,
}

impl MockView {
    pub fn bytes(&self, frozen_retained_pct: u64) -> u64 {
        if self.frozen {
            self.live_bytes * frozen_retained_pct / 100
        } else {
            self.live_bytes
        }
    }
}

#[derive(Debug, Clone)]
pub struct MockEngine {
    pub views: BTreeMap<TabId, MockView>,
    /// Every command received, for assertions.
    pub log: Vec<Command>,
    /// Percentage of a page's memory still held after freeze + purge.
    pub frozen_retained_pct: u64,
    /// Fixed cost of the browser, GPU and utility processes.
    pub base_bytes: u64,
    /// Makes the next command fail, to test error handling.
    pub fail_next: bool,
    /// Makes the next discard's snapshot fail (the discard is then aborted).
    pub fail_next_snapshot: bool,
    /// Snapshots applied with `Restore`, in order.
    pub restored: Vec<(TabId, PageSnapshot)>,
    events: Vec<EngineEvent>,
}

impl Default for MockEngine {
    fn default() -> Self {
        Self {
            views: BTreeMap::new(),
            log: Vec::new(),
            // Spike S2 (CEF 158): freezing kept 97-104% of a page's PSS, except pages
            // holding collectable garbage (the GC before freeze dropped one from
            // 247 to 39 MB). 95% is a slightly generous average.
            frozen_retained_pct: 95,
            base_bytes: 350 * 1024 * 1024,
            fail_next: false,
            fail_next_snapshot: false,
            restored: Vec::new(),
            events: Vec::new(),
        }
    }
}

impl MockEngine {
    /// Deterministic per-URL footprint between 60 and 420 MB.
    pub fn footprint_for(url: &str) -> u64 {
        let h = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        (60 + h % 360) * 1024 * 1024
    }

    pub fn total_bytes(&self) -> u64 {
        self.base_bytes
            + self
                .views
                .values()
                .map(|v| v.bytes(self.frozen_retained_pct))
                .sum::<u64>()
    }

    pub fn view_bytes(&self, tab: TabId) -> Option<u64> {
        self.views
            .get(&tab)
            .map(|v| v.bytes(self.frozen_retained_pct))
    }

    fn view(&mut self, tab: TabId) -> Result<&mut MockView, EngineError> {
        self.views.get_mut(&tab).ok_or(EngineError::NoView(tab))
    }
}

impl Engine for MockEngine {
    fn execute(&mut self, cmd: Command) -> Result<(), EngineError> {
        self.log.push(cmd.clone());
        if std::mem::take(&mut self.fail_next) {
            return Err(EngineError::Failed(cmd.tab(), "injected failure".into()));
        }
        match cmd {
            Command::CreateView { tab, url, visible } => {
                if self.views.contains_key(&tab) {
                    return Err(EngineError::ViewExists(tab));
                }
                let live_bytes = Self::footprint_for(&url);
                self.views.insert(
                    tab,
                    MockView {
                        url: url.clone(),
                        visible,
                        frozen: false,
                        live_bytes,
                    },
                );
                self.events.push(EngineEvent::ViewCreated { tab });
                self.events.push(EngineEvent::UrlChanged { tab, url });
            }
            Command::Navigate { tab, url } => {
                let v = self.view(tab)?;
                v.live_bytes = Self::footprint_for(&url);
                v.url = url.clone();
                self.events.push(EngineEvent::UrlChanged { tab, url });
            }
            Command::SetVisible { tab, visible } => self.view(tab)?.visible = visible,
            Command::Freeze { tab } => self.view(tab)?.frozen = true,
            Command::Resume { tab } => self.view(tab)?.frozen = false,
            Command::Discard { tab } => {
                if std::mem::take(&mut self.fail_next_snapshot) {
                    let v = self.view(tab)?;
                    v.frozen = false;
                    self.events.push(EngineEvent::DiscardAborted { tab });
                    return Ok(());
                }
                let view = self.views.remove(&tab).ok_or(EngineError::NoView(tab))?;
                let snapshot = PageSnapshot {
                    url: view.url,
                    fields: 0,
                    data: String::new(),
                };
                self.events.push(EngineEvent::Snapshot { tab, snapshot });
                self.events.push(EngineEvent::ViewClosed { tab });
            }
            Command::Restore { tab, snapshot } => {
                self.view(tab)?;
                self.restored.push((tab, snapshot));
            }
            Command::Close { tab } => {
                self.views.remove(&tab).ok_or(EngineError::NoView(tab))?;
                self.events.push(EngineEvent::ViewClosed { tab });
            }
            Command::Reload { tab } | Command::GoBack { tab } | Command::GoForward { tab } => {
                self.view(tab)?;
            }
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<EngineEvent> {
        std::mem::take(&mut self.events)
    }
}
