//! What the shell's one-second tick spends on the session: capture the tab
//! model and serialize it to see whether it changed. Plus restore at start.

use criterion::{BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use rb_core::{Millis, WorkspaceId};
use rb_session::bookmarks::{self, Bookmarks};
use rb_session::history::{self, History};
use rb_session::search::Query;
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

/// A full history: 20,000 pages on 2,000 sites, titles like real ones.
fn history() -> History {
    let mut h = History::default();
    let now = 1_800_000_000;
    for i in 0..history::MAX_ENTRIES {
        let url = format!(
            "https://site{}.example/articles/{i}/some-slug-words?ref=feed",
            i % 2000
        );
        h.visit(&url, now - (i as u64) * 300);
        h.set_title(
            &url,
            &format!("Article {i}: notes on databases, caching and the web"),
        );
    }
    h
}

fn bench_history(c: &mut Criterion) {
    let h = history();
    let now = 1_800_000_000;
    let mut g = c.benchmark_group("history_20k");
    // One keystroke in the command bar.
    for q in ["site12", "caching web", "zzz"] {
        g.bench_with_input(BenchmarkId::new("suggest", q), &q, |b, q| {
            let query = Query::new(q);
            b.iter(|| black_box(h.suggest(&query, now, 5)))
        });
    }
    // The history page: newest 300, and a search.
    g.bench_function("recent_300", |b| {
        let query = Query::new("");
        b.iter(|| black_box(h.recent(&query, 300)))
    });
    g.bench_function("recent_300_search", |b| {
        let query = Query::new("articles/1");
        b.iter(|| black_box(h.recent(&query, 300)))
    });
    g.bench_function("visit_existing", |b| {
        let mut h = h.clone();
        b.iter(|| {
            h.visit(
                "https://site7.example/articles/7/some-slug-words?ref=feed",
                now,
            )
        })
    });
    g.finish();
}

/// A full bookmark list: the star in the address field asks about the
/// active page on every refresh (once a second per window).
fn bench_bookmarks(c: &mut Criterion) {
    let mut bm = Bookmarks::default();
    for i in 0..bookmarks::MAX_BOOKMARKS {
        bm.add(
            &format!("https://site{}.example/docs/{i}/guide", i % 500),
            &format!("Guide {i}"),
            1_800_000_000,
        );
    }
    let mut g = c.benchmark_group("bookmarks_10k");
    g.bench_function("find_missing", |b| {
        b.iter(|| black_box(bm.find("https://site3.example/docs/3/guide?x")))
    });
    g.bench_function("search", |b| {
        let query = Query::new("guide 42");
        b.iter(|| black_box(bm.search(&query, 3)))
    });
    g.finish();
}

criterion_group!(benches, bench, bench_history, bench_bookmarks);
criterion_main!(benches);
