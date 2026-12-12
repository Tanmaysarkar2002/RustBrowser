//! Cost of one memory sample of our own process tree, which the shell takes
//! every few seconds. Reads the real /proc, so results depend on how many
//! processes the machine runs (reported alongside).

use criterion::{Criterion, black_box, criterion_group, criterion_main};

fn bench(c: &mut Criterion) {
    let pid = std::process::id();
    // A few children, like a browser's renderer and GPU processes.
    let mut kids: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new("sleep")
                .arg("600")
                .spawn()
                .unwrap()
        })
        .collect();
    let procs = std::fs::read_dir("/proc")
        .map(|d| {
            d.filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().parse::<u32>().is_ok())
            })
            .count()
        })
        .unwrap_or(0);
    eprintln!("processes on this machine: {procs}");
    c.bench_function("sample_tree", |b| {
        b.iter(|| black_box(rb_metrics::sample_tree(pid).unwrap()))
    });
    c.bench_function("tree_cpu_seconds", |b| {
        b.iter(|| black_box(rb_metrics::tree_cpu_seconds(pid).unwrap()))
    });
    for k in &mut kids {
        let _ = k.kill();
        let _ = k.wait();
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
