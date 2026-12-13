//! Windows sampling: the process list from a ToolHelp snapshot, private
//! bytes and CPU times from each process, and the system's memory status.
//!
//! The only `unsafe` in this crate (ADR 0002): each call fills a plain,
//! sized struct owned here, and every handle is closed by `Handle`'s drop.
#![allow(unsafe_code)]

use super::ProcessMemory;
use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// A handle that is closed when dropped.
struct Handle(HANDLE);

impl Handle {
    fn new(h: HANDLE) -> io::Result<Self> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }

    /// Query access to `pid`: enough for memory counters and times. The
    /// browser may open its sandboxed children with it.
    fn open_process(pid: u32) -> io::Result<Self> {
        // SAFETY: no pointers; the result is checked by `new`.
        Self::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid handle owned by this value, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Every running process as (pid, parent pid).
pub fn processes() -> io::Result<Vec<(u32, u32)>> {
    // SAFETY: no pointers; the result is checked.
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(256);
    // SAFETY: `entry` is a live, correctly sized `PROCESSENTRY32W`.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        out.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    Ok(out)
}

/// Memory of one process. Windows has no proportional measure: `pss` holds
/// private bytes (committed memory only this process uses), which, like
/// PSS, can be summed over the tree without counting shared pages twice.
pub fn sample_process(pid: u32) -> io::Result<ProcessMemory> {
    let process = Handle::open_process(pid)?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `counters` is a live `PROCESS_MEMORY_COUNTERS_EX`, which starts
    // with `PROCESS_MEMORY_COUNTERS`; `cb` tells the call its real size.
    check(unsafe {
        K32GetProcessMemoryInfo(
            process.0,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    })?;
    let private = counters.PrivateUsage as u64;
    Ok(ProcessMemory {
        pid,
        rss: counters.WorkingSetSize as u64,
        pss: private,
        private,
    })
}

/// User plus kernel CPU time of one process, in seconds.
pub fn cpu_seconds(pid: u32) -> io::Result<f64> {
    let process = Handle::open_process(pid)?;
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: four live `FILETIME`s for the call to fill.
    check(unsafe {
        GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user)
    })?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // FILETIME counts 100 ns intervals.
    Ok((ticks(kernel) + ticks(user)) as f64 / 1e7)
}

/// Total and available physical memory, in bytes.
pub fn memory_status() -> io::Result<(u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a live `MEMORYSTATUSEX` with `dwLength` set.
    check(unsafe { GlobalMemoryStatusEx(&mut status) })?;
    Ok((status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_this_process() {
        let me = std::process::id();
        let list = processes().unwrap();
        assert!(list.iter().any(|&(pid, _)| pid == me), "own pid listed");
        // A bare test process can have under 1 MB private: commit 4 MB so the
        // counters have something to see.
        let held = std::hint::black_box(vec![1u8; 4 * 1024 * 1024]);
        let m = sample_process(me).unwrap();
        assert!(
            m.private > 4 * 1024 * 1024 && m.rss > 4 * 1024 * 1024,
            "{m:?}"
        );
        drop(held);
        assert_eq!(m.pss, m.private);
        // Burn a little CPU so the count moves.
        let mut x = 0u64;
        for i in 0..20_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        assert!(std::hint::black_box(x) != 1);
        assert!(cpu_seconds(me).unwrap() > 0.0);
        let (total, available) = memory_status().unwrap();
        assert!(total > 256 * 1024 * 1024 && available <= total);
        assert!(sample_process(u32::MAX - 3).is_err(), "no such process");
    }

    #[test]
    fn tree_includes_a_child() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 3 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        let tree = crate::descendants_of(std::process::id(), &processes().unwrap());
        let found = tree.contains(&child.id());
        child.kill().ok();
        child.wait().ok();
        assert!(found, "child {} in {tree:?}", child.id());
    }
}
