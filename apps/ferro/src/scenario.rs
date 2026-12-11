//! Scripted measurement scenarios (spike S2).
//!
//! `--scenario=s2 --urls=<base>,<page1>,<page2>,… --scenario-out=<file>`
//!
//! For every page: load it beside an always-active base tab, then measure the
//! whole process tree (PSS and CPU) with the page active, hidden, frozen,
//! resumed, discarded and restored. The planner is off while a scenario runs,
//! so every transition is the scenario's own.

use rb_browser::Browser;
use rb_core::{Millis, TabId, TabState, WorkspaceId};
use rb_engine::{Command, Engine};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Instant;
use tracing::{info, warn};

#[derive(Debug, Clone)]
enum Step {
    Open(usize, String),
    Activate(usize),
    Freeze(usize),
    Resume(usize),
    Discard(usize),
    Close(usize),
    Wait(u32),
    Measure(&'static str),
}

#[derive(Debug, Clone)]
pub struct Record {
    pub page: String,
    pub state: &'static str,
    pub pss_bytes: u64,
    pub processes: usize,
    /// Average CPU use of the whole tree since the previous measurement, in % of one core.
    pub cpu_percent: f64,
}

#[derive(Debug)]
pub struct Scenario {
    steps: VecDeque<Step>,
    slots: [Option<TabId>; 2],
    waiting: u32,
    page: String,
    last_cpu: Option<(Instant, f64)>,
    pub records: Vec<Record>,
}

impl Scenario {
    /// `urls[0]` is the base tab; every other URL is measured in turn.
    pub fn s2(urls: &[String]) -> Option<Self> {
        let (base, pages) = urls.split_first()?;
        let mut steps = vec![
            Step::Open(0, base.clone()),
            Step::Activate(0),
            Step::Wait(8),
            Step::Measure("baseline"),
        ];
        for p in pages {
            steps.extend([
                Step::Open(1, p.clone()),
                Step::Activate(1),
                Step::Wait(10),
                Step::Measure("active"),
                Step::Activate(0),
                Step::Wait(6),
                Step::Measure("hidden"),
                Step::Freeze(1),
                Step::Wait(6),
                Step::Measure("frozen"),
                Step::Resume(1),
                Step::Wait(8),
                Step::Measure("resumed"),
                // Activation (the real path out of Frozen): its visibility-visible
                // beacon carries ticksWhileHidden, showing how long timers stopped.
                Step::Activate(1),
                Step::Wait(3),
                Step::Measure("shown"),
                Step::Activate(0),
                Step::Wait(2),
                Step::Discard(1),
                Step::Wait(6),
                Step::Measure("discarded"),
                Step::Activate(1),
                Step::Wait(10),
                Step::Measure("restored"),
                Step::Activate(0),
                Step::Close(1),
                Step::Wait(4),
            ]);
        }
        Some(Self {
            steps: steps.into(),
            slots: [None, None],
            waiting: 0,
            page: base.clone(),
            last_cpu: None,
            records: Vec::new(),
        })
    }

    /// Advance by one tick. Returns `false` once the scenario is finished.
    pub fn tick<E: Engine>(&mut self, b: &mut Browser<E>, ws: WorkspaceId, now: Millis) -> bool {
        if self.waiting > 0 {
            self.waiting -= 1;
            return true;
        }
        // Run steps until one asks to wait.
        while let Some(step) = self.steps.pop_front() {
            if let Err(e) = self.run(&step, b, ws, now) {
                warn!(?step, error = %e, "scenario step failed");
            }
            if let Step::Wait(n) = step {
                self.waiting = n.saturating_sub(1);
                return true;
            }
        }
        false
    }

    fn slot(&self, i: usize) -> Result<TabId, String> {
        self.slots[i].ok_or_else(|| format!("slot {i} empty"))
    }

    fn run<E: Engine>(
        &mut self,
        step: &Step,
        b: &mut Browser<E>,
        ws: WorkspaceId,
        now: Millis,
    ) -> Result<(), String> {
        let set = |b: &mut Browser<E>, tab, state| {
            b.tabs_mut()
                .set_state(tab, state, now)
                .map_err(|e| e.to_string())
        };
        match step {
            Step::Open(i, url) => {
                self.slots[*i] = Some(b.open(ws, url, now).map_err(|e| e.to_string())?);
                if *i == 1 {
                    self.page = url.clone();
                }
            }
            Step::Activate(i) => b.activate(self.slot(*i)?, now).map_err(|e| e.to_string())?,
            Step::Freeze(i) => {
                let tab = self.slot(*i)?;
                b.engine_mut()
                    .execute(Command::Freeze { tab })
                    .map_err(|e| e.to_string())?;
                set(b, tab, TabState::Frozen)?;
            }
            Step::Resume(i) => {
                let tab = self.slot(*i)?;
                b.engine_mut()
                    .execute(Command::Resume { tab })
                    .map_err(|e| e.to_string())?;
                set(b, tab, TabState::Hidden)?;
            }
            Step::Discard(i) => {
                let tab = self.slot(*i)?;
                b.engine_mut()
                    .execute(Command::Discard { tab })
                    .map_err(|e| e.to_string())?;
                set(b, tab, TabState::Discarded)?;
            }
            Step::Close(i) => {
                let tab = self.slot(*i)?;
                b.close(tab, now).map_err(|e| e.to_string())?;
                self.slots[*i] = None;
            }
            Step::Wait(_) => {}
            Step::Measure(state) => self.measure(state),
        }
        Ok(())
    }

    fn measure(&mut self, state: &'static str) {
        let root = std::process::id();
        let procs = rb_metrics::sample_tree(root).unwrap_or_default();
        let cpu_now = rb_metrics::tree_cpu_seconds(root).unwrap_or(0.0);
        let at = Instant::now();
        let cpu_percent = self.last_cpu.map_or(0.0, |(t, c)| {
            let secs = at.duration_since(t).as_secs_f64();
            if secs > 0.0 {
                ((cpu_now - c) / secs * 100.0).max(0.0)
            } else {
                0.0
            }
        });
        self.last_cpu = Some((at, cpu_now));
        let record = Record {
            page: if state == "baseline" {
                "(base tab only)".into()
            } else {
                self.page.clone()
            },
            state,
            pss_bytes: procs.iter().map(|p| p.pss).sum(),
            processes: procs.len(),
            cpu_percent,
        };
        info!(page = %record.page, state, mb = record.pss_bytes / (1 << 20), procs = record.processes, cpu = format!("{:.1}%", cpu_percent), "measure");
        self.records.push(record);
    }

    /// Markdown report: one row per page, PSS deltas against the baseline.
    pub fn report(&self) -> String {
        let mb = |b: u64| b as f64 / (1u64 << 20) as f64;
        let baseline = self
            .records
            .iter()
            .find(|r| r.state == "baseline")
            .map_or(0, |r| r.pss_bytes);
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Baseline (browser + base tab): {:.0} MB PSS\n",
            mb(baseline)
        );
        let _ = writeln!(
            out,
            "Memory added by the measured page (MB PSS over baseline); CPU = whole tree, % of one core over the preceding wait.\n"
        );
        let _ = writeln!(
            out,
            "| Page | Active | Hidden | Frozen | Resumed | Discarded | Restored | CPU active | CPU hidden | CPU frozen | CPU shown after resume |"
        );
        let _ = writeln!(
            out,
            "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
        );
        let mut pages: Vec<&str> = self
            .records
            .iter()
            .filter(|r| r.state != "baseline")
            .map(|r| r.page.as_str())
            .collect();
        pages.dedup();
        for page in pages {
            let get = |s: &str| self.records.iter().find(|r| r.page == page && r.state == s);
            let delta = |s: &str| {
                get(s).map_or("–".into(), |r| {
                    format!("{:+.0}", mb(r.pss_bytes) - mb(baseline))
                })
            };
            let cpu = |s: &str| get(s).map_or("–".into(), |r| format!("{:.1}%", r.cpu_percent));
            let name = page.rsplit('/').next().unwrap_or(page);
            let _ = writeln!(
                out,
                "| {name} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                delta("active"),
                delta("hidden"),
                delta("frozen"),
                delta("resumed"),
                delta("discarded"),
                delta("restored"),
                cpu("active"),
                cpu("hidden"),
                cpu("frozen"),
                cpu("shown")
            );
        }
        out
    }
}
