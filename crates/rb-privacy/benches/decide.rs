//! Spike S3 micro-benchmark: per-request decision latency.
//!
//! With `RB_FILTER_LISTS=path1:path2` it compiles real lists (e.g. EasyList +
//! EasyPrivacy, fetched by `scripts/fetch-filter-lists.sh`); otherwise it uses
//! a small synthetic list, which understates real cost.

use criterion::{Criterion, black_box, criterion_group, criterion_main};
use rb_privacy::{PrivacyEngine, ResourceType};

const URLS: &[(&str, &str, ResourceType)] = &[
    (
        "https://www.googletagmanager.com/gtm.js?id=GTM-XXXX",
        "https://news.example.com/article",
        ResourceType::Script,
    ),
    (
        "https://cdn.example.com/static/app.3f9a.js",
        "https://news.example.com/article",
        ResourceType::Script,
    ),
    (
        "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
        "https://blog.example.org/",
        ResourceType::Script,
    ),
    (
        "https://images.example.net/photo/1234.jpg",
        "https://shop.example.net/item/1",
        ResourceType::Image,
    ),
    (
        "https://connect.facebook.net/en_US/fbevents.js",
        "https://shop.example.net/",
        ResourceType::Script,
    ),
    (
        "https://fonts.gstatic.com/s/inter/v12/font.woff2",
        "https://docs.example.dev/",
        ResourceType::Font,
    ),
    (
        "https://api.example.dev/v1/items?page=2",
        "https://docs.example.dev/",
        ResourceType::Xhr,
    ),
    (
        "https://stats.example-analytics.io/collect?v=1&tid=UA-1",
        "https://docs.example.dev/",
        ResourceType::Ping,
    ),
];

fn load_engine() -> (PrivacyEngine, String) {
    match std::env::var("RB_FILTER_LISTS") {
        Ok(paths) => {
            let texts: Vec<String> = paths
                .split(':')
                .map(|p| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p}: {e}")))
                .collect();
            let rules: usize = texts.iter().map(|t| t.lines().count()).sum();
            let t0 = std::time::Instant::now();
            let engine = PrivacyEngine::from_lists(texts.iter().map(String::as_str));
            eprintln!("compiled {rules} lines in {:?}", t0.elapsed());
            (engine, format!("real lists ({rules} lines)"))
        }
        Err(_) => {
            let synthetic: String = (0..5_000)
                .map(|i| format!("||ads{i}.example^\n"))
                .collect::<String>()
                + "||googletagmanager.com^\n||googlesyndication.com^\n||facebook.net^$third-party\n||example-analytics.io^\n";
            (
                PrivacyEngine::from_lists([synthetic.as_str()]),
                "synthetic list".into(),
            )
        }
    }
}

fn bench(c: &mut Criterion) {
    let (engine, label) = load_engine();
    for (url, src, ty) in URLS {
        eprintln!("{:?} {url}", engine.decide(url, src, *ty));
    }
    c.bench_function(&format!("decide/8 mixed requests, {label}"), |b| {
        b.iter(|| {
            for (url, src, ty) in URLS {
                black_box(engine.decide(black_box(url), black_box(src), *ty));
            }
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
