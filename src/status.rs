//! What `vivo status` decides, as data. `build` reads the config, the recorded
//! state and (unless told not to) the restic repositories, and returns a
//! [`StatusReport`]. The command then prints it as text or as JSON; neither
//! rendering decides anything.
//!
//! The JSON shape is a contract with other programs (see
//! `docs/specs/2026-12-13-status-json-and-tray-design.md`): add fields freely,
//! but changing or removing one means bumping [`SCHEMA`].

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use crate::backup_config::BackupConfig;
use crate::config::Secrets;
use crate::repos::{self, RepoTarget, Snapshot};
use crate::running::{self, Run};
use crate::schedule;
use crate::state::{ago, RecoveryState, RemoteState, State, TaskState};

/// Version of the JSON document.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Ok,
    /// Worth reading, but not a failure.
    Note,
    Problem,
}

#[derive(Debug, Serialize)]
pub struct StatusReport {
    pub schema: u32,
    pub vivo_version: &'static str,
    pub generated_at: i64,
    pub max_age_hours: u32,
    /// `false` when the repositories were not opened (`--no-repos`).
    pub repos_checked: bool,
    pub ok: bool,
    pub problems: usize,
    /// The task `vivo` runs when none is named.
    pub default_task: String,
    pub tasks: Vec<TaskReport>,
    pub schedules: Vec<ScheduleReport>,
    /// Runs in progress right now, oldest first.
    pub running: Vec<Run>,
}

#[derive(Debug, Serialize)]
pub struct TaskReport {
    pub name: String,
    /// `None` only when the task's repositories could not be worked out (a
    /// missing password profile, already reported on stderr).
    pub local: Option<LocalReport>,
    pub remotes: Vec<RemoteReport>,
    pub last_run: RunReport,
    pub steps: BTreeMap<String, i64>,
    /// A run is working on this task right now.
    pub running: bool,
    /// The task is paused: it is not scheduled, so nothing about it counts as a problem.
    pub paused: bool,
    /// The scheduled tasks that run this one by calling it, directly or through other groups: what makes it
    /// back up when it has no schedule of its own. Empty when nothing scheduled calls it, or when it is paused.
    pub runs_with: Vec<String>,
    pub problems: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalState {
    /// The newest snapshot is recent enough.
    Fresh,
    /// The newest snapshot is older than `max_age_hours`.
    Stale,
    /// The repository exists but has no snapshot with a usable time.
    Never,
    /// There is no repository yet.
    None,
    /// The repository could not be read.
    Unreadable,
    /// Not looked at (`--no-repos`).
    Unchecked,
}

#[derive(Debug, Serialize)]
pub struct LocalReport {
    pub verdict: Verdict,
    pub state: LocalState,
    pub checked: bool,
    pub latest_snapshot: Option<SnapshotReport>,
    pub error: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotReport {
    pub id: String,
    pub time: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSyncState {
    Synced,
    Failed,
    /// Cut short when its sync window closed; resumes by itself.
    Paused,
    Never,
}

#[derive(Debug, Serialize)]
pub struct RemoteReport {
    pub url: String,
    pub verdict: Verdict,
    pub state: RemoteSyncState,
    pub last_attempt_at: Option<i64>,
    pub last_ok_at: Option<i64>,
    pub error: Option<String>,
    pub recovery: Option<RecoveryReport>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct RecoveryReport {
    /// `current`, `stale` or `missing`.
    pub status: &'static str,
    pub at: Option<i64>,
    pub error: Option<String>,
    pub verdict: Verdict,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct RunReport {
    pub at: Option<i64>,
    pub verdict: Verdict,
    pub error: Option<String>,
    /// Each one is a note.
    pub warnings: Vec<String>,
    /// Set only when the last run was not clean.
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ScheduleReport {
    /// `None` is the default task.
    pub task: Option<String>,
    pub when: Option<String>,
    pub backend: String,
    /// What the scheduler calls it: the launchd label or systemd timer; `None` for cron.
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub max_age_hours: u32,
    pub check_repos: bool,
    pub now: i64,
}

/// What was found out about a task's own repository.
pub enum LocalFacts {
    Unchecked,
    /// No repository yet.
    Missing,
    Unreadable(String),
    /// The newest snapshot, if there is one.
    Latest(Option<Snapshot>),
}

fn judge_age(what: &str, at: Option<i64>, now: i64, max_secs: i64) -> (Verdict, String) {
    match at {
        None => (Verdict::Problem, format!("{what}: never")),
        Some(t) if now - t > max_secs => (Verdict::Problem, format!("{what} {} — older than expected", ago(now - t))),
        Some(t) => (Verdict::Ok, format!("{what} {}", ago(now - t))),
    }
}

fn local_report(facts: LocalFacts, now: i64, max_secs: i64) -> LocalReport {
    let (verdict, state, checked, latest_snapshot, error, message) = match facts {
        LocalFacts::Unchecked => (Verdict::Ok, LocalState::Unchecked, false, None, None, "not checked".to_string()),
        LocalFacts::Missing => (
            Verdict::Problem,
            LocalState::None,
            true,
            None,
            None,
            "no backup has been made yet — run `vivo`".to_string(),
        ),
        LocalFacts::Unreadable(e) => {
            let message = format!("could not read the repository: {e}");
            (Verdict::Problem, LocalState::Unreadable, true, None, Some(e), message)
        }
        LocalFacts::Latest(snapshot) => {
            let time = snapshot.as_ref().and_then(Snapshot::unix_time);
            let (verdict, message) = judge_age("snapshot taken", time, now, max_secs);
            let state = match (verdict, time) {
                (_, None) => LocalState::Never,
                (Verdict::Ok, _) => LocalState::Fresh,
                _ => LocalState::Stale,
            };
            let latest = snapshot.map(|s| SnapshotReport { id: s.short_id, time });
            (verdict, state, true, latest, None, message)
        }
    };
    LocalReport { verdict, state, checked, latest_snapshot, error, message }
}

fn recovery_report(recovery: &RecoveryState, now: i64) -> RecoveryReport {
    match recovery {
        RecoveryState::Current { at, .. } => RecoveryReport {
            status: "current",
            at: Some(*at),
            error: None,
            verdict: Verdict::Ok,
            message: format!("saved {}", ago(now - at)),
        },
        RecoveryState::Stale { at, error, .. } => RecoveryReport {
            status: "stale",
            at: Some(*at),
            error: Some(error.clone()),
            verdict: Verdict::Problem,
            message: format!("not updated since {} — {error}", ago(now - at)),
        },
        RecoveryState::Missing { error } => RecoveryReport {
            status: "missing",
            at: None,
            error: Some(error.clone()),
            verdict: Verdict::Problem,
            message: format!("none — {error}"),
        },
    }
}

fn remote_report(url: &str, recorded: Option<&RemoteState>, now: i64, max_secs: i64) -> RemoteReport {
    let Some(r) = recorded else {
        return RemoteReport {
            url: url.to_string(),
            verdict: Verdict::Problem,
            state: RemoteSyncState::Never,
            last_attempt_at: None,
            last_ok_at: None,
            error: None,
            recovery: None,
            message: "never synced (or not since status tracking began)".to_string(),
        };
    };
    let (state, verdict, message) = match &r.error {
        // Paused at the end of its sync window: it resumes by itself, so only
        // an old last good sync is a problem.
        Some(_) if r.interrupted => {
            let (verdict, message) = judge_age("last complete sync", r.last_ok, now, max_secs);
            (RemoteSyncState::Paused, verdict, message)
        }
        Some(e) => (
            RemoteSyncState::Failed,
            Verdict::Problem,
            format!(
                "last sync FAILED {}: {e} (last good: {})",
                ago(now - r.at),
                r.last_ok.map_or("never".to_string(), |t| ago(now - t)),
            ),
        ),
        None => {
            let (verdict, message) = judge_age("synced", r.last_ok, now, max_secs);
            (RemoteSyncState::Synced, verdict, message)
        }
    };
    RemoteReport {
        url: url.to_string(),
        verdict,
        state,
        last_attempt_at: Some(r.at),
        last_ok_at: r.last_ok,
        error: r.error.clone(),
        recovery: r.recovery.as_ref().map(|c| recovery_report(c, now)),
        message,
    }
}

fn run_report(recorded: Option<&TaskState>, now: i64) -> RunReport {
    let Some(t) = recorded else {
        return RunReport { at: None, verdict: Verdict::Ok, error: None, warnings: Vec::new(), message: None };
    };
    RunReport {
        at: Some(t.last_run),
        verdict: if t.error.is_some() { Verdict::Problem } else { Verdict::Ok },
        error: t.error.clone(),
        warnings: t.warnings.clone(),
        message: t.error.as_ref().map(|e| format!("{} — {e}", ago(now - t.last_run))),
    }
}

/// One task's report from what was found out about it. Pure: no files, no restic.
pub fn task_report(
    name: &str,
    local: Option<LocalFacts>,
    remote_urls: &[String],
    recorded: Option<&TaskState>,
    sync_every: i64,
    opts: &Options,
) -> TaskReport {
    let max_secs = i64::from(opts.max_age_hours) * 3600;
    // A remote that only syncs weekly is not stale after two days.
    let remote_max_secs = max_secs + sync_every;

    let local = local.map(|facts| local_report(facts, opts.now, max_secs));
    let remotes: Vec<RemoteReport> = remote_urls
        .iter()
        .map(|url| remote_report(url, recorded.and_then(|t| t.remotes.get(url)), opts.now, remote_max_secs))
        .collect();
    let last_run = run_report(recorded, opts.now);

    let bad = |v: Verdict| usize::from(v == Verdict::Problem);
    let problems = local.as_ref().map_or(0, |l| bad(l.verdict))
        + remotes.iter().map(|r| bad(r.verdict) + r.recovery.as_ref().map_or(0, |c| bad(c.verdict))).sum::<usize>()
        + bad(last_run.verdict);

    TaskReport {
        name: name.to_string(),
        local,
        remotes,
        last_run,
        steps: recorded.map(|t| t.steps.clone()).unwrap_or_default(),
        running: false,
        paused: false,
        runs_with: Vec::new(),
        problems,
    }
}

/// The tasks in `runners` (the ones something schedules) that run `target` by calling it, directly or through
/// other groups. A paused task is skipped by a group, so it is run by none, and a paused group passes nothing on.
/// Circular calls are followed once.
pub fn runs_with(config: &BackupConfig, runners: &[String], target: &str) -> Vec<String> {
    let find = |name: &str| config.tasks.iter().find(|t| t.name == name);
    if find(target).is_some_and(|t| t.paused()) {
        return Vec::new();
    }
    let calls_target = |start: &str| {
        let mut seen = HashSet::new();
        let mut pending = vec![start.to_string()];
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let Some(task) = find(&name) else { continue };
            for call in task.call_names() {
                if call == target {
                    return true;
                }
                if find(call).is_some_and(|t| !t.paused()) {
                    pending.push(call.clone());
                }
            }
        }
        false
    };
    runners.iter().filter(|r| r.as_str() != target && calls_target(r)).cloned().collect()
}

/// A paused task is not expected to back up, so its old snapshots and failures are notes, not problems.
pub fn pause(report: &mut TaskReport) {
    let soften = |v: &mut Verdict| {
        if *v == Verdict::Problem {
            *v = Verdict::Note;
        }
    };
    if let Some(local) = report.local.as_mut() {
        soften(&mut local.verdict);
    }
    for remote in &mut report.remotes {
        soften(&mut remote.verdict);
        if let Some(recovery) = remote.recovery.as_mut() {
            soften(&mut recovery.verdict);
        }
    }
    soften(&mut report.last_run.verdict);
    report.paused = true;
    report.problems = 0;
}

/// The whole report. Errors are the reasons no report could be made.
pub fn build(config: &BackupConfig, secrets: &Secrets, state: &State, opts: &Options) -> Result<StatusReport, String> {
    let tasks = repos::backup_tasks(config, None)?;
    if tasks.is_empty() {
        return Err("no tasks with a backup are configured — run `vivo task add`".to_string());
    }

    // Reading each local repository is independent, so do them all at once.
    let targets: Vec<RepoTarget> = tasks.iter().flat_map(|t| repos::targets_for(t, secrets)).collect();
    let mut latest = if opts.check_repos {
        let local: Vec<RepoTarget> = targets.iter().filter(|t| t.is_local).cloned().collect();
        repos::list_all(&local, true).into_iter()
    } else {
        Vec::new().into_iter()
    };

    let running = running::active();
    let installed = schedule::installed_all();
    // What a schedule runs: its own task, or the default task for the unnamed one.
    let mut runners: Vec<String> = installed.iter().map(|u| u.task.clone().unwrap_or_else(|| config.default_task.clone())).collect();
    runners.sort();
    runners.dedup();
    let mut reports = Vec::new();
    for task in tasks {
        let mine: Vec<&RepoTarget> = targets.iter().filter(|t| t.task == task.name).collect();
        let local = mine.iter().find(|t| t.is_local).map(|_| match (opts.check_repos, latest.next()) {
            (false, _) => LocalFacts::Unchecked,
            (true, Some(Some(Ok(mut snapshots)))) => LocalFacts::Latest(snapshots.pop()),
            (true, Some(Some(Err(e)))) => LocalFacts::Unreadable(e),
            (true, _) => LocalFacts::Missing,
        });
        let urls: Vec<String> = mine.iter().filter(|t| !t.is_local).map(|t| t.config_url.clone()).collect();
        let sync_every = task
            .backup()
            .and_then(|b| b.steps().policy(&crate::step::Step::Sync))
            .and_then(|p| p.every_secs())
            .unwrap_or(0);
        let mut report = task_report(&task.name, local, &urls, state.tasks.get(&task.name), sync_every, opts);
        report.running = running.iter().any(|r| r.current == task.name);
        report.runs_with = runs_with(config, &runners, &task.name);
        if task.paused() {
            pause(&mut report);
        }
        reports.push(report);
    }

    let schedules = installed
        .iter()
        .map(|u| ScheduleReport {
            task: u.task.clone(),
            when: u.when.map(|w| w.to_string()),
            backend: u.backend.name().to_string(),
            unit: schedule::unit_of(u),
        })
        .collect();

    let problems = reports.iter().map(|t| t.problems).sum();
    Ok(StatusReport {
        schema: SCHEMA,
        vivo_version: env!("CARGO_PKG_VERSION"),
        generated_at: opts.now,
        max_age_hours: opts.max_age_hours,
        repos_checked: opts.check_repos,
        ok: problems == 0,
        problems,
        default_task: config.default_task.clone(),
        tasks: reports,
        schedules,
        running,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const HOUR: i64 = 3600;

    fn opts() -> Options {
        Options { max_age_hours: 48, check_repos: true, now: NOW }
    }

    fn snapshot(age_hours: i64) -> Snapshot {
        let time = chrono::DateTime::from_timestamp(NOW - age_hours * HOUR, 0).unwrap().to_rfc3339();
        Snapshot { short_id: "abc12345".to_string(), time, paths: Vec::new() }
    }

    fn remote(at: i64, error: Option<&str>, last_ok: Option<i64>) -> RemoteState {
        RemoteState { at, error: error.map(str::to_string), interrupted: false, last_ok, recovery: None }
    }

    fn recorded(url: &str, r: RemoteState) -> TaskState {
        let mut t = TaskState { last_run: NOW - HOUR, ..TaskState::default() };
        t.remotes.insert(url.to_string(), r);
        t
    }

    fn one_remote(r: Option<RemoteState>, sync_every: i64) -> RemoteReport {
        let url = "b2:bucket:path";
        let t = r.map(|r| recorded(url, r));
        let mut report = task_report("t", None, &[url.to_string()], t.as_ref(), sync_every, &opts());
        report.remotes.remove(0)
    }

    fn config_of(kdl: &str) -> BackupConfig {
        BackupConfig::parse("t", kdl).unwrap()
    }

    const GROUPED: &str = r#"
        default-task "backup"
        tasks {
            task "a" { backup { repo "/r/a"; directory "/d/a" } }
            task "b" { backup { repo "/r/b"; directory "/d/b" } }
            task "c" { schedule "daily 02:00"; backup { repo "/r/c"; directory "/d/c" } }
            task "inner" { calls "b" }
            task "backup" { calls "a"; calls "inner" }
        }
    "#;

    fn runners(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_task_runs_with_the_scheduled_group_that_calls_it_directly_or_through_another() {
        let config = config_of(GROUPED);
        let scheduled = runners(&["backup", "c"]);
        assert_eq!(runs_with(&config, &scheduled, "a"), ["backup"]);
        assert_eq!(runs_with(&config, &scheduled, "b"), ["backup"], "through `inner`");
        // A task with only its own schedule, and the group itself, run with nothing else.
        assert!(runs_with(&config, &scheduled, "c").is_empty());
        assert!(runs_with(&config, &scheduled, "backup").is_empty());
    }

    #[test]
    fn a_group_that_nothing_schedules_runs_nothing() {
        let config = config_of(GROUPED);
        assert!(runs_with(&config, &runners(&["c"]), "a").is_empty());
        assert!(runs_with(&config, &[], "a").is_empty());
    }

    #[test]
    fn a_paused_task_is_skipped_by_its_group_and_a_paused_group_passes_nothing_on() {
        let paused_task = GROUPED.replace(r#"task "a" {"#, r#"task "a" { paused #true;"#);
        assert!(runs_with(&config_of(&paused_task), &runners(&["backup"]), "a").is_empty());
        let paused_group = GROUPED.replace(r#"task "inner" {"#, r#"task "inner" { paused #true;"#);
        let config = config_of(&paused_group);
        assert!(runs_with(&config, &runners(&["backup"]), "b").is_empty(), "inner is skipped, so b is never reached");
        assert_eq!(runs_with(&config, &runners(&["backup"]), "a"), ["backup"]);
    }

    #[test]
    fn calls_that_go_round_in_a_circle_end() {
        let config = config_of(
            r#"default-task "x"
            tasks {
                task "x" { calls "y" }
                task "y" { calls "x"; calls "t" }
                task "t" { backup { repo "/r/t"; directory "/d/t" } }
            }"#,
        );
        assert_eq!(runs_with(&config, &runners(&["x"]), "t"), ["x"]);
        assert!(runs_with(&config, &runners(&["x"]), "missing").is_empty());
    }

    #[test]
    fn a_paused_task_has_notes_instead_of_problems() {
        let mut report = task_report("t", Some(LocalFacts::Latest(Some(snapshot(72)))), &[], None, 0, &opts());
        assert_eq!(report.problems, 1);
        pause(&mut report);
        assert!(report.paused);
        assert_eq!(report.problems, 0);
        assert_eq!(report.local.unwrap().verdict, Verdict::Note);
    }

    #[test]
    fn local_fresh_stale_never_and_missing() {
        let fresh = task_report("t", Some(LocalFacts::Latest(Some(snapshot(3)))), &[], None, 0, &opts());
        let local = fresh.local.unwrap();
        assert_eq!((local.verdict, local.state), (Verdict::Ok, LocalState::Fresh));
        assert_eq!(local.message, "snapshot taken 3 hours ago");
        assert_eq!(local.latest_snapshot.unwrap().time, Some(NOW - 3 * HOUR));

        let stale = task_report("t", Some(LocalFacts::Latest(Some(snapshot(72)))), &[], None, 0, &opts());
        let local = stale.local.unwrap();
        assert_eq!((local.verdict, local.state), (Verdict::Problem, LocalState::Stale));
        assert_eq!(local.message, "snapshot taken 3 days ago — older than expected");

        let never = task_report("t", Some(LocalFacts::Latest(None)), &[], None, 0, &opts()).local.unwrap();
        assert_eq!((never.verdict, never.state), (Verdict::Problem, LocalState::Never));
        assert_eq!(never.message, "snapshot taken: never");

        let missing = task_report("t", Some(LocalFacts::Missing), &[], None, 0, &opts()).local.unwrap();
        assert_eq!((missing.verdict, missing.state), (Verdict::Problem, LocalState::None));
        assert_eq!(missing.message, "no backup has been made yet — run `vivo`");

        let broken = task_report("t", Some(LocalFacts::Unreadable("wrong password".into())), &[], None, 0, &opts());
        let local = broken.local.unwrap();
        assert_eq!(local.state, LocalState::Unreadable);
        assert_eq!(local.error.as_deref(), Some("wrong password"));
    }

    #[test]
    fn unchecked_local_is_not_a_problem() {
        let report = task_report("t", Some(LocalFacts::Unchecked), &[], None, 0, &opts());
        let local = report.local.unwrap();
        assert_eq!((local.verdict, local.state, local.checked), (Verdict::Ok, LocalState::Unchecked, false));
        assert!(local.latest_snapshot.is_none());
        assert_eq!(report.problems, 0);
    }

    #[test]
    fn remote_never_synced() {
        let r = one_remote(None, 0);
        assert_eq!((r.verdict, r.state), (Verdict::Problem, RemoteSyncState::Never));
        assert_eq!(r.last_attempt_at, None);
        assert_eq!(r.message, "never synced (or not since status tracking began)");
    }

    #[test]
    fn remote_synced_and_too_old() {
        let r = one_remote(Some(remote(NOW - HOUR, None, Some(NOW - HOUR))), 0);
        assert_eq!((r.verdict, r.state), (Verdict::Ok, RemoteSyncState::Synced));
        assert_eq!(r.message, "synced 1 hour ago");

        let r = one_remote(Some(remote(NOW - 60 * HOUR, None, Some(NOW - 60 * HOUR))), 0);
        assert_eq!((r.verdict, r.state), (Verdict::Problem, RemoteSyncState::Synced));
        assert_eq!(r.message, "synced 2 days ago — older than expected");

        // A weekly sync is not old after 60 hours.
        let r = one_remote(Some(remote(NOW - 60 * HOUR, None, Some(NOW - 60 * HOUR))), 7 * 24 * HOUR);
        assert_eq!(r.verdict, Verdict::Ok);
    }

    #[test]
    fn remote_failed_keeps_the_error_and_last_good_time() {
        let r = one_remote(Some(remote(NOW - 2 * HOUR, Some("boom"), Some(NOW - 30 * HOUR))), 0);
        assert_eq!((r.verdict, r.state), (Verdict::Problem, RemoteSyncState::Failed));
        assert_eq!(r.error.as_deref(), Some("boom"));
        assert_eq!((r.last_attempt_at, r.last_ok_at), (Some(NOW - 2 * HOUR), Some(NOW - 30 * HOUR)));
        assert_eq!(r.message, "last sync FAILED 2 hours ago: boom (last good: 1 day ago)");

        let never_ok = one_remote(Some(remote(NOW - HOUR, Some("boom"), None)), 0);
        assert!(never_ok.message.ends_with("(last good: never)"));
    }

    #[test]
    fn remote_paused_is_judged_by_its_last_complete_sync() {
        let mut paused = remote(NOW - HOUR, Some("the sync window closed"), Some(NOW - 5 * HOUR));
        paused.interrupted = true;
        let r = one_remote(Some(paused.clone()), 0);
        assert_eq!((r.verdict, r.state), (Verdict::Ok, RemoteSyncState::Paused));
        assert_eq!(r.message, "last complete sync 5 hours ago");

        paused.last_ok = Some(NOW - 100 * HOUR);
        let r = one_remote(Some(paused), 0);
        assert_eq!((r.verdict, r.state), (Verdict::Problem, RemoteSyncState::Paused));
    }

    #[test]
    fn recovery_copy_states() {
        let mut r = remote(NOW, None, Some(NOW));
        r.recovery = Some(RecoveryState::Current { hash: "h".into(), at: NOW - 6 * 24 * HOUR });
        let c = one_remote(Some(r.clone()), 0).recovery.unwrap();
        assert_eq!((c.status, c.verdict, c.message.as_str()), ("current", Verdict::Ok, "saved 6 days ago"));

        r.recovery = Some(RecoveryState::Stale { hash: "h".into(), at: NOW - 2 * HOUR, error: "denied".into() });
        let c = one_remote(Some(r.clone()), 0).recovery.unwrap();
        assert_eq!((c.status, c.verdict), ("stale", Verdict::Problem));
        assert_eq!(c.message, "not updated since 2 hours ago — denied");

        r.recovery = Some(RecoveryState::Missing { error: "no age key".into() });
        let c = one_remote(Some(r), 0).recovery.unwrap();
        assert_eq!((c.status, c.at, c.message.as_str()), ("missing", None, "none — no age key"));
    }

    #[test]
    fn last_run_error_and_warnings() {
        let mut t = TaskState { last_run: NOW - 6 * HOUR, error: Some("1 remote sync(s) failed".into()), ..TaskState::default() };
        t.warnings = vec!["3 files could not be read".into()];
        let report = task_report("t", None, &[], Some(&t), 0, &opts());
        assert_eq!(report.last_run.verdict, Verdict::Problem);
        assert_eq!(report.last_run.message.as_deref(), Some("6 hours ago — 1 remote sync(s) failed"));
        assert_eq!(report.last_run.warnings, ["3 files could not be read"]);
        assert_eq!(report.problems, 1, "a warning is a note, not a problem");

        let none = task_report("t", None, &[], None, 0, &opts());
        assert_eq!((none.last_run.at, none.last_run.verdict, none.last_run.message), (None, Verdict::Ok, None));
    }

    #[test]
    fn problems_are_counted_the_way_the_text_summary_counted_them() {
        // local stale + remote failed + recovery stale + last run error = 4
        let url = "b2:b:p".to_string();
        let mut r = remote(NOW - HOUR, Some("boom"), Some(NOW - 2 * HOUR));
        r.recovery = Some(RecoveryState::Stale { hash: "h".into(), at: NOW - HOUR, error: "e".into() });
        let mut t = recorded(&url, r);
        t.error = Some("1 remote sync(s) failed".into());
        let report = task_report("t", Some(LocalFacts::Latest(Some(snapshot(100)))), &[url], Some(&t), 0, &opts());
        assert_eq!(report.problems, 4);
    }

    #[test]
    fn json_has_every_key_even_when_unknown() {
        let url = "b2:b:p".to_string();
        let report = task_report("t", Some(LocalFacts::Unchecked), &[url], None, 0, &opts());
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "name": "t",
                "local": {
                    "verdict": "ok", "state": "unchecked", "checked": false,
                    "latest_snapshot": null, "error": null, "message": "not checked"
                },
                "remotes": [{
                    "url": "b2:b:p", "verdict": "problem", "state": "never",
                    "last_attempt_at": null, "last_ok_at": null, "error": null, "recovery": null,
                    "message": "never synced (or not since status tracking began)"
                }],
                "last_run": { "at": null, "verdict": "ok", "error": null, "warnings": [], "message": null },
                "steps": {},
                "running": false,
                "paused": false,
                "runs_with": [],
                "problems": 1
            })
        );
    }

    #[test]
    fn schedule_report_serializes_a_missing_task_as_null() {
        let s = ScheduleReport {
            task: None,
            when: Some("daily 03:00".into()),
            backend: "launchd".into(),
            unit: Some("dev.vivo.backup".into()),
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({ "task": null, "when": "daily 03:00", "backend": "launchd", "unit": "dev.vivo.backup" })
        );
    }
}
