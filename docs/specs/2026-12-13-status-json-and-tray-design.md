# vivo status --json, and a tray app on top of it — Design Spec

**Date:** 2026-12-13
**Status:** Part 1 is implemented (see "As built" at the end of Part 1). Part 2 is an outline that Part 1 unblocks.

## Summary

Add `vivo status --json`: the same verdicts `vivo status` prints today, as one stable, versioned JSON document. Then build a small macOS menu bar app (Tauri 2, Svelte 5, UnoCSS, like Jotlet) that reads it and shows whether backups are healthy.

The CLI stays the only thing that knows how backups work. The app never reads `state.json`, `backup.kdl` or a restic repository itself.

**Why this order:** the JSON output is useful by itself (scripts, `jq`, a status-bar widget, monitoring), is a small change, and fixes the one thing that would make a GUI fragile: today the only way to get at the verdicts is to parse coloured text.

---

# Part 1 — `vivo status --json`

## Goals

- One command returns everything `vivo status` decides, as JSON on stdout, with nothing else on stdout.
- Raw facts (timestamps, error strings) **and** vivo's verdicts (`ok` / `note` / `problem`). A consumer must never re-implement "older than expected": that threshold depends on `--max-age`, the task's sync cadence and the sync window.
- A `schema` number so a consumer can tell when the shape changed.
- The text output stays byte-for-byte what it is now.

## Non-goals

- No `--json` on other commands in this change (`doctor`, `snapshots`, `verify` come later; see Part 2 prerequisites).
- No long-running mode, daemon or socket.
- No change to what counts as a problem, and no change to `state.json`.

## CLI

```
vivo status [--max-age <HOURS>] [--json] [--no-repos]
```

| Flag | Meaning |
|---|---|
| `--json` | Print the report as one JSON document and nothing else on stdout. Colours and progress text are never printed. |
| `--no-repos` | Do not open the restic repositories. Only `state.json` and the config are read, so it returns in milliseconds and takes no repository lock. Local snapshot facts are reported as unknown (see `local.checked`). Works with or without `--json`. |

Why `--no-repos`: the full report runs `restic snapshots` on every local repository, which takes seconds and wakes the disk. A tray app that refreshes whenever `state.json` changes should not do that every time. It does the full read on launch, when its window opens, and on a slow timer.

### Exit status

| Code | Meaning | stdout with `--json` |
|---|---|---|
| 0 | Report produced, no problems | the report |
| 1 | Report produced, one or more problems | the report |
| 2 | No report could be produced (config or secrets will not load, no tasks) | `{"schema":1,"fatal":"<message>"}` |

Text mode keeps its current exit codes (0, or 1 for both problems and fatals). Exit 2 applies to `--json` only, so existing scripts are unaffected. A consumer should treat exit 0 and 1 as "read stdout" and anything else as a failure to run vivo at all.

## Document

All times are Unix seconds (UTC). All ages are left to the consumer: it has `generated_at`.

```jsonc
{
  "schema": 1,
  "vivo_version": "0.19.0",
  "generated_at": 1797180000,
  "max_age_hours": 48,
  "repos_checked": true,          // false with --no-repos
  "ok": false,                    // problems == 0
  "problems": 1,                  // same count text mode ends with
  "tasks": [ /* Task */ ],
  "schedules": [ /* Schedule */ ]
}
```

### Task

One entry per task that has a `backup` block, in config order. Tasks that only `call` others are not listed (same as the text output).

```jsonc
{
  "name": "filecabinet",
  "local": {                      // null only if the task's repositories could not be worked out
    "verdict": "ok",              // ok | problem
    "state": "fresh",             // fresh | stale | never | none | unreadable | unchecked
    "checked": true,              // false with --no-repos; then the fields below are null
    "latest_snapshot": { "id": "8b1c5620", "time": 1797162044 },   // null: none yet, or not checked
    "error": null,                // set when the repository could not be read
    "message": "snapshot taken 7 hours ago"
  },
  "remotes": [ /* Remote */ ],
  "last_run": {
    "at": 1797162044,             // null if state.json has no entry for this task
    "verdict": "problem",         // ok | problem
    "error": "1 remote sync(s) failed",
    "warnings": [],               // each is a "note"
    "message": "6 hours ago — 1 remote sync(s) failed"   // null when the last run was clean
  },
  "steps": { "check": 1797162044, "forget": 1797162044, "sync": 1797069859 },
  "problems": 2                   // this task's share of the top-level count
}
```

### Remote

```jsonc
{
  "url": "rustfs:https://rustfs.example/filecabinet",
  "verdict": "problem",           // ok | note | problem
  "state": "failed",              // synced | failed | paused | never
  "last_attempt_at": 1797162044,
  "last_ok_at": 1797069859,       // null if it has never succeeded
  "error": "sync to rustfs:... failed: ...",   // null unless state is failed or paused
  "recovery": {                   // null when switched off or not yet attempted
    "status": "current",          // current | stale | missing
    "at": 1796638025,             // null for missing
    "error": null,
    "verdict": "ok"
  },
  "message": "last sync FAILED 6 hours ago: ... (last good: 1 day ago)"
}
```

`local.state` values: `fresh` (newest snapshot within `max_age_hours`), `stale` (older), `never` (the repository exists but no snapshot has a usable time), `none` (no repository yet), `unreadable` (restic failed; see `error`), `unchecked` (`--no-repos`).

Remote `state` values map directly onto the branches `check_task` had before the refactor:

| `state` | Today's text | `verdict` |
|---|---|---|
| `never` | "never synced (or not since status tracking began)" | `problem` |
| `failed` | "last sync FAILED …" | `problem` |
| `paused` | "paused … when its sync window closed" (`interrupted`) | `ok` while `last_ok_at` is within the threshold, else `problem`; `state` says it is paused |
| `synced` | "synced …" | `ok`, or `problem` when `last_ok_at` is older than the remote threshold |

The remote threshold is what `check_task` already uses: `max_age` plus the task's sync interval.

### Schedule

From `schedule::installed_all()`.

```jsonc
{ "task": "photos", "when": "daily 02:00", "backend": "launchd" }   // task null = the default task
```

`schedules` is `[]` when nothing is scheduled, and the consumer decides how to say so. Text mode's "Not scheduled" line is not a problem today and stays that way.

### Rules

- `message` is the exact sentence text mode prints for that line, without colour or the leading symbol. It is for display only; a consumer must not parse it.
- Fields are never omitted: unknown is `null`, empty is `[]`. A consumer can rely on every key being present.
- Adding a field does not change `schema`. Removing or renaming one, or changing what a value means, bumps it. Consumers must ignore keys they do not know.
- Tasks that exist in `state.json` but not in the config (a removed task) are ignored, as today.
- Strings are passed through as restic and the sync tools produced them, so they can contain newlines and backticks.

## Implementation

Today `cmd_status` decides and prints in the same breath (`judge_age`, `Report::good/note/bad` print as they go). The change is to split those.

1. **New `src/status.rs` (library):** `StatusReport`, `TaskReport`, `LocalReport`, `RemoteReport`, `RunReport`, `ScheduleReport`, `Verdict { Ok, Note, Problem }`, all `Serialize`. `pub fn build(config, secrets, state, opts) -> StatusReport` holds the logic now in `check_task` and `judge_age`, with no printing and no colour. `ago()` is used only to fill `message`.
2. **`src/bin/vivo/status.rs`:** `cmd_status` calls `build`, then either `render_text` or `serde_json::to_writer`. `render_text` walks the report and prints what it prints now. The `Report` helper's `good` / `note` / `bad` become the renderer's mapping from `Verdict`.
3. **`--no-repos`:** `build` skips `repos::list_all` and sets `local.checked = false`. The local verdict is then `ok` and does not count as a problem, because nothing was looked at. Text mode prints `latest backup   not checked` as a note.
4. **Exit codes:** with `--json`, `cmd_status` writes the document and calls `process::exit` itself (0, 1, or 2 for `fatal`), so `CmdResult` and `Stop` are untouched. Text mode still returns through `finish`.
5. **`build_cli()`:** add `--json` and `--no-repos` to `status`. Both are `SetTrue`.
6. **Docs:** CLAUDE.md `vivo status` bullet, README, and the marketing site's status page get the flags and a link to this schema.

No new dependencies: `serde` and `serde_json` are already used by `state.rs`.

## Testing

- **Golden text:** run the existing status scenarios through `render_text` and compare against output captured before the refactor. This is the proof the text did not change.
- **JSON cases:** `task_report` takes what was found out about a task (`LocalFacts`) instead of reading restic, so unit tests cover every row of the `state` tables: synced, failed, paused (within and past the threshold), never; recovery current / stale / missing; a warning; a task with no state entry; `--no-repos`.
- **Schema guard:** one test compares a whole task's JSON against a literal `json!` value, so a renamed or dropped key fails the build instead of a consumer.
- **Exit codes:** 0 clean, 1 with a problem, 2 for a config that will not load, with `--json`; text mode unchanged.
- **Stdout purity:** with `--json`, stdout parses as exactly one JSON value even when restic writes warnings (they go to stderr or into `error`).
- **Time:** `build` takes `now` as a parameter so ages are testable; only the binary passes `state::now()`.

## As built

Differences from the plan above, all small:

- `local` is `null` for a task whose repositories could not be worked out (a missing password profile), because text mode printed only the task's name in that case.
- `--no-repos` text mode shows the local row as a yellow note, "not checked", instead of a green tick.
- The golden-text comparison was done once by hand (the old and new binaries on the real config produced the same text apart from ages ticking over) rather than as a checked-in test, because it needs real repositories.
- `Stop` was not extended; see item 4 above.

## Rollout

One release (`feat(status): add --json and --no-repos`). Release Please bumps the minor version. The tray app will refuse to start against a vivo older than the version that introduced `schema: 1`.

---

# Part 2 — Tray app (outline)

**Built so far (`../vivo-tray`, 0.1.0):** scope items 1 and 2 (status and notifications) and "Back up now". Decisions made while building it:

- The app is called **Vivo**, bundle id `dev.vivo.tray`. It reads `status --json` after state changes and every 30 minutes.
- **It requires vivo and does not bundle it.** A scheduled backup runs the installed `vivo`; a second copy inside the app would drift. If vivo is missing or too old, a setup card says so and offers `vivo update` or the install command.
- **Folder permissions:** a backup runs with the macOS permissions of whatever started it. A task with a launchd schedule is started with `launchctl kickstart`, so it has exactly the scheduled run's access (`schedules[].unit` and `default_task` in the report exist for this). A task with no schedule is started by the app and needs the app to have Full Disk Access; the card says so when macOS blocks a folder.
- **Updates and signing:** signed with the Developer ID certificate, hardened runtime; updates come from GitHub releases with a key of its own, as Jotlet's do. Release builds only have the updater. The release guide is in `../vivo-tray/docs/how-to/release-macos.md`.

Not done: the updater key (needs a password only its owner can choose), a public `dantuck/vivo-tray` repository, the first notarization and release, and the restore and configuration screens.

Detailed design follows once Part 1 has shipped. This section fixes the direction so Part 1 does not paint it into a corner.

## Scope, in release order

1. **Status:** menu bar icon that shows ok / needs attention; a panel with one row per task (last backup, each remote, recovery copy); "Back up now"; open the log.
2. **Notifications:** a failed sync, a backup older than the threshold, a run that never finished.
3. **Restore:** list snapshots, restore a file or folder to `~/vivo-restore/<task>`.
4. **Configuration:** add a folder to a task, change a schedule, add a remote. Only after 1–3 have been used for a while; `vivo manage` already covers this in a terminal.

## Architecture

- Separate project, `vivo-group/vivo-tray/`, its own git repo like `vivo-cli` and `vivo-marketing`. Tauri 2, Svelte 5, UnoCSS, pnpm, Apple Silicon macOS first.
- It shells out to `vivo`; it does not link `vivo-cli` as a library. The CLI's flags and JSON are the contract.
- Borrow from Jotlet, which is already a menu bar app wrapping a CLI: the allowlisted command runner (`kb.rs`: the web view asks for named actions, never a command line), `PATH` for apps started from Finder, first-run checks, the updater and the release scripts.
- `launchd` keeps running the schedules. Backups must not depend on the app being open.
- Refresh: watch `state.json` with a file watcher and run `vivo status --json --no-repos` on change. Run the full `--json` on launch, when the panel opens, and every 30 minutes.
- The web view never sees secrets, the age key or restic passwords.

## Actions the web view may request

| Action | Runs |
|---|---|
| status | `vivo status --json [--no-repos]` |
| back up now | `vivo <task>` (streamed to the panel) |
| verify | `vivo verify <task> --remotes` |
| open log | reveal `~/.local/state/vivo/vivo.log` |

## Prerequisites in vivo-cli (each its own small spec)

- ~~`--json` for `snapshots` and `schedule status`~~: done. `vivo snapshots [task] [--remote] --json` and `vivo schedule status --json`, same rules as `status --json` (one document, `schema`, exit 0/1/2, `util::exit_with_json`). Restore itself still has no JSON mode.
- ~~"Is a backup running right now?"~~ Done: each real run writes `running/<pid>.json` in the state dir (pid, task, current task, start time) and removes it when it ends; stale files (process gone, or pid reused by something that is not vivo) are dropped when read. `status --json` reports it as top-level `running: [{pid, task, current, started_at}]` and per-task `running: bool`. A file watcher on the `running/` directory is enough for the app to react at once. Nothing stops two runs overlapping; the app should disable "Back up now" while `running` is non-empty.
- A stable, documented place for the log, with a way to tail it.
- Which macOS folder permissions a backup started from the app gets, compared with the scheduled one. `sources::check_folders` already detects blocked folders; the app needs to show that message instead of a bare failure. This must be tried early on a real Mac.

## Open questions

1. Name and bundle id (`Vivo`, `dev.vivo.tray`?) and whether it ships through the same release workflow as the CLI or its own.
2. Should "Back up now" run the default task, or let the user pick? (The group task `backup` and the single tasks both make sense.)
3. Should the app offer to install and update the CLI (`vivo update`), or require it as Jotlet requires `kb`?
4. Notarization and distribution: reuse Jotlet's signing and release setup, or start without notarization for personal use.
