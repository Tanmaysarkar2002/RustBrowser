//! Tab lifecycle policy.
//!
//! Two pure pieces, no I/O and no engine calls:
//!
//! * [`next_state`]: the tab state machine (which transitions are legal).
//! * [`plan`]: given a snapshot of every tab and of the system, decide which
//!   tabs to **freeze** and which to **discard** this tick.
//!
//! The caller (the browser coordinator) carries out the returned [`Action`]s
//! through the engine. Keeping the planner pure means it can be unit-tested,
//! property-tested and replayed against recorded sessions to tune thresholds.
//!
//! Design: `docs/adr/0004-freeze-before-discard.md`. The thresholds in
//! [`Policy::default`] are starting guesses, to be tuned with spike S2's data.

use rb_core::{Millis, Pressure, TabId, TabState};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

/// Something that happened to a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// The user switched to the tab (it becomes visible and focused).
    Activate,
    /// Another tab was activated; this one is no longer visible.
    Hide,
    /// The planner froze the tab.
    Freeze,
    /// The tab was unfrozen without being shown (e.g. a notification needs it).
    Resume,
    /// The planner discarded the tab.
    Discard,
    /// The renderer process died (crash or OOM kill).
    RendererGone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid lifecycle transition: {event:?} in state {from:?}")]
pub struct InvalidTransition {
    pub from: TabState,
    pub event: Event,
}

/// The tab state machine.
///
/// ```text
/// Unloaded ─Activate─► Active ─Hide─► Hidden ─Freeze─► Frozen ─Discard─► Discarded
///                        ▲              │  ▲             │                 │
///                        └──Activate────┘  └──Resume─────┘                 │
///                        ▲◄────────────Activate (from Frozen) ─────────────┤
///                        └◄────────────Activate (restore) ─────────────────┘
/// ```
pub fn next_state(from: TabState, event: Event) -> Result<TabState, InvalidTransition> {
    use Event as E;
    use TabState as S;
    let to = match (from, event) {
        (S::Unloaded | S::Hidden | S::Frozen | S::Discarded, E::Activate) => S::Active,
        (S::Active, E::Activate) => S::Active,
        (S::Active, E::Hide) => S::Hidden,
        (S::Hidden, E::Freeze) => S::Frozen,
        (S::Frozen, E::Resume) => S::Hidden,
        (S::Hidden | S::Frozen, E::Discard) => S::Discarded,
        // A dead renderer leaves only our snapshot; the tab reloads on activation.
        (S::Active | S::Hidden | S::Frozen, E::RendererGone) => S::Discarded,
        _ => return Err(InvalidTransition { from, event }),
    };
    Ok(to)
}

// ---------------------------------------------------------------------------
// Planner inputs
// ---------------------------------------------------------------------------

/// Page signals that protect a tab from being frozen or discarded.
///
/// Most come from the engine (audio, capture, DevTools); the form/unload
/// signals come from our renderer-side helper. Renderer-reported signals are
/// untrusted, but they can only make the planner *more* conservative, so a
/// lying renderer can at worst keep itself awake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signals {
    /// Playing audio.
    pub audible: bool,
    /// Using camera, microphone or screen capture, or in a WebRTC call.
    pub capturing: bool,
    /// Active download/upload or other long-running transfer.
    pub pending_transfer: bool,
    /// DevTools attached by the user.
    pub devtools_attached: bool,
    /// The user pinned the tab with "never sleep" or exempted the site.
    pub keep_awake: bool,
    /// The user edited form fields that have not been submitted.
    pub unsaved_form: bool,
    /// The page registered a `beforeunload` handler (usually means unsaved work).
    pub beforeunload: bool,
}

impl Signals {
    /// The tab must keep running: it may not be frozen (and so not discarded either).
    pub const fn blocks_freeze(&self) -> bool {
        self.audible
            || self.capturing
            || self.pending_transfer
            || self.devtools_attached
            || self.keep_awake
    }

    /// The tab holds state a reload would lose. Freezing is fine; discarding is not.
    pub const fn blocks_discard(&self) -> bool {
        self.blocks_freeze() || self.unsaved_form || self.beforeunload
    }
}

/// What the planner needs to know about one tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: TabId,
    pub state: TabState,
    /// When the user last had this tab active.
    pub last_active: Millis,
    /// When the tab entered its current state.
    pub state_since: Millis,
    /// How many times the user has activated the tab. Frequently revisited
    /// tabs are more expensive to discard (the user will notice the reload).
    pub activations: u32,
    /// Measured memory attributed to the tab, if known.
    pub memory_bytes: Option<u64>,
    /// The site is known to be resource-heavy (from per-site history).
    pub heavy_site: bool,
    pub signals: Signals,
}

/// What the planner needs to know about the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub now: Millis,
    pub pressure: Pressure,
    /// Total footprint of the browser's process tree, if measured.
    pub browser_bytes: Option<u64>,
    /// User-configured memory budget for the browser, if any.
    pub budget_bytes: Option<u64>,
    pub on_battery: bool,
}

/// Tunable policy. Defaults are starting guesses for spike S2 to refine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    /// A hidden tab is frozen after this long without activation.
    pub freeze_after: Millis,
    /// A frozen tab is discarded after this long without activation, even with no pressure.
    pub discard_after: Millis,
    /// The N most recently used hidden tabs stay unfrozen for instant switching
    /// (ignored under critical pressure).
    pub keep_warm: usize,
    /// Upper bound on actions per tick, so a burst of work never janks the UI.
    pub max_actions_per_tick: usize,
    /// Memory assumed for a tab whose footprint is unknown.
    pub assumed_tab_bytes: u64,
    /// Timeout multiplier under moderate pressure.
    pub moderate_scale: f64,
    /// Timeout multiplier on battery (compounds with `moderate_scale`).
    pub battery_scale: f64,
    /// Under critical pressure with no budget set, discard until this fraction
    /// of the browser footprint is projected to be freed.
    pub critical_target_fraction: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            freeze_after: Millis::from_mins(5),
            discard_after: Millis::from_mins(60),
            keep_warm: 2,
            max_actions_per_tick: 8,
            assumed_tab_bytes: 150 * 1024 * 1024,
            moderate_scale: 0.5,
            battery_scale: 0.75,
            critical_target_fraction: 0.25,
        }
    }
}

// ---------------------------------------------------------------------------
// Planner output
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reason {
    /// Idle long enough under normal conditions.
    Idle,
    /// The OS reported memory pressure.
    Pressure,
    /// The browser is over the user's memory budget.
    OverBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    Freeze { tab: TabId, reason: Reason },
    Discard { tab: TabId, reason: Reason },
}

impl Action {
    pub const fn tab(&self) -> TabId {
        match *self {
            Action::Freeze { tab, .. } | Action::Discard { tab, .. } => tab,
        }
    }
}

// ---------------------------------------------------------------------------
// Planner
// ---------------------------------------------------------------------------

/// Decide which tabs to freeze and discard now.
///
/// Guarantees (enforced by property tests):
/// * Only `Hidden` tabs are frozen; only `Hidden`/`Frozen` tabs are discarded.
///   `Active`, `Unloaded` and `Discarded` tabs are never touched.
/// * A tab whose signals block freezing is never frozen or discarded; a tab
///   whose signals block discarding is never discarded.
/// * At most one action per tab, at most `max_actions_per_tick` in total.
/// * Discards come first (they free memory); then freezes.
/// * The output is deterministic for a given input.
pub fn plan(policy: &Policy, system: &SystemInfo, tabs: &[TabInfo]) -> Vec<Action> {
    let critical = system.pressure == Pressure::Critical;
    let reason_for_time = if system.pressure > Pressure::Normal {
        Reason::Pressure
    } else {
        Reason::Idle
    };

    let scale = timeout_scale(policy, system);
    let freeze_after = policy.freeze_after.scaled(scale);
    let discard_after = policy.discard_after.scaled(scale);

    // Hidden tabs, most recently used first. The first `keep_warm` stay unfrozen.
    let mut hidden: Vec<&TabInfo> = tabs
        .iter()
        .filter(|t| t.state == TabState::Hidden)
        .collect();
    hidden.sort_by(|a, b| b.last_active.cmp(&a.last_active).then(a.id.cmp(&b.id)));
    let keep_warm = if critical { 0 } else { policy.keep_warm };
    let warm: Vec<TabId> = hidden.iter().take(keep_warm).map(|t| t.id).collect();
    let is_warm = |id: TabId| warm.contains(&id);

    // --- Discards -----------------------------------------------------------
    let mut discards: Vec<(TabId, Reason)> = Vec::new();

    // 1. Idle discards: frozen tabs untouched for `discard_after`.
    let mut idle_frozen: Vec<&TabInfo> = tabs
        .iter()
        .filter(|t| t.state == TabState::Frozen && !t.signals.blocks_discard())
        .filter(|t| system.now.since(t.last_active) >= discard_after)
        .collect();
    idle_frozen.sort_by(|a, b| a.last_active.cmp(&b.last_active).then(a.id.cmp(&b.id)));
    discards.extend(idle_frozen.iter().map(|t| (t.id, reason_for_time)));

    // 2. Memory-driven discards: over budget, or critical pressure.
    let need = bytes_to_free(policy, system);
    if need > 0 {
        let over_budget =
            matches!((system.browser_bytes, system.budget_bytes), (Some(u), Some(b)) if u > b);
        let reason = if over_budget {
            Reason::OverBudget
        } else {
            Reason::Pressure
        };

        let mut freed: u64 = discards
            .iter()
            .filter_map(|(id, _)| tabs.iter().find(|t| t.id == *id))
            .map(|t| t.memory_bytes.unwrap_or(policy.assumed_tab_bytes))
            .sum();

        let mut candidates: Vec<&TabInfo> = tabs
            .iter()
            .filter(|t| matches!(t.state, TabState::Hidden | TabState::Frozen))
            .filter(|t| !t.signals.blocks_discard() && !is_warm(t.id))
            .filter(|t| !discards.iter().any(|(id, _)| *id == t.id))
            .collect();
        candidates.sort_by(|a, b| {
            discard_score(policy, system.now, b)
                .total_cmp(&discard_score(policy, system.now, a))
                .then(a.id.cmp(&b.id))
        });

        for t in candidates {
            if freed >= need {
                break;
            }
            freed += t.memory_bytes.unwrap_or(policy.assumed_tab_bytes);
            discards.push((t.id, reason));
        }
    }

    // --- Freezes ------------------------------------------------------------
    let mut freezes: Vec<&TabInfo> = hidden
        .iter()
        .copied()
        .filter(|t| !is_warm(t.id) && !t.signals.blocks_freeze())
        .filter(|t| !discards.iter().any(|(id, _)| *id == t.id))
        .filter(|t| critical || system.now.since(t.state_since) >= freeze_after)
        .collect();
    // Longest-hidden first, so a capped tick handles the stalest tabs.
    freezes.sort_by(|a, b| a.state_since.cmp(&b.state_since).then(a.id.cmp(&b.id)));

    discards
        .into_iter()
        .map(|(tab, reason)| Action::Discard { tab, reason })
        .chain(freezes.into_iter().map(|t| Action::Freeze {
            tab: t.id,
            reason: reason_for_time,
        }))
        .take(policy.max_actions_per_tick)
        .collect()
}

fn timeout_scale(policy: &Policy, system: &SystemInfo) -> f64 {
    let mut scale = match system.pressure {
        Pressure::Normal => 1.0,
        Pressure::Moderate => policy.moderate_scale,
        Pressure::Critical => 0.0,
    };
    if system.on_battery {
        scale *= policy.battery_scale;
    }
    scale
}

/// How many bytes the planner should try to free by discarding, beyond idle discards.
fn bytes_to_free(policy: &Policy, system: &SystemInfo) -> u64 {
    let over_budget = match (system.browser_bytes, system.budget_bytes) {
        (Some(used), Some(budget)) => used.saturating_sub(budget),
        _ => 0,
    };
    let critical = if system.pressure == Pressure::Critical {
        match system.browser_bytes {
            Some(used) => (used as f64 * policy.critical_target_fraction) as u64,
            // Unknown footprint: aim for a few assumed tabs' worth.
            None => policy.assumed_tab_bytes * 4,
        }
    } else {
        0
    };
    over_budget.max(critical)
}

/// Higher score = better discard candidate: lots of memory, long idle, rarely
/// revisited. Heavy sites get a boost.
fn discard_score(policy: &Policy, now: Millis, t: &TabInfo) -> f64 {
    let bytes = t.memory_bytes.unwrap_or(policy.assumed_tab_bytes) as f64;
    let idle_hours = now.since(t.last_active).0 as f64 / 3_600_000.0;
    let revisit_penalty = 1.0 + f64::from(t.activations) * 0.25;
    let heavy = if t.heavy_site { 1.5 } else { 1.0 };
    bytes * (1.0 + idle_hours) * heavy / revisit_penalty
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    fn tab(id: u64, state: TabState, last_active_min: u64) -> TabInfo {
        TabInfo {
            id: TabId(id),
            state,
            last_active: Millis::from_mins(last_active_min),
            state_since: Millis::from_mins(last_active_min),
            activations: 1,
            memory_bytes: Some(100 * MB),
            heavy_site: false,
            signals: Signals::default(),
        }
    }

    fn sys(now_min: u64) -> SystemInfo {
        SystemInfo {
            now: Millis::from_mins(now_min),
            ..Default::default()
        }
    }

    fn no_warm() -> Policy {
        Policy {
            keep_warm: 0,
            ..Policy::default()
        }
    }

    #[test]
    fn state_machine_happy_path() {
        let mut s = TabState::Unloaded;
        for e in [
            Event::Activate,
            Event::Hide,
            Event::Freeze,
            Event::Discard,
            Event::Activate,
        ] {
            s = next_state(s, e).unwrap();
        }
        assert_eq!(s, TabState::Active);
    }

    #[test]
    fn state_machine_rejects_freezing_active_tab() {
        assert!(next_state(TabState::Active, Event::Freeze).is_err());
        assert!(next_state(TabState::Discarded, Event::Freeze).is_err());
        assert!(next_state(TabState::Unloaded, Event::Discard).is_err());
    }

    #[test]
    fn renderer_crash_discards() {
        assert_eq!(
            next_state(TabState::Frozen, Event::RendererGone),
            Ok(TabState::Discarded)
        );
    }

    #[test]
    fn freezes_after_timeout_only() {
        let tabs = [tab(1, TabState::Hidden, 0), tab(2, TabState::Hidden, 8)];
        let actions = plan(&no_warm(), &sys(10), &tabs);
        assert_eq!(
            actions,
            vec![Action::Freeze {
                tab: TabId(1),
                reason: Reason::Idle
            }]
        );
    }

    #[test]
    fn keeps_most_recent_tabs_warm() {
        let tabs = [
            tab(1, TabState::Hidden, 0),
            tab(2, TabState::Hidden, 1),
            tab(3, TabState::Hidden, 2),
        ];
        let p = Policy {
            keep_warm: 2,
            ..Policy::default()
        };
        let actions = plan(&p, &sys(30), &tabs);
        assert_eq!(
            actions,
            vec![Action::Freeze {
                tab: TabId(1),
                reason: Reason::Idle
            }]
        );
    }

    #[test]
    fn never_touches_active_tab() {
        let tabs = [tab(1, TabState::Active, 0)];
        let s = SystemInfo {
            pressure: Pressure::Critical,
            ..sys(500)
        };
        assert!(plan(&no_warm(), &s, &tabs).is_empty());
    }

    #[test]
    fn audio_blocks_freeze() {
        let mut t = tab(1, TabState::Hidden, 0);
        t.signals.audible = true;
        let s = SystemInfo {
            pressure: Pressure::Critical,
            ..sys(500)
        };
        assert!(plan(&no_warm(), &s, &[t]).is_empty());
    }

    #[test]
    fn unsaved_form_allows_freeze_but_blocks_discard() {
        let mut t = tab(1, TabState::Hidden, 0);
        t.signals.unsaved_form = true;
        let s = SystemInfo {
            pressure: Pressure::Critical,
            browser_bytes: Some(4000 * MB),
            ..sys(500)
        };
        assert_eq!(
            plan(&no_warm(), &s, &[t]),
            vec![Action::Freeze {
                tab: TabId(1),
                reason: Reason::Pressure
            }]
        );
    }

    #[test]
    fn idle_discard_after_long_freeze() {
        let tabs = [tab(1, TabState::Frozen, 0), tab(2, TabState::Frozen, 50)];
        let actions = plan(&no_warm(), &sys(70), &tabs);
        assert_eq!(
            actions,
            vec![Action::Discard {
                tab: TabId(1),
                reason: Reason::Idle
            }]
        );
    }

    #[test]
    fn moderate_pressure_halves_timeouts() {
        let tabs = [tab(1, TabState::Hidden, 0)];
        assert!(plan(&no_warm(), &sys(3), &tabs).is_empty());
        let s = SystemInfo {
            pressure: Pressure::Moderate,
            ..sys(3)
        };
        assert_eq!(
            plan(&no_warm(), &s, &tabs),
            vec![Action::Freeze {
                tab: TabId(1),
                reason: Reason::Pressure
            }]
        );
    }

    #[test]
    fn over_budget_discards_biggest_idlest_until_under() {
        let mut big = tab(1, TabState::Frozen, 10);
        big.memory_bytes = Some(600 * MB);
        let small = tab(2, TabState::Frozen, 10);
        let mut favourite = tab(3, TabState::Frozen, 10);
        favourite.memory_bytes = Some(600 * MB);
        favourite.activations = 40;
        let s = SystemInfo {
            browser_bytes: Some(2_000 * MB),
            budget_bytes: Some(1_500 * MB),
            ..sys(20)
        };
        let actions = plan(&no_warm(), &s, &[big, small, favourite]);
        assert_eq!(
            actions,
            vec![Action::Discard {
                tab: TabId(1),
                reason: Reason::OverBudget
            }]
        );
    }

    #[test]
    fn respects_action_cap() {
        let tabs: Vec<_> = (0..50).map(|i| tab(i, TabState::Hidden, 0)).collect();
        let p = Policy {
            max_actions_per_tick: 5,
            keep_warm: 0,
            ..Policy::default()
        };
        assert_eq!(plan(&p, &sys(60), &tabs).len(), 5);
    }
}
