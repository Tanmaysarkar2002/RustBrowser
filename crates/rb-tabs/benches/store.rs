//! Tab model operations at realistic and heavy tab counts.
//!
//! The sidebar calls these on every click and drag; the planner reads the
//! whole store every 30 s. 50 tabs is a typical window, 500 a hoarder's.

use criterion::{BatchSize, BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use rb_core::{GroupId, Millis, TabId, WorkspaceId};
use rb_tabs::TabStore;

/// `n` tabs in one workspace; every tenth tab starts a group of five.
fn store(n: usize) -> (TabStore, WorkspaceId, Vec<TabId>, Vec<GroupId>) {
    let mut s = TabStore::new();
    let ws = s.add_workspace("Main");
    let ids: Vec<_> = (0..n)
        .map(|i| {
            s.open(
                ws,
                format!("https://site{i}.example/page"),
                None,
                Millis::ZERO,
            )
            .unwrap()
        })
        .collect();
    let mut groups = Vec::new();
    for chunk in ids.chunks(10) {
        let g = s.add_group(ws, "G", 0).unwrap();
        for &t in chunk.iter().take(5) {
            s.set_group(t, Some(g)).unwrap();
        }
        groups.push(g);
    }
    (s, ws, ids, groups)
}

fn bench(c: &mut Criterion) {
    for n in [50, 500] {
        let (s, ws, ids, groups) = store(n);
        let mut g = c.benchmark_group("tabs");
        g.bench_with_input(BenchmarkId::new("open_close", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| {
                    let t = s
                        .open(ws, "https://new.example/", Some(ids[n / 2]), Millis(1))
                        .unwrap();
                    s.close(t).unwrap();
                },
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("activate", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| {
                    for (i, &t) in ids.iter().step_by(n / 10).enumerate() {
                        s.activate(t, Millis(i as u64)).unwrap();
                    }
                },
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("drag_into_group", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| {
                    s.move_tab_before(ids[n - 1], Some(ids[1]), Some(groups[0]))
                        .unwrap()
                },
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("set_group", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| s.set_group(ids[n - 1], Some(groups[0])).unwrap(),
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("move_step", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| {
                    for _ in 0..10 {
                        s.move_step(ids[n / 2 + 7], false).unwrap();
                    }
                },
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("close_grouped", n), &n, |b, _| {
            b.iter_batched_ref(
                || s.clone(),
                |s| s.close(ids[n / 2]).unwrap(),
                BatchSize::SmallInput,
            )
        });
        g.bench_with_input(BenchmarkId::new("lifecycle_snapshot", n), &n, |b, _| {
            b.iter(|| black_box(s.lifecycle_snapshot()))
        });
        g.finish();
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
