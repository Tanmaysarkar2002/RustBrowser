//! Process memory and memory-pressure sampling.
//!
//! Parsers are pure functions over the OS's text formats so they can be
//! tested anywhere; only the thin `sample_*` functions touch the system.
//!
//! Platform status: Linux implemented (`/proc/<pid>/smaps_rollup` for PSS,
//! `/proc/pressure/memory` for PSI). macOS (`phys_footprint` via
//! `task_info`) and Windows (private working set) are planned and will need a
//! small, audited `unsafe` FFI module — the only other place ADR 0002 allows it.

use rb_core::Pressure;
use std::io;

/// Memory of one process, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcessMemory {
    pub pid: u32,
    /// Resident set size: counts shared pages fully in every process.
    pub rss: u64,
    /// Proportional set size: shared pages divided among their users.
    /// Summing PSS over a process tree does not double-count shared memory,
    /// so it is the benchmark metric on Linux (study §10.1).
    pub pss: u64,
    /// Pages used only by this process.
    pub private: u64,
}

/// Parse `/proc/<pid>/smaps_rollup`.
pub fn parse_smaps_rollup(pid: u32, text: &str) -> Option<ProcessMemory> {
    let mut m = ProcessMemory {
        pid,
        ..Default::default()
    };
    let mut seen_pss = false;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let kb = || {
            rest.split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .map(|v| v * 1024)
        };
        match key {
            "Rss" => m.rss = kb()?,
            "Pss" => {
                m.pss = kb()?;
                seen_pss = true;
            }
            "Private_Clean" | "Private_Dirty" => m.private += kb()?,
            _ => {}
        }
    }
    seen_pss.then_some(m)
}

/// Parse the parent pid out of `/proc/<pid>/stat`. The command name is in
/// parentheses and may itself contain spaces or parentheses, so split after
/// the *last* `)`.
pub fn parse_stat_ppid(text: &str) -> Option<u32> {
    let after = &text[text.rfind(')')? + 1..];
    // Fields after comm: state, ppid, ...
    after.split_whitespace().nth(1)?.parse().ok()
}

/// CPU time (user + system) in clock ticks from `/proc/<pid>/stat`
/// (fields 14 and 15, counted after the command name).
pub fn parse_stat_cpu_ticks(text: &str) -> Option<u64> {
    let after = &text[text.rfind(')')? + 1..];
    let mut fields = after.split_whitespace();
    // After comm: field 3 is state, so utime (14) and stime (15) are the 12th and 13th here.
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime + stime)
}

/// Linux reports /proc CPU times in USER_HZ, which is 100 on every mainstream configuration.
pub const USER_HZ: u64 = 100;

/// Thresholds for mapping Linux PSI to a pressure level.
/// Initial guesses; to be calibrated in spike S2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PsiThresholds {
    /// `some avg10` (% of time at least one task stalled on memory) for Moderate.
    pub moderate_some_avg10: f64,
    /// `full avg10` (% of time all tasks stalled) for Critical.
    pub critical_full_avg10: f64,
}

impl Default for PsiThresholds {
    fn default() -> Self {
        Self {
            moderate_some_avg10: 10.0,
            critical_full_avg10: 5.0,
        }
    }
}

/// Parse `/proc/pressure/memory` into a pressure level.
pub fn parse_psi_memory(text: &str, t: PsiThresholds) -> Option<Pressure> {
    let avg10 = |kind: &str| -> Option<f64> {
        let line = text.lines().find(|l| l.starts_with(kind))?;
        line.split_whitespace()
            .find_map(|f| f.strip_prefix("avg10="))?
            .parse()
            .ok()
    };
    let some = avg10("some")?;
    let full = avg10("full").unwrap_or(0.0);
    Some(if full >= t.critical_full_avg10 {
        Pressure::Critical
    } else if some >= t.moderate_some_avg10 {
        Pressure::Moderate
    } else {
        Pressure::Normal
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs;

    pub fn sample_process(pid: u32) -> io::Result<ProcessMemory> {
        let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))?;
        parse_smaps_rollup(pid, &text).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "unexpected smaps_rollup format")
        })
    }

    pub fn descendants(root: u32) -> io::Result<Vec<u32>> {
        let mut parent_of = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            // Processes can exit between listing and reading; skip them.
            if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
                if let Some(ppid) = parse_stat_ppid(&stat) {
                    parent_of.push((pid, ppid));
                }
            }
        }
        let mut tree = vec![root];
        let mut i = 0;
        while i < tree.len() {
            let p = tree[i];
            tree.extend(parent_of.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
            i += 1;
        }
        Ok(tree)
    }

    pub fn tree_cpu_ticks(root: u32) -> io::Result<u64> {
        Ok(descendants(root)?
            .into_iter()
            .filter_map(|pid| fs::read_to_string(format!("/proc/{pid}/stat")).ok())
            .filter_map(|s| parse_stat_cpu_ticks(&s))
            .sum())
    }

    pub fn sample_pressure(t: PsiThresholds) -> io::Result<Pressure> {
        let text = fs::read_to_string("/proc/pressure/memory")?;
        parse_psi_memory(&text, t)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unexpected PSI format"))
    }
}

/// Memory of one process.
pub fn sample_process(pid: u32) -> io::Result<ProcessMemory> {
    #[cfg(target_os = "linux")]
    return linux::sample_process(pid);
    #[cfg(not(target_os = "linux"))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("memory sampling not yet implemented on this OS (pid {pid})"),
    ));
}

/// Memory of `root` and all its descendants (the browser's process tree).
/// Processes that exit mid-sample are skipped.
pub fn sample_tree(root: u32) -> io::Result<Vec<ProcessMemory>> {
    #[cfg(target_os = "linux")]
    return Ok(linux::descendants(root)?
        .into_iter()
        .filter_map(|pid| linux::sample_process(pid).ok())
        .collect());
    #[cfg(not(target_os = "linux"))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("memory sampling not yet implemented on this OS (pid {root})"),
    ));
}

/// Total CPU time used so far by `root` and its descendants, in seconds.
/// Processes that already exited are not counted, so compare deltas over
/// windows in which the process set is stable.
pub fn tree_cpu_seconds(root: u32) -> io::Result<f64> {
    #[cfg(target_os = "linux")]
    return Ok(linux::tree_cpu_ticks(root)? as f64 / USER_HZ as f64);
    #[cfg(not(target_os = "linux"))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("CPU sampling not yet implemented on this OS (pid {root})"),
    ));
}

/// Current OS memory pressure.
pub fn sample_pressure(thresholds: PsiThresholds) -> io::Result<Pressure> {
    #[cfg(target_os = "linux")]
    return linux::sample_pressure(thresholds);
    #[cfg(not(target_os = "linux"))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("pressure sampling not yet implemented ({thresholds:?})"),
    ));
}

/// `MemTotal` from `/proc/meminfo`, in bytes.
pub fn parse_meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Physical memory installed (Linux: `MemTotal`).
pub fn system_memory_total() -> io::Result<u64> {
    #[cfg(target_os = "linux")]
    return parse_meminfo_total(&std::fs::read_to_string("/proc/meminfo")?)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no MemTotal in /proc/meminfo"));
    #[cfg(not(target_os = "linux"))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "system memory not yet implemented on this OS",
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_total() {
        let text = "MemTotal:       16303428 kB\nMemFree:  1 kB\n";
        assert_eq!(parse_meminfo_total(text), Some(16_303_428 * 1024));
        assert_eq!(parse_meminfo_total("MemFree: 1 kB"), None);
    }

    const SMAPS: &str = "\
55d0a0000000-7ffd5b5fe000 ---p 00000000 00:00 0                          [rollup]
Rss:              204800 kB
Pss:              150000 kB
Pss_Anon:         100000 kB
Shared_Clean:      40000 kB
Private_Clean:     10000 kB
Private_Dirty:    120000 kB
Swap:                  0 kB
";

    #[test]
    fn parses_smaps_rollup() {
        let m = parse_smaps_rollup(7, SMAPS).unwrap();
        assert_eq!(
            m,
            ProcessMemory {
                pid: 7,
                rss: 204_800 * 1024,
                pss: 150_000 * 1024,
                private: 130_000 * 1024
            }
        );
    }

    #[test]
    fn rejects_text_without_pss() {
        assert_eq!(parse_smaps_rollup(1, "Rss: 10 kB\n"), None);
    }

    #[test]
    fn stat_ppid_survives_odd_comm() {
        assert_eq!(
            parse_stat_ppid("1234 (Web Content (x)) S 99 1234 1234 0 -1"),
            Some(99)
        );
    }

    #[test]
    fn stat_cpu_ticks() {
        // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime ...
        let stat = "42 (Web (Content)) S 1 42 42 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0";
        assert_eq!(parse_stat_cpu_ticks(stat), Some(300));
    }

    #[test]
    fn psi_levels() {
        let t = PsiThresholds::default();
        let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
        let busy = "some avg10=22.50 avg60=3.00 avg300=1.00 total=9\nfull avg10=1.00 avg60=0.10 avg300=0.00 total=1\n";
        let thrash = "some avg10=80.00 avg60=50.00 avg300=9.00 total=9\nfull avg10=40.00 avg60=20.00 avg300=4.00 total=9\n";
        assert_eq!(parse_psi_memory(calm, t), Some(Pressure::Normal));
        assert_eq!(parse_psi_memory(busy, t), Some(Pressure::Moderate));
        assert_eq!(parse_psi_memory(thrash, t), Some(Pressure::Critical));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn samples_own_process_tree() {
        let me = std::process::id();
        let tree = sample_tree(me).unwrap();
        let own = tree
            .iter()
            .find(|m| m.pid == me)
            .expect("own process sampled");
        assert!(own.pss > 0 && own.rss >= own.pss);
    }
}
