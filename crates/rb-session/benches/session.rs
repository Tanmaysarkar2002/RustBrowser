//! What the shell's one-second tick spends on the session: capture the tab
//! model and serialize it to see whether it changed. Plus restore at start.

use criterion::{BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use rb_core::{Millis, WorkspaceId};
use rb_tabs::TabStore;

fn store(n: usize) -> (TabStore, WorkspaceId) {
    let mut s = TabStore::new();
    let ws = s.add_workspace("Main");
    let other = s.add_workspace("Work");
    let mut last = None;
    for i in 0..n {
        let w = if i % 5 == 0 { other } else { ws };
        let t = s
            .open(
                w,
                format!("https://site{i}.example/some/longer/path?q={i}"),
                None,
                Millis::ZERO,
            )
            .unwrap();
        s.tab_mut(t).unwrap().title = format!("Page number {i} — a typical title");
        if w == ws {
            last = Some(t);
        }
    }
    for chunk in s
        .tabs_in(ws)
        .unwrap()
        .map(|t| t.id)
        .collect::<Vec<_>>()
        .chunks(10)
    {
        let g = s.add_group(ws, "G", 1).unwrap();
        for &t in chunk.iter().take(4) {
            s.set_group(t, Some(g)).unwrap();
        }
    }
    s.activate(last.unwrap(), Millis(1)).unwrap();
    (s, ws)
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("session");
    for n in [50, 500] {
        let (s, ws) = store(n);
        g.bench_with_input(BenchmarkId::new("capture_json", n), &n, |b, _| {
            b.iter(|| {
                let session = rb_session::capture(&s, ws);
                black_box(serde_json::to_string(&session).unwrap())
            })
        });
        let session = rb_session::capture(&s, ws);
        g.bench_with_input(BenchmarkId::new("restore", n), &n, |b, _| {
            b.iter(|| black_box(rb_session::restore(&session, None, Millis::ZERO)))
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
