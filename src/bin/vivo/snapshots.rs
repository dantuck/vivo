//! `vivo snapshots`: what is in each backup repository.

use std::process::Stdio;

use clap::ArgMatches;
use serde_json::Value;
use vivo::repos::{self, RepoTarget, Snapshot};
use vivo::state::{ago, now};

use crate::util::{exit_with_json, CmdResult};

/// Prints one repository's snapshots as a table, newest last.
fn print_snapshots(snapshots: &[Snapshot]) {
    println!("  {:<10} {:<17} {:<14} PATHS", "ID", "DATE", "AGE");
    let now = now();
    for s in snapshots {
        let age = s.unix_time().map_or_else(String::new, |t| ago(now - t));
        println!("  {:<10} {:<17} {:<14} {}", s.short_id, s.local_time(), age, s.paths.join(", "));
    }
}

/// Prints one repository's result; false if it could not be read.
fn show(target: &RepoTarget, snapshots: Option<Result<Vec<Snapshot>, String>>) -> bool {
    println!("\n{}", target.label());
    match snapshots {
        None => println!("  (no backups yet — run `vivo` to make the first one)"),
        Some(Ok(s)) if s.is_empty() => println!("  (no snapshots)"),
        Some(Ok(s)) => print_snapshots(&s),
        Some(Err(e)) => {
            eprintln!("  error: {e}");
            return false;
        }
    }
    true
}

/// One repository as the JSON document reports it.
fn repo_json(target: &RepoTarget, snapshots: &Option<Result<Vec<Snapshot>, String>>) -> serde_json::Value {
    let (state, error, list) = match snapshots {
        None => ("none", None, Vec::new()),
        Some(Err(e)) => ("unreadable", Some(e.clone()), Vec::new()),
        Some(Ok(list)) => ("ok", None, list.iter().collect()),
    };
    serde_json::json!({
        "task": target.task,
        "remote": !target.is_local,
        "url": target.config_url,
        "label": target.label(),
        "state": state,
        "error": error,
        "snapshots": list.iter().map(|s| serde_json::json!({
            "id": s.short_id,
            "time": s.unix_time(),
            "paths": s.paths,
        })).collect::<Vec<_>>(),
    })
}

/// The most entries of one folder that `--list` returns; a bigger folder says it was cut short.
const MAX_ENTRIES: usize = 2000;

/// A snapshot name restic accepts, and nothing that could be read as an option.
fn valid_snapshot_id(id: &str) -> bool {
    id == "latest" || (id.len() >= 4 && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The entries of one folder from `restic ls --json`: its lines are the snapshot, then one node per file, with the
/// folder itself first. Returns `(entries, truncated)`, folders before files, each by name.
fn parse_listing(output: &[u8], dir: &str) -> (Vec<Value>, bool) {
    let mut entries: Vec<(bool, String, Value)> = Vec::new();
    for line in String::from_utf8_lossy(output).lines() {
        let Ok(node) = serde_json::from_str::<Value>(line) else { continue };
        let (Some(name), Some(kind), Some(path)) = (
            node.get("name").and_then(Value::as_str),
            node.get("type").and_then(Value::as_str),
            node.get("path").and_then(Value::as_str),
        ) else {
            continue;
        };
        if path.trim_end_matches('/') == dir.trim_end_matches('/') {
            continue;
        }
        entries.push((
            kind != "dir",
            name.to_lowercase(),
            serde_json::json!({
                "name": name,
                "path": path,
                "kind": kind,
                "size": node.get("size"),
                "mtime": node.get("mtime").and_then(Value::as_str).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.timestamp()),
            }),
        ));
    }
    entries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let truncated = entries.len() > MAX_ENTRIES;
    (entries.into_iter().take(MAX_ENTRIES).map(|e| e.2).collect(), truncated)
}

/// The one repository `--list` and `--size` read: the task's local one, or `--from`.
fn source_for(config_path: &str, secrets_path: &str, args: &ArgMatches) -> Result<RepoTarget, String> {
    let (config, secrets) = repos::load(config_path, secrets_path)?;
    let tasks = repos::backup_tasks(&config, args.get_one::<String>("task").map(String::as_str))?;
    let [task] = tasks.as_slice() else {
        return Err("say which task: vivo snapshots <TASK> --list <ID>".to_string());
    };
    let source = repos::find_source(&repos::targets_for(task, &secrets), args.get_one::<String>("from").map(String::as_str))?;
    if source.exists() {
        Ok(source)
    } else {
        Err(format!("{} has no backups yet", source.restic_url))
    }
}

/// Runs `restic <args>` on `source`, giving its stdout or restic's last complaint.
fn restic_output(source: &RepoTarget, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = source.restic().args(args).stdin(Stdio::null()).output().map_err(|e| format!("could not run restic: {e}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().lines().last().unwrap_or("restic failed").to_string())
}

/// What `restic stats --mode restore-size --json` reports.
fn parse_size(output: &[u8]) -> Result<(u64, u64), String> {
    let stats: Value = serde_json::from_slice(output).map_err(|e| format!("unexpected restic output: {e}"))?;
    let bytes = stats.get("total_size").and_then(Value::as_u64).ok_or("restic gave no size")?;
    Ok((bytes, stats.get("total_file_count").and_then(Value::as_u64).unwrap_or(0)))
}

/// `vivo snapshots <task> --list <id> [--dir <path>] [--from local|URL]`: what one folder of a snapshot holds.
/// `--size <id>` instead reports how big the whole snapshot is when restored.
fn cmd_inside_snapshot(config_path: &str, secrets_path: &str, args: &ArgMatches) -> CmdResult {
    let json = args.get_flag("json");
    let sizing = args.contains_id("size");
    let id = args.get_one::<String>(if sizing { "size" } else { "list" }).map_or("latest", String::as_str);
    let dir = args.get_one::<String>("dir").map_or("/", String::as_str);

    let found: Result<serde_json::Value, String> = (|| {
        if !valid_snapshot_id(id) {
            return Err(format!("'{id}' is not a snapshot id"));
        }
        if !dir.starts_with('/') {
            return Err(format!("'{dir}' is not a path inside a snapshot (it starts with /)"));
        }
        let source = source_for(config_path, secrets_path, args)?;
        if sizing {
            let out = restic_output(&source, &["stats", "--json", "--no-lock", "--mode", "restore-size", "--", id])?;
            let (bytes, files) = parse_size(&out)?;
            return Ok(serde_json::json!({ "schema": 1, "snapshot": id, "from": source.config_url, "bytes": bytes, "files": files }));
        }
        let out = restic_output(&source, &["ls", "--json", "--no-lock", "--", id, dir])?;
        let (entries, truncated) = parse_listing(&out, dir);
        Ok(serde_json::json!({ "schema": 1, "snapshot": id, "dir": dir, "from": source.config_url, "truncated": truncated, "entries": entries }))
    })();

    match found {
        Ok(document) if json => exit_with_json(&document, 0),
        Ok(document) => {
            match document["entries"].as_array() {
                Some(entries) => {
                    for e in entries {
                        println!("{}{}", e["path"].as_str().unwrap_or(""), if e["kind"] == "dir" { "/" } else { "" });
                    }
                }
                None => println!("{} bytes in {} files", document["bytes"], document["files"]),
            }
            Ok(())
        }
        Err(fatal) if json => exit_with_json(&serde_json::json!({ "schema": 1, "fatal": fatal }), 2),
        Err(fatal) => Err(fatal.into()),
    }
}

pub fn cmd_snapshots(config_path: &str, secrets_path: &str, args: &ArgMatches) -> CmdResult {
    if args.contains_id("list") || args.contains_id("size") {
        return cmd_inside_snapshot(config_path, secrets_path, args);
    }
    let json = args.get_flag("json");
    let found = repos::load(config_path, secrets_path).and_then(|(config, secrets)| {
        let remote = args.get_flag("remote");
        let tasks = repos::backup_tasks(&config, args.get_one::<String>("task").map(String::as_str))?;
        let targets: Vec<RepoTarget> = tasks
            .into_iter()
            .flat_map(|task| repos::targets_for(task, &secrets))
            .filter(|t| t.is_local != remote)
            .collect();
        if targets.is_empty() {
            return Err("no remotes are configured — add one with `vivo remote add`".to_string());
        }
        Ok(targets)
    });
    let targets = match found {
        Ok(targets) => targets,
        Err(fatal) if json => exit_with_json(&serde_json::json!({ "schema": 1, "fatal": fatal }), 2),
        Err(fatal) => return Err(fatal.into()),
    };

    let results = repos::list_all(&targets, false);
    if json {
        let unreadable = results.iter().any(|r| matches!(r, Some(Err(_))));
        let repos: Vec<_> = targets.iter().zip(&results).map(|(t, r)| repo_json(t, r)).collect();
        exit_with_json(&serde_json::json!({ "schema": 1, "repos": repos }), i32::from(unreadable));
    }

    let mut ok = true;
    for (target, snapshots) in targets.iter().zip(results) {
        ok &= show(target, snapshots);
    }
    if ok {
        Ok(())
    } else {
        Err("could not read every repository".to_string().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = r#"{"message_type":"snapshot","short_id":"2e0f7cd6"}
{"name":"data","type":"dir","path":"/d/data","message_type":"node"}
{"name":"t.txt","type":"file","path":"/d/data/t.txt","size":4,"mtime":"2026-12-15T19:46:01.127567918-07:00","message_type":"node"}
{"name":"Zeta","type":"dir","path":"/d/data/Zeta","message_type":"node"}
{"name":"alpha","type":"dir","path":"/d/data/alpha","message_type":"node"}
"#;

    #[test]
    fn a_listing_skips_the_folder_itself_and_puts_folders_first() {
        let (entries, truncated) = parse_listing(LISTING.as_bytes(), "/d/data");
        let names: Vec<_> = entries.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["alpha", "Zeta", "t.txt"]);
        assert!(!truncated);
        assert_eq!(entries[2]["size"], 4);
        assert!(entries[2]["mtime"].is_i64());
    }

    #[test]
    fn a_huge_folder_is_cut_short_and_says_so() {
        let many: String = (0..MAX_ENTRIES + 5).map(|i| format!("{{\"name\":\"f{i}\",\"type\":\"file\",\"path\":\"/d/f{i}\"}}\n")).collect();
        let (entries, truncated) = parse_listing(many.as_bytes(), "/d");
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert!(truncated);
    }

    #[test]
    fn a_snapshots_restore_size_is_read_from_restics_stats() {
        assert_eq!(parse_size(br#"{"total_size":1234,"total_file_count":7,"snapshots_count":1}"#), Ok((1234, 7)));
        assert!(parse_size(b"{}").is_err());
    }

    #[test]
    fn only_a_snapshot_id_or_latest_is_accepted() {
        assert!(valid_snapshot_id("latest") && valid_snapshot_id("2e0f7cd6"));
        assert!(!valid_snapshot_id("--help") && !valid_snapshot_id("abc") && !valid_snapshot_id("zzzzzz"));
    }
}
