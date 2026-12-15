//! `vivo status`: is the backup actually working?
//!
//! The decisions are made in `vivo::status`; this prints them as text, or as
//! JSON with `--json`.

use clap::ArgMatches;
use colored::Colorize;
use vivo::repos;
use vivo::state::{ago, now, State};
use vivo::status::{self, LocalState, Options, RemoteSyncState, StatusReport, TaskReport, Verdict};

use crate::util::{exit_with_json, CmdResult};

const OK: &str = "✓";
const WARN: &str = "!";

fn row(verdict: Verdict, label: &str, detail: &str) {
    match verdict {
        Verdict::Ok => println!("  {} {:<28} {detail}", OK.green(), label),
        // Worth reading but not a failure.
        Verdict::Note => println!("  {} {:<28} {}", WARN.yellow().bold(), label, detail.yellow()),
        Verdict::Problem => println!("  {} {:<28} {}", WARN.red().bold(), label, detail.red()),
    }
}

fn print_task(task: &TaskReport, report: &StatusReport) {
    let now = report.generated_at;
    println!("\n{}", task.name.bold());
    if let Some(run) = report.running.iter().find(|r| r.current == task.name) {
        row(Verdict::Note, "running now", &format!("started {}", ago(now - run.started_at)));
    }

    if let Some(local) = &task.local {
        let label = if local.state == LocalState::None { "backup" } else { "latest backup" };
        let verdict = if local.state == LocalState::Unchecked { Verdict::Note } else { local.verdict };
        row(verdict, label, &local.message);
    }
    for remote in &task.remotes {
        if remote.state == RemoteSyncState::Paused {
            let at = remote.last_attempt_at.unwrap_or(now);
            println!("  {} paused {} when its sync window closed; resumes next run", "·".dimmed(), ago(now - at));
        }
        row(remote.verdict, &remote.url, &remote.message);
        if let Some(recovery) = &remote.recovery {
            row(recovery.verdict, "  recovery copy", &recovery.message);
        }
    }
    if let Some(message) = &task.last_run.message {
        row(task.last_run.verdict, "last run", message);
    }
    for warning in &task.last_run.warnings {
        row(Verdict::Note, "last run warning", warning);
    }
}

fn print_text(report: &StatusReport) -> CmdResult {
    for task in &report.tasks {
        print_task(task, report);
    }

    println!();
    if report.schedules.is_empty() {
        println!("{} Not scheduled — run `vivo schedule add` so backups happen on their own.", WARN.yellow());
    } else {
        let list: Vec<String> = report
            .schedules
            .iter()
            .map(|u| {
                let task = u.task.as_deref().unwrap_or("default task");
                match &u.when {
                    Some(when) => format!("{task} ({when})"),
                    None => task.to_string(),
                }
            })
            .collect();
        println!("{} Scheduled via {}: {}.", OK.green(), report.schedules[0].backend, list.join(", "));
    }

    println!(
        "\nKeep your age key ({}) and restic password somewhere other than this computer: with them and your remote, `vivo recover` rebuilds everything else.",
        vivo::age_keys_path()
    );

    if report.problems == 0 {
        println!("\nAll good.");
        Ok(())
    } else {
        Err(format!("{} problem(s) found — see above (`vivo doctor` checks the setup itself)", report.problems).into())
    }
}

pub fn cmd_status(config_path: &str, secrets_path: &str, args: &ArgMatches) -> CmdResult {
    let json = args.get_flag("json");
    let opts = Options {
        max_age_hours: *args.get_one::<u32>("max-age").unwrap_or(&48),
        check_repos: !args.get_flag("no-repos"),
        now: now(),
    };

    let built = repos::load(config_path, secrets_path)
        .and_then(|(config, secrets)| status::build(&config, &secrets, &State::load(), &opts));
    match (built, json) {
        (Ok(report), true) => exit_with_json(&report, i32::from(!report.ok)),
        (Ok(report), false) => print_text(&report),
        (Err(fatal), true) => exit_with_json(&serde_json::json!({ "schema": status::SCHEMA, "fatal": fatal }), 2),
        (Err(fatal), false) => Err(fatal.into()),
    }
}
