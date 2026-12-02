//! Is the POS program running on this PC? Looked for by process name, because a closed till session must not
//! be changed under a cashier who is still selling (the POS only learns of a close through its own window).
//!
//! The Windows build is `MerchantPOS.exe`. On Linux the same name shows up when the Windows build runs under
//! Wine, and a native build may be `MerchantPOS`. More names can be given with `--pos-process`.
//! The matching code is plain text parsing so it is tested without needing the real thing running.

use crate::error::Result;
use std::path::Path;

pub const POS_PROCESS_NAMES: [&str; 2] = ["MerchantPOS.exe", "MerchantPOS"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProc {
    pub pid: u32,
    pub name: String,
}

pub fn describe(procs: &[RunningProc]) -> String {
    procs.iter().map(|p| format!("{} pid {}", p.name, p.pid)).collect::<Vec<_>>().join(", ")
}

fn names_with(extra: &[String]) -> Vec<String> {
    POS_PROCESS_NAMES.iter().map(|s| s.to_string()).chain(extra.iter().cloned()).collect()
}

fn basename(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

fn matches(candidate: &str, names: &[String]) -> Option<String> {
    let b = basename(candidate.trim());
    names.iter().find(|n| n.eq_ignore_ascii_case(b)).cloned()
}

/// Read a `/proc`-style folder: each numbered folder has `comm` (the program name, cut at 15 letters, which
/// is exactly enough for "MerchantPOS.exe") and `cmdline` (arguments separated by NUL; under Wine it holds the
/// Windows path). `skip_pid` is this program, so it never finds itself.
pub fn scan_proc_dir(root: &Path, extra: &[String], skip_pid: u32) -> Vec<RunningProc> {
    let names = names_with(extra);
    let mut found = vec![];
    let Ok(rd) = std::fs::read_dir(root) else { return found };
    for entry in rd.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == skip_pid {
            continue;
        }
        let dir = entry.path();
        let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default();
        let hit = matches(&comm, &names).or_else(|| {
            let raw = std::fs::read(dir.join("cmdline")).unwrap_or_default();
            // only the program itself (the first argument), not a file passed to some other program
            let first = raw.split(|b| *b == 0).next().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
            matches(&first, &names)
        });
        if let Some(name) = hit {
            found.push(RunningProc { pid, name });
        }
    }
    found.sort_by_key(|p| p.pid);
    found
}

/// Output of `tasklist /FO CSV /NH`: `"MerchantPOS.exe","12345","Console","1","98,304 K"`. When nothing matches,
/// tasklist prints an INFO line (in the PC's language), which has no quoted first column and is skipped.
pub fn parse_tasklist_csv(out: &str, extra: &[String]) -> Vec<RunningProc> {
    let names = names_with(extra);
    let mut found = vec![];
    for line in out.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let mut cols = line.trim_matches('"').split("\",\"");
        let (Some(name), Some(pid)) = (cols.next(), cols.next()) else { continue };
        if let (Some(n), Ok(pid)) = (matches(name, &names), pid.trim().parse::<u32>()) {
            found.push(RunningProc { pid, name: n });
        }
    }
    found
}

/// Output of `ps -A -o pid=,comm=` (macOS and other Unix).
pub fn parse_ps(out: &str, extra: &[String], skip_pid: u32) -> Vec<RunningProc> {
    let names = names_with(extra);
    let mut found = vec![];
    for line in out.lines() {
        let line = line.trim();
        let Some((pid, comm)) = line.split_once(char::is_whitespace) else { continue };
        if let (Ok(pid), Some(n)) = (pid.parse::<u32>(), matches(comm, &names)) {
            if pid != skip_pid {
                found.push(RunningProc { pid, name: n });
            }
        }
    }
    found
}

/// The POS processes running on this PC right now.
pub fn find_pos(extra: &[String]) -> Result<Vec<RunningProc>> {
    let me = std::process::id();
    #[cfg(target_os = "linux")]
    {
        Ok(scan_proc_dir(Path::new("/proc"), extra, me))
    }
    #[cfg(windows)]
    {
        let _ = me;
        let mut all = vec![];
        for name in names_with(extra) {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("IMAGENAME eq {name}"), "/FO", "CSV", "/NH"])
                .output()?;
            all.extend(parse_tasklist_csv(&String::from_utf8_lossy(&out.stdout), extra));
        }
        all.sort_by_key(|p| p.pid);
        all.dedup();
        Ok(all)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let out = std::process::Command::new("ps").args(["-A", "-o", "pid=,comm="]).output()?;
        Ok(parse_ps(&String::from_utf8_lossy(&out.stdout), extra, me))
    }
}
