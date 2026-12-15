//! `vivo task`.

use vivo::config_editor::update_file;
use vivo::ensure_path;

use crate::util::{get_or_prompt_opt, prompt, require_or_prompt, interactive, CmdResult};

pub fn cmd_task_add(config_path: &str, matches: &clap::ArgMatches) -> CmdResult {
    let name = require_or_prompt(matches, "name", "Task name:")?;

    // `--dir` names one folder; on a terminal, ask for as many as the task needs.
    let folders: Vec<String> = match matches.get_one::<String>("dir") {
        Some(dir) => vec![dir.clone()],
        None if interactive() => prompt(vivo::folders::ask_folders("Which folder should it back up?", None))?,
        None => Vec::new(),
    };
    let repo = match matches.get_one::<String>("repo") {
        Some(repo) => repo.clone(),
        None => {
            // Suggest a spot beside the existing repositories; an unreadable config just means no convention yet.
            let config = vivo::BackupConfig::from_file(config_path).ok();
            let existing: Vec<&str> =
                config.iter().flat_map(|c| &c.tasks).filter_map(|t| t.backup().map(|b| b.repo())).collect();
            let suggestion = vivo::config_editor::suggest_repo_path(&existing, &name);
            if interactive() {
                prompt(
                    inquire::Text::new("Where should this task's backup repository be stored?")
                        .with_default(&suggestion)
                        .with_help_message("A local copy of the backups, created for you; remotes are off-site copies of it")
                        .prompt(),
                )?
            } else {
                // Programs (the tray app) leave it out and take the same suggestion.
                suggestion
            }
        }
    };
    let exclude_file = get_or_prompt_opt(matches, "exclude-file", "Exclude file path:")?;

    let mut plan = vivo::templates::custom_plan(folders.clone());
    plan.exclude_file = exclude_file;
    update_file(config_path, |kdl| vivo::templates::apply_plan(kdl, &name, &repo, &plan))?;

    // Only the repository is created. A folder to back up that doesn't exist is
    // most likely a typo or an unmounted drive: say so rather than invent it.
    ensure_path(&repo);
    for line in vivo::sources::report(&vivo::sources::check_folders(&folders)) {
        eprintln!("warning: {line}");
    }
    println!("Added task '{name}'.");
    if plan.guards_photos() {
        println!("A Photos library is among those folders, so it won't be backed up while Photos is open.");
    }
    Ok(())
}

pub fn cmd_task_list(config_path: &str) -> CmdResult {
    let config = vivo::BackupConfig::from_file(config_path)?;

    for task in &config.tasks {
        match task.description() {
            Some(desc) => println!("{} — {desc}", task.name),
            None => println!("{}", task.name),
        }
    }
    Ok(())
}

pub fn cmd_task_remove(config_path: &str, matches: &clap::ArgMatches) -> CmdResult {
    let name = matches.get_one::<String>("name").expect("name is required");

    if interactive() {
        let confirmed = prompt(
            inquire::Confirm::new(&format!("Remove task '{name}'?"))
                .with_default(false)
                .prompt(),
        )?;
        if !confirmed {
            return Ok(());
        }
    }

    update_file(config_path, |kdl| vivo::remove_task(kdl, name))?;
    println!("Removed task '{name}'.");
    Ok(())
}

/// `vivo task folder add|remove`: the folder is written the way configs do (`$HOME`), and a folder that
/// does not exist yet is allowed, with a warning, so an unplugged drive can be added.
pub fn cmd_task_folder(config_path: &str, matches: &clap::ArgMatches) -> CmdResult {
    let (action, args) = matches.subcommand().expect("a subcommand is required");
    if action == "suggest" {
        // For programs that let someone type a path: one JSON document and nothing else on stdout.
        let input = args.get_one::<String>("input").map_or("", String::as_str);
        let document = serde_json::json!({ "schema": 1, "suggestions": vivo::folders::folder_suggestions(input) });
        crate::util::exit_with_json(&document, 0);
    }
    let task = args.get_one::<String>("task").expect("task is required");
    let home = std::env::var("HOME").unwrap_or_default();
    if action == "replace" {
        let from = vivo::folders::normalize_path(args.get_one::<String>("from").expect("old path is required"), &home);
        let to = vivo::folders::normalize_path(args.get_one::<String>("to").expect("new path is required"), &home);
        update_file(config_path, |kdl| vivo::config_editor::replace_source_folder(kdl, task, &from, &to))?;
        for line in vivo::sources::report(&vivo::sources::check_folders(std::slice::from_ref(&to))) {
            eprintln!("warning: {line}");
        }
        println!("Task '{task}' now backs up '{to}' instead of '{from}'.");
        return Ok(());
    }
    let path = vivo::folders::normalize_path(args.get_one::<String>("path").expect("path is required"), &home);
    match action {
        "add" => {
            update_file(config_path, |kdl| vivo::config_editor::add_source_folder(kdl, task, &path))?;
            for line in vivo::sources::report(&vivo::sources::check_folders(std::slice::from_ref(&path))) {
                eprintln!("warning: {line}");
            }
            println!("Task '{task}' now backs up '{path}'.");
        }
        _ => {
            update_file(config_path, |kdl| vivo::config_editor::remove_source_folder(kdl, task, &path))?;
            println!("Task '{task}' no longer backs up '{path}'.");
        }
    }
    Ok(())
}

pub fn cmd_task_default(config_path: &str, matches: &clap::ArgMatches) -> CmdResult {
    let name = matches.get_one::<String>("name").expect("name is required");
    update_file(config_path, |kdl| vivo::set_default_task(kdl, name))?;
    println!("'{name}' is now the default task.");
    Ok(())
}

/// `vivo task pause|resume`: flips the `paused` flag, then makes the installed schedules match, so a paused
/// task's launchd job is gone until it is resumed. Running the task by name still works.
pub fn cmd_task_pause(config_path: &str, matches: &clap::ArgMatches, paused: bool) -> CmdResult {
    let name = matches.get_one::<String>("name").expect("name is required");
    update_file(config_path, |kdl| vivo::config_editor::set_task_paused(kdl, name, paused))?;
    let scheduled = vivo::BackupConfig::from_file(config_path)?.tasks.iter().any(|t| &t.name == name && t.schedule().is_some());
    if scheduled {
        crate::schedule::apply_schedules(config_path, false)?;
    }
    if paused {
        println!("Paused '{name}'. It will not run on a schedule or with a group until you run `vivo task resume {name}`.");
    } else {
        println!("Resumed '{name}'.");
    }
    Ok(())
}
