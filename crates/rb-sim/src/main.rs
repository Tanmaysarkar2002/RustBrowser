//! Lifecycle-policy simulator.
//!
//! Replays a scripted browsing session — 50 tabs open, 3 in active use, an
//! occasional visit to an old tab — through the real coordinator and planner
//! on top of the mock engine, and compares policies.
//!
//! The memory figures come from `MockEngine`'s model (a per-URL footprint, 95%
//! kept on freeze, 0 on discard). They are useful to compare *policies* and to
//! catch regressions, **not** as predictions of real browser memory. Real
//! numbers come from spike S2/S6 on the CEF build.
//!
//! Usage: `cargo run -p rb-sim --release [-- --tabs 50 --hours 3]`

use rb_browser::Browser;
use rb_core::{Millis, Pressure, TabId};
use rb_engine::mock::MockEngine;
use rb_lifecycle::{Policy, SystemInfo};

const MB: u64 = 1024 * 1024;

/// Small deterministic PRNG (xorshift64*), so runs are reproducible without dependencies.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

struct Outcome {
    name: &'static str,
    samples: Vec<(Millis, u64)>,
    peak: u64,
    resumes: u64,
    reloads: u64,
    freezes: u64,
    discards: u64,
}

fn run(
    name: &'static str,
    policy: Policy,
    tabs: usize,
    hours: u64,
    budget: Option<u64>,
) -> Outcome {
    let mut b = Browser::new(MockEngine::default(), policy);
    let ws = b.add_workspace("Main");
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);

    // Morning: the user opens and looks at every tab, so all of them get loaded.
    let ids: Vec<TabId> = (0..tabs)
        .map(|i| {
            b.open(ws, &format!("https://site{i}.example/page"), Millis::ZERO)
                .unwrap()
        })
        .collect();
    for (i, id) in ids.iter().enumerate() {
        b.activate(*id, Millis::from_secs(i as u64 * 5)).unwrap();
    }

    let hot = [ids[0], ids[1], ids[2]];
    let end = Millis::from_mins(hours * 60);
    let tick = Millis::from_secs(30);
    let mut now = Millis::from_secs(tabs as u64 * 5);
    let mut samples = Vec::new();
    let mut peak = 0;
    let mut step = 0u64;

    while now < end {
        // Every 90 s the user switches among the 3 hot tabs; every ~15 min they revisit an old tab.
        if step % 3 == 0 {
            let target = if rng.below(30) == 0 {
                ids[3 + rng.below(tabs as u64 - 3) as usize]
            } else {
                hot[rng.below(3) as usize]
            };
            b.activate(target, now).unwrap();
        }
        let used = b.engine().total_bytes();
        let pressure = match budget {
            Some(limit) if used > limit => Pressure::Moderate,
            _ => Pressure::Normal,
        };
        b.tick(&SystemInfo {
            now,
            pressure,
            browser_bytes: Some(used),
            budget_bytes: budget,
            on_battery: false,
        });
        b.pump_events(now);

        let used = b.engine().total_bytes();
        peak = peak.max(used);
        if now.0 % Millis::from_mins(30).0 < tick.0 {
            samples.push((now, used));
        }
        now = now + tick;
        step += 1;
    }
    samples.push((end, b.engine().total_bytes()));

    let s = b.stats();
    Outcome {
        name,
        samples,
        peak,
        resumes: s.resumes,
        reloads: s.reloads - tabs as u64,
        freezes: s.freezes,
        discards: s.discards,
    }
}

fn arg(name: &str, default: u64) -> u64 {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let tabs = arg("--tabs", 50).max(4) as usize;
    let hours = arg("--hours", 3).max(1);
    let never = Millis(u64::MAX / 4);

    let outcomes = [
        run(
            "no lifecycle policy",
            Policy {
                freeze_after: never,
                discard_after: never,
                ..Policy::default()
            },
            tabs,
            hours,
            None,
        ),
        run(
            "freeze only",
            Policy {
                discard_after: never,
                ..Policy::default()
            },
            tabs,
            hours,
            None,
        ),
        run(
            "freeze + idle discard (default)",
            Policy::default(),
            tabs,
            hours,
            None,
        ),
        run(
            "default + 2 GB budget",
            Policy::default(),
            tabs,
            hours,
            Some(2048 * MB),
        ),
    ];

    println!("Synthetic model — compares policies, does not predict real memory.");
    println!("{tabs} tabs, 3 in active use, {hours} h session, tick 30 s\n");
    print!("{:<34}", "policy \\ time");
    for (t, _) in &outcomes[0].samples {
        print!("{:>9}", format!("{}m", t.0 / 60_000));
    }
    println!(
        "{:>9}{:>9}{:>9}{:>9}{:>9}",
        "peak", "freezes", "discard", "resumes", "reloads"
    );
    for o in &outcomes {
        print!("{:<34}", o.name);
        for (_, bytes) in &o.samples {
            print!(
                "{:>9}",
                format!("{:.1}G", *bytes as f64 / 1024.0 / MB as f64)
            );
        }
        println!(
            "{:>9}{:>9}{:>9}{:>9}{:>9}",
            format!("{:.1}G", o.peak as f64 / 1024.0 / MB as f64),
            o.freezes,
            o.discards,
            o.resumes,
            o.reloads
        );
    }
    println!(
        "\nresumes = instant switches to frozen tabs; reloads = switches that had to reload a discarded tab (excluding first loads)."
    );
}
