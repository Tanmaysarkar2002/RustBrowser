//! Planner cost per tick, with a mix of states like a long session.

use criterion::{BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use rb_core::{Millis, Pressure, TabId, TabState};
use rb_lifecycle::{Policy, Signals, SystemInfo, TabInfo, plan};

fn tabs(n: usize) -> Vec<TabInfo> {
    (0..n)
        .map(|i| TabInfo {
            id: TabId(i as u64),
            state: match i % 4 {
                0 => TabState::Hidden,
                1 => TabState::Frozen,
                2 => TabState::Discarded,
                _ => TabState::Hidden,
            },
            last_active: Millis::from_secs(i as u64),
            state_since: Millis::from_secs(i as u64),
            activations: (i % 7) as u32,
            memory_bytes: Some(50_000_000 + i as u64 * 1000),
            heavy_site: i % 13 == 0,
            signals: Signals {
                audible: i % 50 == 0,
                ..Signals::default()
            },
        })
        .collect()
}

fn bench(c: &mut Criterion) {
    let policy = Policy::default();
    let mut g = c.benchmark_group("plan");
    for n in [50, 500] {
        let t = tabs(n);
        let idle = SystemInfo {
            now: Millis::from_mins(120),
            ..Default::default()
        };
        let critical = SystemInfo {
            pressure: Pressure::Critical,
            browser_bytes: Some(n as u64 * 60_000_000),
            ..idle
        };
        g.bench_with_input(BenchmarkId::new("idle", n), &n, |b, _| {
            b.iter(|| black_box(plan(&policy, &idle, &t)))
        });
        g.bench_with_input(BenchmarkId::new("critical", n), &n, |b, _| {
            b.iter(|| black_box(plan(&policy, &critical, &t)))
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
