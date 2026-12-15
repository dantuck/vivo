//! Which vivo runs are in progress right now, so `vivo status` (and a tray
//! app built on it) can say "backing up" and not offer a second run.
//!
//! Each real run writes `<pid>.json` into `running/` under the state directory
//! and removes it when it ends. A run that was killed leaves its file behind;
//! [`active`] drops (and deletes) files whose process is gone or is no longer
//! a vivo, so a crash never leaves vivo looking busy. Nothing here stops two
//! runs from overlapping, and failing to write a file never fails a backup.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::{fs, process};

use serde::{Deserialize, Serialize};

use crate::state::{now, state_dir};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub pid: u32,
    /// The task the run was started for (a group task such as `backup`).
    pub task: String,
    /// The task being worked on at the moment; differs from `task` when a group runs its parts.
    pub current: String,
    /// Unix seconds.
    pub started_at: i64,
}

/// This process's own run, if it has started one.
static MINE: Mutex<Option<Run>> = Mutex::new(None);

fn dir() -> PathBuf {
    state_dir().join("running")
}

fn file(pid: u32) -> PathBuf {
    dir().join(format!("{pid}.json"))
}

fn write(run: &Run) {
    let result = (|| -> std::io::Result<()> {
        fs::create_dir_all(dir())?;
        let tmp = file(run.pid).with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string(run).map_err(std::io::Error::other)?)?;
        fs::rename(tmp, file(run.pid))
    })();
    if let Err(e) = result {
        log::warn!("could not record that a run is in progress: {e}");
    }
}

/// Ends the run it stands for when dropped.
pub struct Guard {
    pid: u32,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(mut mine) = MINE.lock() {
            *mine = None;
        }
        let _ = fs::remove_file(file(self.pid));
    }
}

/// Records that this process is running `task`. Keep the guard for as long as it runs.
pub fn start(task: &str) -> Guard {
    let run = Run { pid: process::id(), task: task.to_string(), current: task.to_string(), started_at: now() };
    write(&run);
    if let Ok(mut mine) = MINE.lock() {
        *mine = Some(run);
    }
    Guard { pid: process::id() }
}

/// Notes which task a run has moved on to. Does nothing outside a run.
pub fn set_current(task: &str) {
    let Ok(mut mine) = MINE.lock() else { return };
    if let Some(run) = mine.as_mut() {
        if run.current != task {
            run.current = task.to_string();
            write(run);
        }
    }
}

/// Whether `pid` is a running vivo (a reused pid belongs to something else).
fn is_vivo(pid: u32) -> bool {
    if pid == process::id() {
        return true;
    }
    Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim().ends_with("vivo"))
        .unwrap_or(false)
}

/// The runs in progress, oldest first. Stale files are removed.
pub fn active() -> Vec<Run> {
    let Ok(entries) = fs::read_dir(dir()) else { return Vec::new() };
    let mut runs: Vec<Run> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let run: Option<Run> = fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str(&t).ok());
            match run {
                Some(run) if is_vivo(run.pid) => Some(run),
                _ => {
                    let _ = fs::remove_file(e.path());
                    None
                }
            }
        })
        .collect();
    runs.sort_by_key(|r| (r.started_at, r.pid));
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    // The environment is process-wide, so one test covers the whole life of a run.
    #[test]
    fn a_run_is_listed_while_it_lasts_and_stale_files_are_dropped() {
        let state = tempfile::tempdir().unwrap();
        std::env::set_var("VIVO_STATE_DIR", state.path());

        assert!(active().is_empty());

        let guard = start("backup");
        set_current("filecabinet");
        let runs = active();
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].pid, runs[0].task.as_str(), runs[0].current.as_str()), (process::id(), "backup", "filecabinet"));

        // A leftover from a run that was killed: its process is gone.
        let dead = Run { pid: 999_999_999, task: "photos".into(), current: "photos".into(), started_at: 1 };
        write(&dead);
        assert_eq!(active().len(), 1, "a dead run is not listed");
        assert!(!file(dead.pid).exists(), "and its file is removed");

        // Garbage in the directory is cleaned up too.
        fs::write(dir().join("junk.json"), "not json").unwrap();
        assert_eq!(active().len(), 1);
        assert!(!dir().join("junk.json").exists());

        drop(guard);
        assert!(active().is_empty());
        set_current("anything"); // outside a run: nothing happens
        assert!(active().is_empty());
    }
}
