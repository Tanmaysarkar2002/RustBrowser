//! Property tests: the planner's safety guarantees must hold for any input.

use proptest::prelude::*;
use rb_core::{Millis, Pressure, TabId, TabState};
use rb_lifecycle::{Action, Policy, Signals, SystemInfo, TabInfo, plan};
use std::collections::HashSet;

fn state() -> impl Strategy<Value = TabState> {
    prop_oneof![
        Just(TabState::Unloaded),
        Just(TabState::Active),
        Just(TabState::Hidden),
        Just(TabState::Frozen),
        Just(TabState::Discarded),
    ]
}

fn signals() -> impl Strategy<Value = Signals> {
    (any::<[bool; 7]>()).prop_map(|b| Signals {
        audible: b[0],
        capturing: b[1],
        pending_transfer: b[2],
        devtools_attached: b[3],
        keep_awake: b[4],
        unsaved_form: b[5],
        beforeunload: b[6],
    })
}

fn tabs() -> impl Strategy<Value = Vec<TabInfo>> {
    prop::collection::vec(
        (
            state(),
            0u64..10_000_000,
            0u64..10_000_000,
            0u32..100,
            prop::option::of(0u64..2_000_000_000),
            any::<bool>(),
            signals(),
        ),
        0..80,
    )
    .prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(
                |(i, (state, last, since, activations, memory_bytes, heavy_site, signals))| {
                    TabInfo {
                        id: TabId(i as u64),
                        state,
                        last_active: Millis(last),
                        state_since: Millis(since),
                        activations,
                        memory_bytes,
                        heavy_site,
                        signals,
                    }
                },
            )
            .collect()
    })
}

fn system() -> impl Strategy<Value = SystemInfo> {
    (
        10_000_000u64..20_000_000,
        prop_oneof![
            Just(Pressure::Normal),
            Just(Pressure::Moderate),
            Just(Pressure::Critical)
        ],
        prop::option::of(0u64..20_000_000_000),
        prop::option::of(0u64..20_000_000_000),
        any::<bool>(),
    )
        .prop_map(
            |(now, pressure, browser_bytes, budget_bytes, on_battery)| SystemInfo {
                now: Millis(now),
                pressure,
                browser_bytes,
                budget_bytes,
                on_battery,
            },
        )
}

fn policy() -> impl Strategy<Value = Policy> {
    (0usize..5, 1usize..20).prop_map(|(keep_warm, max_actions_per_tick)| Policy {
        keep_warm,
        max_actions_per_tick,
        ..Policy::default()
    })
}

proptest! {
    #[test]
    fn planner_safety(policy in policy(), system in system(), tabs in tabs()) {
        let actions = plan(&policy, &system, &tabs);
        let by_id = |id: TabId| tabs.iter().find(|t| t.id == id).unwrap();

        prop_assert!(actions.len() <= policy.max_actions_per_tick);

        let mut seen = HashSet::new();
        for a in &actions {
            prop_assert!(seen.insert(a.tab()), "two actions for {:?}", a.tab());
            let t = by_id(a.tab());
            match a {
                Action::Freeze { .. } => {
                    prop_assert_eq!(t.state, TabState::Hidden);
                    prop_assert!(!t.signals.blocks_freeze());
                }
                Action::Discard { .. } => {
                    prop_assert!(matches!(t.state, TabState::Hidden | TabState::Frozen));
                    prop_assert!(!t.signals.blocks_discard());
                }
            }
        }

        // Discards always precede freezes.
        if let Some(first_freeze) = actions.iter().position(|a| matches!(a, Action::Freeze { .. })) {
            let tail_all_freezes = actions[first_freeze..].iter().all(|a| matches!(a, Action::Freeze { .. }));
            prop_assert!(tail_all_freezes, "a discard follows a freeze");
        }

        // Deterministic.
        prop_assert_eq!(&actions, &plan(&policy, &system, &tabs));
    }

    #[test]
    fn normal_pressure_without_budget_never_discards_recent_tabs(
        policy in policy(), tabs in tabs(), now in 10_000_000u64..20_000_000,
    ) {
        let system = SystemInfo { now: Millis(now), ..Default::default() };
        for a in plan(&policy, &system, &tabs) {
            if let Action::Discard { tab, .. } = a {
                let t = tabs.iter().find(|t| t.id == tab).unwrap();
                prop_assert!(system.now.since(t.last_active) >= policy.discard_after);
            }
        }
    }
}
