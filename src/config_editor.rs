use kdl::{KdlDocument, KdlEntry, KdlEntryFormat, KdlNode, KdlValue};

pub struct TaskSpec {
    pub name: String,
    pub repo: Option<String>,
    pub directory: Option<String>,
    pub exclude_file: Option<String>,
}

pub struct RemoteSpec {
    pub url: String,
    pub credentials: String,
    pub mc_max_workers: Option<u32>,
    pub mc_limit_upload: Option<String>,
}

/// A default home for a new task's restic repository: next to the existing
/// local ones (so a new task lands beside your other repositories), else under
/// `$HOME/.local/share/restic`. Never the same path as an existing repository.
pub fn suggest_repo_path(existing_repos: &[&str], task_name: &str) -> String {
    let local: Vec<&str> =
        existing_repos.iter().copied().filter(|r| crate::backup_config::backup::Backup::is_local_repo(r)).collect();
    let parent = local
        .iter()
        .find_map(|r| std::path::Path::new(r).parent().map(|p| p.to_string_lossy().into_owned()))
        .filter(|p| !p.is_empty() && p != "/")
        .unwrap_or_else(|| "$HOME/.local/share/restic".to_string());

    let leaf = crate::schedule::slug(task_name);
    let trim = |p: &str| p.trim_end_matches('/').to_string();
    let taken = |candidate: &str| local.iter().any(|r| trim(r) == candidate);
    let mut candidate = format!("{}/{leaf}", trim(&parent));
    let mut n = 2;
    while taken(&candidate) {
        candidate = format!("{}/{leaf}-{n}", trim(&parent));
        n += 1;
    }
    candidate
}

fn parse(kdl: &str) -> Result<KdlDocument, String> {
    kdl.parse().map_err(|e| format!("KDL parse error: {e}"))
}

fn find_task<'a>(doc: &'a mut KdlDocument, name: &str) -> Result<&'a mut KdlNode, String> {
    doc.get_mut("tasks")
        .ok_or("config missing 'tasks' block")?
        .ensure_children()
        .nodes_mut()
        .iter_mut()
        .find(|n| n.name().value() == "task" && first_arg(n) == Some(name))
        .ok_or_else(|| format!("task '{name}' not found"))
}

fn find_backup<'a>(task: &'a mut KdlNode, task_name: &str) -> Result<&'a mut KdlNode, String> {
    task.ensure_children()
        .nodes_mut()
        .iter_mut()
        .find(|n| n.name().value() == "backup")
        .ok_or_else(|| {
            format!("task '{task_name}' has no backup block — add one with `vivo config edit`")
        })
}

/// Reads the config at `path`, applies one of the editing functions in this
/// module to its text, and writes the result back.
pub fn update_file(
    path: &str,
    edit: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let kdl = std::fs::read_to_string(path)
        .map_err(|e| format!("could not read config '{path}': {e}"))?;
    std::fs::write(path, edit(&kdl)?).map_err(|e| format!("could not write config: {e}"))
}

pub struct EditTaskSpec {
    pub name: String,
    pub description: Option<String>,
    pub repo: Option<String>,
    pub directory: Option<String>,
    pub exclude_file: Option<String>,
    pub files_from: Option<String>,
}

fn first_arg(node: &KdlNode) -> Option<&str> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .and_then(|e| e.value().as_string())
}

fn str_entry(value: &str) -> KdlEntry {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    let mut entry = KdlEntry::new(KdlValue::String(value.to_string()));
    entry.set_format(KdlEntryFormat {
        value_repr: format!("\"{escaped}\""),
        leading: " ".to_string(),
        ..Default::default()
    });
    entry
}

fn str_node(name: &str, value: &str) -> KdlNode {
    let mut n = KdlNode::new(name);
    n.push(str_entry(value));
    n
}

fn int_entry(value: i128) -> KdlEntry {
    let mut entry = KdlEntry::new(KdlValue::Integer(value));
    entry.set_format(KdlEntryFormat {
        leading: " ".to_string(),
        value_repr: value.to_string(),
        ..Default::default()
    });
    entry
}

fn int_node(name: &str, value: i128) -> KdlNode {
    let mut n = KdlNode::new(name);
    n.push(int_entry(value));
    n
}

fn upsert_or_remove_int_child(doc: &mut KdlDocument, name: &str, value: Option<u32>) {
    if let Some(v) = value {
        if let Some(node) = doc.nodes_mut().iter_mut().find(|n| n.name().value() == name) {
            if let Some(entry) = node.entries_mut().iter_mut().find(|e| e.name().is_none()) {
                *entry = int_entry(v as i128);
            } else {
                node.push(int_entry(v as i128));
            }
        } else {
            doc.nodes_mut().push(int_node(name, v as i128));
        }
    } else {
        doc.nodes_mut().retain(|n| n.name().value() != name);
    }
}

fn update_str_child(doc: &mut KdlDocument, name: &str, value: &str) {
    if let Some(node) = doc.nodes_mut().iter_mut().find(|n| n.name().value() == name) {
        if let Some(entry) = node.entries_mut().iter_mut().find(|e| e.name().is_none()) {
            *entry = str_entry(value);
        } else {
            node.push(str_entry(value));
        }
    } else {
        doc.nodes_mut().push(str_node(name, value));
    }
}

fn upsert_or_remove_child(doc: &mut KdlDocument, name: &str, value: Option<&str>) {
    if let Some(v) = value {
        if !v.is_empty() {
            if let Some(node) = doc.nodes_mut().iter_mut().find(|n| n.name().value() == name) {
                if let Some(entry) = node.entries_mut().iter_mut().find(|e| e.name().is_none()) {
                    *entry = str_entry(v);
                }
                return;
            }
            doc.nodes_mut().push(str_node(name, v));
        } else {
            doc.nodes_mut().retain(|n| n.name().value() != name);
        }
    } else {
        doc.nodes_mut().retain(|n| n.name().value() != name);
    }
}

pub fn add_task(kdl: &str, spec: TaskSpec) -> Result<String, String> {
    let mut doc = parse(kdl)?;

    let tasks = doc.get_mut("tasks").ok_or("config missing 'tasks' block")?;
    let children = tasks.ensure_children();

    if children
        .nodes()
        .iter()
        .any(|n| n.name().value() == "task" && first_arg(n) == Some(spec.name.as_str()))
    {
        return Err(format!("task '{}' already exists", spec.name));
    }

    let mut task = KdlNode::new("task");
    task.push(str_entry(&spec.name));

    if let Some(repo) = &spec.repo {
        let mut backup = KdlNode::new("backup");
        {
            let bc = backup.ensure_children();
            bc.nodes_mut().push(str_node("repo", repo));
            if let Some(dir) = &spec.directory {
                bc.nodes_mut().push(str_node("directory", dir));
            }
            if let Some(excl) = &spec.exclude_file {
                bc.nodes_mut().push(str_node("exclude-file", excl));
            }
        }
        task.ensure_children().nodes_mut().push(backup);
    }
    children.nodes_mut().push(task);

    Ok(doc.to_string())
}

pub fn remove_task(kdl: &str, name: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;

    // Read default-task BEFORE any mutable borrow of tasks
    let default_task = doc
        .get("default-task")
        .and_then(|n| first_arg(n))
        .map(str::to_owned)
        .unwrap_or_default();

    let tasks = doc.get_mut("tasks").ok_or("config missing 'tasks' block")?;
    let children = tasks.ensure_children();

    let task_count = children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "task")
        .count();

    if task_count <= 1 {
        return Err("cannot remove the only task — add another task first".to_string());
    }

    if default_task == name {
        return Err(format!(
            "cannot remove '{name}': it is the default-task — update default-task first"
        ));
    }

    let before = children.nodes().len();
    children
        .nodes_mut()
        .retain(|n| !(n.name().value() == "task" && first_arg(n) == Some(name)));

    if children.nodes().len() == before {
        return Err(format!("task '{name}' not found"));
    }

    Ok(doc.to_string())
}

pub fn edit_task(kdl: &str, old_name: &str, spec: EditTaskSpec) -> Result<String, String> {
    if spec.name.is_empty() {
        return Err("task name cannot be empty".to_string());
    }

    let mut doc = parse(kdl)?;

    // Check for duplicate name before any mutable borrow
    if spec.name != old_name {
        let duplicate = doc
            .get("tasks")
            .and_then(|t| t.children())
            .map(|c| {
                c.nodes()
                    .iter()
                    .any(|n| n.name().value() == "task" && first_arg(n) == Some(spec.name.as_str()))
            })
            .unwrap_or(false);
        if duplicate {
            return Err(format!("task '{}' already exists", spec.name));
        }
    }

    // Read default-task before mutable borrow
    let default_task_is_old = doc
        .get("default-task")
        .and_then(|n| first_arg(n))
        .map(|s| s == old_name)
        .unwrap_or(false);

    // Update the task node
    {
        let tasks = doc.get_mut("tasks").ok_or("config missing 'tasks' block")?;
        let task = tasks
            .ensure_children()
            .nodes_mut()
            .iter_mut()
            .find(|n| n.name().value() == "task" && first_arg(n) == Some(old_name))
            .ok_or_else(|| format!("task '{old_name}' not found"))?;

        // Update name argument
        if spec.name != old_name {
            if let Some(entry) = task.entries_mut().iter_mut().find(|e| e.name().is_none()) {
                *entry = str_entry(&spec.name);
            }
        }

        let task_children = task.ensure_children();

        // Update description
        task_children.nodes_mut().retain(|n| n.name().value() != "description");
        if let Some(desc) = &spec.description {
            if !desc.is_empty() {
                let pos = task_children
                    .nodes()
                    .iter()
                    .position(|n| n.name().value() == "backup")
                    .unwrap_or(0);
                task_children.nodes_mut().insert(pos, str_node("description", desc));
            }
        }

        // Update backup block fields only if repo is provided
        if let Some(repo) = &spec.repo {
            if let Some(backup) = task_children
                .nodes_mut()
                .iter_mut()
                .find(|n| n.name().value() == "backup")
            {
                let bc = backup.ensure_children();
                update_str_child(bc, "repo", repo);
                upsert_or_remove_child(bc, "directory", spec.directory.as_deref());
                upsert_or_remove_child(bc, "exclude-file", spec.exclude_file.as_deref());
                upsert_or_remove_child(bc, "files-from", spec.files_from.as_deref());
            }
        }
    }

    // Update default-task if renaming
    if spec.name != old_name && default_task_is_old {
        if let Some(node) = doc.get_mut("default-task") {
            if let Some(entry) = node.entries_mut().iter_mut().find(|e| e.name().is_none()) {
                *entry = str_entry(&spec.name);
            }
        }
    }

    // Update calls references if renaming
    if spec.name != old_name {
        if let Some(tasks) = doc.get_mut("tasks") {
            if let Some(children) = tasks.children_mut() {
                for task_node in children.nodes_mut() {
                    if task_node.name().value() != "task" {
                        continue;
                    }
                    if let Some(task_children) = task_node.children_mut() {
                        for child in task_children.nodes_mut() {
                            if child.name().value() == "calls" {
                                if let Some(entry) =
                                    child.entries_mut().iter_mut().find(|e| e.name().is_none())
                                {
                                    if entry.value().as_string() == Some(old_name) {
                                        *entry = str_entry(&spec.name);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(doc.to_string())
}

/// Names of tasks that have a `backup` block (the only tasks a remote can be added to).
pub fn backup_task_names(kdl: &str) -> Result<Vec<String>, String> {
    let doc = parse(kdl)?;
    let tasks = doc
        .get("tasks")
        .and_then(|n| n.children())
        .ok_or("config missing 'tasks' block")?;
    Ok(tasks
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "task")
        .filter(|n| {
            n.children()
                .is_some_and(|c| c.nodes().iter().any(|b| b.name().value() == "backup"))
        })
        .filter_map(|n| first_arg(n).map(String::from))
        .collect())
}

pub fn add_remote(kdl: &str, task_name: &str, spec: RemoteSpec) -> Result<String, String> {
    let mut doc = parse(kdl)?;

    let task = find_task(&mut doc, task_name)?;

    let backup = find_backup(task, task_name)?;

    let backup_children = backup.ensure_children();

    if backup_children
        .nodes()
        .iter()
        .any(|n| n.name().value() == "remote" && first_arg(n) == Some(spec.url.as_str()))
    {
        return Err(format!(
            "remote '{}' already exists on task '{task_name}'",
            spec.url
        ));
    }

    let mut remote = KdlNode::new("remote");
    remote.push(str_entry(&spec.url));
    {
        let rc = remote.ensure_children();
        rc.nodes_mut().push(str_node("credentials", &spec.credentials));
        if let Some(p) = spec.mc_max_workers {
            rc.nodes_mut().push(int_node("mc-max-workers", p as i128));
        }
        if let Some(ref limit) = spec.mc_limit_upload {
            rc.nodes_mut().push(str_node("mc-limit-upload", limit));
        }
    }

    backup_children.nodes_mut().push(remote);

    Ok(doc.to_string())
}

pub fn edit_remote(
    kdl: &str,
    task_name: &str,
    old_url: &str,
    spec: RemoteSpec,
) -> Result<String, String> {
    if spec.url.is_empty() {
        return Err("remote URL cannot be empty".to_string());
    }
    let mut doc = parse(kdl)?;

    let task = find_task(&mut doc, task_name)?;

    let backup = find_backup(task, task_name)?;

    let remote = backup
        .ensure_children()
        .nodes_mut()
        .iter_mut()
        .find(|n| n.name().value() == "remote" && first_arg(n) == Some(old_url))
        .ok_or_else(|| format!("remote '{old_url}' not found on task '{task_name}'"))?;

    // Update URL argument
    if let Some(entry) = remote.entries_mut().iter_mut().find(|e| e.name().is_none()) {
        *entry = str_entry(&spec.url);
    }

    // Update credentials child and mc options
    let remote_children = remote.ensure_children();
    update_str_child(remote_children, "credentials", &spec.credentials);
    upsert_or_remove_int_child(remote_children, "mc-max-workers", spec.mc_max_workers);
    upsert_or_remove_child(remote_children, "mc-limit-upload", spec.mc_limit_upload.as_deref());

    Ok(doc.to_string())
}

pub fn remove_remote(kdl: &str, task_name: &str, url: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;

    let task = find_task(&mut doc, task_name)?;

    let backup = find_backup(task, task_name)?;

    let backup_children = backup.ensure_children();
    let before = backup_children.nodes().len();
    backup_children
        .nodes_mut()
        .retain(|n| !(n.name().value() == "remote" && first_arg(n) == Some(url)));

    if backup_children.nodes().len() == before {
        return Err(format!("remote '{url}' not found on task '{task_name}'"));
    }

    Ok(doc.to_string())
}

pub fn add_call(kdl: &str, task_name: &str, call_name: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = task.ensure_children();
    if children
        .nodes()
        .iter()
        .any(|n| n.name().value() == "calls" && first_arg(n) == Some(call_name))
    {
        return Err(format!("task '{task_name}' already calls '{call_name}'"));
    }
    children.nodes_mut().push(str_node("calls", call_name));
    Ok(doc.to_string())
}

/// Sets a task's `schedule` node (`daily 02:00`, `weekly sun 03:00`), or
/// removes it with `None`. The value is validated before it is written.
pub fn set_task_schedule(kdl: &str, task_name: &str, when: Option<&str>) -> Result<String, String> {
    if let Some(w) = when {
        crate::schedule::When::parse(w)?;
    }
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    upsert_or_remove_child(task.ensure_children(), "schedule", when);
    Ok(doc.to_string())
}

/// Pauses a task (`paused #true`) or resumes it (the node is removed).
pub fn set_task_paused(kdl: &str, task_name: &str, paused: bool) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = task.ensure_children();
    children.nodes_mut().retain(|n| n.name().value() != "paused");
    if paused {
        push_snippet(children, "paused #true", 8)?;
    }
    Ok(doc.to_string())
}

/// `value` as a quoted KDL string.
pub(crate) fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Appends nodes written as KDL text to `children`, every line indented like the
/// nodes already there, so the file reads as if it had been written by hand. The
/// snippet keeps its own style (quotes, one-line blocks).
fn push_snippet(children: &mut KdlDocument, snippet: &str, default_indent: usize) -> Result<(), String> {
    let invalid = |e: kdl::KdlError| format!("invalid KDL snippet: {e}");
    let indent = children
        .nodes()
        .last()
        .and_then(|n| n.format())
        .map(|f| f.leading.rsplit('\n').next().unwrap_or("").to_string())
        .unwrap_or_else(|| " ".repeat(default_indent));

    // Checked as written first, so a mistake is reported against the snippet itself.
    snippet.parse::<KdlDocument>().map_err(invalid)?;
    let indented: String =
        snippet.lines().filter(|l| !l.trim().is_empty()).map(|l| format!("{indent}{l}\n")).collect();
    let nodes: KdlDocument = indented.parse().map_err(invalid)?;
    children.nodes_mut().extend(nodes.nodes().iter().cloned());
    Ok(())
}

/// Adds `name "value"` to a task's backup block, for the repeatable `include` and
/// `exclude` nodes. A value that is already listed is left as it is.
pub fn add_backup_node(kdl: &str, task_name: &str, name: &str, value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err(format!("{name} cannot be empty"));
    }
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = find_backup(task, task_name)?.ensure_children();
    let present = children.nodes().iter().any(|n| n.name().value() == name && first_arg(n) == Some(value));
    if !present {
        push_snippet(children, &format!("{name} {}", quote(value)), 12)?;
    }
    Ok(doc.to_string())
}

/// Removes the `name "value"` node (`include` / `exclude`) from a task's backup block.
pub fn remove_backup_node(kdl: &str, task_name: &str, name: &str, value: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = find_backup(task, task_name)?.ensure_children();
    let before = children.nodes().len();
    children.nodes_mut().retain(|n| !(n.name().value() == name && first_arg(n) == Some(value)));
    if children.nodes().len() == before {
        return Err(format!("task '{task_name}' has no {name} '{value}'"));
    }
    Ok(doc.to_string())
}

/// Sets a backup's `directory`, or removes it with `None`.
pub fn set_backup_directory(kdl: &str, task_name: &str, directory: Option<&str>) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    upsert_or_remove_child(find_backup(task, task_name)?.ensure_children(), "directory", directory);
    Ok(doc.to_string())
}

/// Adds a folder to back up: the `directory` when the task has none, else an
/// `include`. A folder that is already listed is left as it is.
pub fn add_source_folder(kdl: &str, task_name: &str, path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("a folder cannot be empty".to_string());
    }
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = find_backup(task, task_name)?.ensure_children();
    let listed = children
        .nodes()
        .iter()
        .any(|n| matches!(n.name().value(), "directory" | "include") && first_arg(n) == Some(path));
    if listed {
        return Ok(doc.to_string());
    }
    if children.nodes().iter().any(|n| n.name().value() == "directory") {
        push_snippet(children, &format!("include {}", quote(path)), 12)?;
    } else {
        push_snippet(children, &format!("directory {}", quote(path)), 12)?;
    }
    Ok(doc.to_string())
}

/// Changes a listed folder to another path, in the same place and as the same kind of node
/// (`directory` stays the directory). Errors if `from` is not listed or `to` already is.
pub fn replace_source_folder(kdl: &str, task_name: &str, from: &str, to: &str) -> Result<String, String> {
    if to.trim().is_empty() {
        return Err("a folder cannot be empty".to_string());
    }
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = find_backup(task, task_name)?.ensure_children();
    let is_folder = |n: &KdlNode| matches!(n.name().value(), "directory" | "include");
    if from != to && children.nodes().iter().any(|n| is_folder(n) && first_arg(n) == Some(to)) {
        return Err(format!("task '{task_name}' already backs up '{to}'"));
    }
    let node = children
        .nodes_mut()
        .iter_mut()
        .find(|n| is_folder(n) && first_arg(n) == Some(from))
        .ok_or_else(|| format!("task '{task_name}' does not back up '{from}'"))?;
    if let Some(entry) = node.entries_mut().iter_mut().find(|e| e.name().is_none()) {
        *entry = str_entry(to);
    }
    Ok(doc.to_string())
}

/// Stops backing up a folder, whether it is the `directory` or an `include`.
pub fn remove_source_folder(kdl: &str, task_name: &str, path: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = find_backup(task, task_name)?.ensure_children();
    let before = children.nodes().len();
    children
        .nodes_mut()
        .retain(|n| !(matches!(n.name().value(), "directory" | "include") && first_arg(n) == Some(path)));
    if children.nodes().len() == before {
        return Err(format!("task '{task_name}' does not back up '{path}'"));
    }
    Ok(doc.to_string())
}

/// Appends nodes written as KDL text (e.g. a `steps { ... }` block) to a task's
/// backup block. For starting points that set several things at once.
pub fn add_backup_snippet(kdl: &str, task_name: &str, snippet: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    push_snippet(find_backup(task, task_name)?.ensure_children(), snippet, 12)?;
    Ok(doc.to_string())
}

/// Adds a whole task written as KDL text (`task "name" { ... }`, unindented) to
/// the `tasks` block, indented like the tasks already there. Errors if a task
/// of that name exists.
pub fn add_task_text(kdl: &str, name: &str, text: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let tasks = doc.get_mut("tasks").ok_or("config missing 'tasks' block")?.ensure_children();
    if tasks.nodes().iter().any(|n| n.name().value() == "task" && first_arg(n) == Some(name)) {
        return Err(format!("task '{name}' already exists"));
    }
    push_snippet(tasks, text, 4)?;
    Ok(doc.to_string())
}

/// Like [`add_backup_snippet`], but appends to the task itself (for `before`, `schedule`, ...).
pub fn add_task_snippet(kdl: &str, task_name: &str, snippet: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    push_snippet(task.ensure_children(), snippet, 8)?;
    Ok(doc.to_string())
}

/// Sets a backup's `password-profile`, or removes it with `None`.
pub fn set_backup_password_profile(kdl: &str, task_name: &str, profile: Option<&str>) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let backup = find_backup(task, task_name)?;
    upsert_or_remove_child(backup.ensure_children(), "password-profile", profile);
    Ok(doc.to_string())
}

pub fn remove_call(kdl: &str, task_name: &str, index: usize) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = task.ensure_children();
    let doc_idx = children
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name().value() == "calls")
        .nth(index)
        .map(|(i, _)| i)
        .ok_or_else(|| format!("call at index {index} not found"))?;
    children.nodes_mut().remove(doc_idx);
    Ok(doc.to_string())
}

pub fn move_call_up(kdl: &str, task_name: &str, index: usize) -> Result<String, String> {
    if index == 0 {
        return Ok(kdl.to_string());
    }
    swap_calls(kdl, task_name, index - 1, index)
}

pub fn move_call_down(kdl: &str, task_name: &str, index: usize) -> Result<String, String> {
    match swap_calls(kdl, task_name, index, index + 1) {
        Ok(result) => Ok(result),
        Err(e) if e.contains("call at index") && e.contains("not found") => Ok(kdl.to_string()),
        Err(e) => Err(e),
    }
}

pub fn set_default_task(kdl: &str, name: &str) -> Result<String, String> {
    let mut doc = parse(kdl)?;

    let task_exists = doc
        .get("tasks")
        .and_then(|t| t.children())
        .map(|c| {
            c.nodes()
                .iter()
                .any(|n| n.name().value() == "task" && first_arg(n) == Some(name))
        })
        .unwrap_or(false);

    if !task_exists {
        return Err(format!("task '{name}' not found"));
    }

    let node = doc
        .get_mut("default-task")
        .ok_or("config missing 'default-task' node")?;
    let entry = node
        .entries_mut()
        .iter_mut()
        .find(|e| e.name().is_none())
        .ok_or("'default-task' node has no value")?;
    *entry = str_entry(name);

    Ok(doc.to_string())
}

fn swap_calls(kdl: &str, task_name: &str, a: usize, b: usize) -> Result<String, String> {
    let mut doc = parse(kdl)?;
    let task = find_task(&mut doc, task_name)?;
    let children = task.ensure_children();
    let positions: Vec<usize> = children
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name().value() == "calls")
        .map(|(i, _)| i)
        .collect();
    let pos_a = *positions.get(a).ok_or_else(|| format!("call at index {a} not found"))?;
    let pos_b = *positions.get(b).ok_or_else(|| format!("call at index {b} not found"))?;
    children.nodes_mut().swap(pos_a, pos_b);
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_paused_and_resumed_without_duplicating_the_node() {
        let kdl = "default-task \"a\"\ntasks {\n    task \"a\" {\n        backup {\n            repo \"/r\"\n            directory \"/d\"\n        }\n    }\n}\n";
        let paused = set_task_paused(kdl, "a", true).unwrap();
        assert!(paused.contains("paused #true"));
        assert_eq!(set_task_paused(&paused, "a", true).unwrap().matches("paused").count(), 1);
        assert!(!set_task_paused(&paused, "a", false).unwrap().contains("paused"));
        assert!(set_task_paused(kdl, "nope", true).is_err());
    }

    #[test]
    fn a_first_folder_becomes_the_directory_and_later_ones_are_included() {
        let kdl = "default-task \"a\"\ntasks {\n    task \"a\" {\n        backup {\n            repo \"/r\"\n        }\n    }\n}\n";
        let one = add_source_folder(kdl, "a", "$HOME/Docs").unwrap();
        assert!(one.contains("directory \"$HOME/Docs\""));
        let two = add_source_folder(&one, "a", "$HOME/Pics").unwrap();
        assert!(two.contains("include \"$HOME/Pics\""));
        // Adding it again changes nothing.
        assert_eq!(add_source_folder(&two, "a", "$HOME/Pics").unwrap(), two);
        assert_eq!(add_source_folder(&two, "a", "$HOME/Docs").unwrap(), two);
    }

    #[test]
    fn a_folder_is_changed_in_place_and_keeps_its_kind() {
        let kdl = "default-task \"a\"\ntasks {\n    task \"a\" {\n        backup {\n            repo \"/r\"\n            directory \"/d\"\n            include \"/i\"\n        }\n    }\n}\n";
        let changed = replace_source_folder(kdl, "a", "/d", "/new").unwrap();
        assert!(changed.contains("directory \"/new\"") && changed.contains("include \"/i\""));
        assert!(!changed.contains("\"/d\""));
        assert!(replace_source_folder(kdl, "a", "/d", "/i").is_err(), "already listed");
        assert!(replace_source_folder(kdl, "a", "/missing", "/x").is_err());
    }

    #[test]
    fn a_folder_is_removed_wherever_it_is_listed() {
        let kdl = "default-task \"a\"\ntasks {\n    task \"a\" {\n        backup {\n            repo \"/r\"\n            directory \"/d\"\n            include \"/i\"\n        }\n    }\n}\n";
        let no_include = remove_source_folder(kdl, "a", "/i").unwrap();
        assert!(!no_include.contains("/i\""));
        let none = remove_source_folder(&no_include, "a", "/d").unwrap();
        assert!(!none.contains("directory"));
        assert!(remove_source_folder(&none, "a", "/d").is_err());
    }

    const BASE_KDL: &str = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            directory "/tmp"
        }
    }
}
"#;

    #[test]
    fn backup_task_names_skips_calls_only_tasks() {
        let kdl = r#"default-task "all"
tasks {
    task "docs" {
        backup {
            repo "/tmp/docs"
        }
    }
    task "all" {
        calls "docs"
    }
}
"#;
        assert_eq!(backup_task_names(kdl).unwrap(), vec!["docs".to_string()]);
    }

    #[test]
    fn add_task_appends_new_task() {
        let result = add_task(
            BASE_KDL,
            TaskSpec {
                name: "photos".to_string(),
                repo: Some("/tmp/photos".to_string()),
                directory: Some("/home/user/Photos".to_string()),
                exclude_file: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"task "photos""#));
        assert!(result.contains(r#"repo "/tmp/photos""#));
        assert!(result.contains(r#"directory "/home/user/Photos""#));
        assert!(result.contains(r#"task "backup""#));
    }

    #[test]
    fn add_task_includes_exclude_file_when_provided() {
        let result = add_task(
            BASE_KDL,
            TaskSpec {
                name: "docs".to_string(),
                repo: Some("/tmp/docs".to_string()),
                directory: None,
                exclude_file: Some("/home/user/.vivoexclude".to_string()),
            },
        )
        .unwrap();
        assert!(result.contains(r#"exclude-file "/home/user/.vivoexclude""#));
    }

    #[test]
    fn add_task_rejects_duplicate_name() {
        let err = add_task(
            BASE_KDL,
            TaskSpec {
                name: "backup".to_string(),
                repo: Some("/tmp/other".to_string()),
                directory: None,
                exclude_file: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("already exists"));
    }

    #[test]
    fn add_task_without_repo_creates_no_backup_block() {
        let result = add_task(
            BASE_KDL,
            TaskSpec {
                name: "orchestrator".to_string(),
                repo: None,
                directory: None,
                exclude_file: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"task "orchestrator""#));
        // No backup block should be created for the orchestrator task
        let orchestrator_start = result.find(r#"task "orchestrator""#).unwrap();
        assert!(!result[orchestrator_start..].contains("backup {"));
    }

    const TWO_TASKS_KDL: &str = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/r1"
            directory "/tmp"
        }
    }
    task "photos" {
        backup {
            repo "/tmp/r2"
            directory "/tmp"
        }
    }
}
"#;

    #[test]
    fn remove_task_removes_non_default_task() {
        let result = remove_task(TWO_TASKS_KDL, "photos").unwrap();
        assert!(!result.contains(r#"task "photos""#));
        assert!(result.contains(r#"task "backup""#));
    }

    #[test]
    fn remove_task_rejects_default_task() {
        let err = remove_task(TWO_TASKS_KDL, "backup").unwrap_err();
        assert!(err.contains("default"));
    }

    #[test]
    fn remove_task_rejects_only_task() {
        let single_non_default = r#"default-task "main"
tasks {
    task "photos" {
        backup { repo "/tmp/r" }
    }
}
"#;
        let err = remove_task(single_non_default, "photos").unwrap_err();
        assert!(err.contains("only task"));
    }

    #[test]
    fn remove_task_errors_when_not_found() {
        let err = remove_task(TWO_TASKS_KDL, "nonexistent").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn add_remote_appends_remote_to_backup_block() {
        let result = add_remote(
            BASE_KDL,
            "backup",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "rustfs".to_string(),
                mc_max_workers: None,
                mc_limit_upload: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"remote "rustfs:http://nas:9000/bucket""#));
        assert!(result.contains(r#"credentials "rustfs""#));
    }

    #[test]
    fn add_remote_rejects_duplicate_url() {
        let with_remote = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            remote "s3:http://example.com/b" {
                credentials "aws"
            }
        }
    }
}
"#;
        let err = add_remote(
            with_remote,
            "backup",
            RemoteSpec {
                url: "s3:http://example.com/b".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: None,
                mc_limit_upload: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("already exists"));
    }

    #[test]
    fn add_remote_errors_when_task_not_found() {
        let err = add_remote(
            BASE_KDL,
            "nonexistent",
            RemoteSpec { url: "s3:http://x".to_string(), credentials: "c".to_string(), mc_max_workers: None, mc_limit_upload: None },
        )
        .unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn add_remote_errors_when_no_backup_block() {
        let no_backup = r#"default-task "cmd"
tasks {
    task "cmd" {
        command "echo hi"
    }
}
"#;
        let err = add_remote(
            no_backup,
            "cmd",
            RemoteSpec { url: "s3:http://x".to_string(), credentials: "c".to_string(), mc_max_workers: None, mc_limit_upload: None },
        )
        .unwrap_err();
        assert!(err.contains("backup block"));
    }

    #[test]
    fn add_remote_writes_mc_max_workers_child() {
        let result = add_remote(
            BASE_KDL,
            "backup",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: Some(4),
                mc_limit_upload: None,
            },
        )
        .unwrap();
        assert!(result.contains("mc-max-workers"));
        assert!(result.contains("4"));
        assert!(!result.contains("mc-limit-upload"));
    }

    #[test]
    fn add_remote_writes_mc_limit_upload_child() {
        let result = add_remote(
            BASE_KDL,
            "backup",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: None,
                mc_limit_upload: Some("5MiB".to_string()),
            },
        )
        .unwrap();
        assert!(result.contains("mc-limit-upload"));
        assert!(result.contains(r#""5MiB""#));
        assert!(!result.contains("mc-max-workers"));
    }

    #[test]
    fn add_remote_writes_both_mc_fields() {
        let result = add_remote(
            BASE_KDL,
            "backup",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: Some(2),
                mc_limit_upload: Some("10MiB".to_string()),
            },
        )
        .unwrap();
        assert!(result.contains("mc-max-workers"));
        assert!(result.contains("mc-limit-upload"));
        assert!(result.contains(r#""10MiB""#));
    }

    const WITH_CALLS_KDL: &str = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            directory "/tmp"
        }
    }
    task "secondary" {
        calls "backup"
    }
}
"#;

    #[test]
    fn edit_task_updates_fields() {
        let result = edit_task(
            BASE_KDL,
            "backup",
            EditTaskSpec {
                name: "backup".to_string(),
                description: Some("my backup".to_string()),
                repo: Some("/new/repo".to_string()),
                directory: Some("/new/dir".to_string()),
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"description "my backup""#));
        assert!(result.contains(r#"repo "/new/repo""#));
        assert!(result.contains(r#"directory "/new/dir""#));
    }

    #[test]
    fn edit_task_renames_and_updates_references() {
        let result = edit_task(
            WITH_CALLS_KDL,
            "backup",
            EditTaskSpec {
                name: "main".to_string(),
                description: None,
                repo: Some("/tmp/repo".to_string()),
                directory: Some("/tmp".to_string()),
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"default-task "main""#));
        assert!(result.contains(r#"task "main""#));
        assert!(!result.contains(r#"task "backup""#));
        assert!(result.contains(r#"calls "main""#));
        assert!(!result.contains(r#"calls "backup""#));
    }

    #[test]
    fn edit_task_removes_optional_field_when_none() {
        let with_dir = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            directory "/tmp"
        }
    }
}
"#;
        let result = edit_task(
            with_dir,
            "backup",
            EditTaskSpec {
                name: "backup".to_string(),
                description: None,
                repo: Some("/tmp/repo".to_string()),
                directory: None,
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        assert!(!result.contains("directory"));
        assert!(result.contains(r#"repo "/tmp/repo""#));
    }

    #[test]
    fn edit_task_errors_on_duplicate_name() {
        let err = edit_task(
            TWO_TASKS_KDL,
            "photos",
            EditTaskSpec {
                name: "backup".to_string(),
                description: None,
                repo: Some("/tmp/r2".to_string()),
                directory: None,
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("already exists"));
    }

    #[test]
    fn edit_task_errors_on_empty_name() {
        let err = edit_task(
            BASE_KDL,
            "backup",
            EditTaskSpec {
                name: String::new(),
                description: None,
                repo: Some("/tmp/repo".to_string()),
                directory: None,
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("cannot be empty"));
    }

    #[test]
    fn edit_task_skips_backup_fields_when_repo_is_none() {
        let cmd_only = r#"default-task "cmd"
tasks {
    task "cmd" {
        command "echo hi"
    }
}
"#;
        let result = edit_task(
            cmd_only,
            "cmd",
            EditTaskSpec {
                name: "cmd".to_string(),
                description: Some("a command task".to_string()),
                repo: None,
                directory: None,
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"description "a command task""#));
        assert!(!result.contains("backup"));
    }

    #[test]
    fn edit_task_renames_non_default_task_leaves_default_task_unchanged() {
        let result = edit_task(
            WITH_CALLS_KDL,
            "secondary",
            EditTaskSpec {
                name: "mirror".to_string(),
                description: None,
                repo: None,
                directory: None,
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"default-task "backup""#));
        assert!(result.contains(r#"task "mirror""#));
        assert!(!result.contains(r#"task "secondary""#));
    }

    const WITH_REMOTE_KDL: &str = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            remote "s3:http://example.com/b" {
                credentials "aws"
            }
        }
    }
}
"#;

    #[test]
    fn remove_remote_removes_by_url() {
        let result = remove_remote(WITH_REMOTE_KDL, "backup", "s3:http://example.com/b").unwrap();
        assert!(!result.contains(r#"remote "s3:http://example.com/b""#));
        assert!(result.contains(r#"task "backup""#));
    }

    #[test]
    fn remove_remote_errors_when_url_not_found() {
        let err = remove_remote(WITH_REMOTE_KDL, "backup", "s3:http://other.com/b").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn remove_remote_errors_when_task_not_found() {
        let err = remove_remote(WITH_REMOTE_KDL, "ghost", "s3:http://example.com/b").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn edit_task_preserves_remote_order_when_updating_directory() {
        let kdl_with_dir_and_remote = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            directory "/old/dir"
            remote "s3:http://example.com/b" {
                credentials "aws"
            }
        }
    }
}
"#;
        let result = edit_task(
            kdl_with_dir_and_remote,
            "backup",
            EditTaskSpec {
                name: "backup".to_string(),
                description: None,
                repo: Some("/tmp/repo".to_string()),
                directory: Some("/new/dir".to_string()),
                exclude_file: None,
                files_from: None,
            },
        )
        .unwrap();
        let dir_pos = result.find("directory").unwrap();
        let remote_pos = result.find("remote").unwrap();
        assert!(
            dir_pos < remote_pos,
            "directory should precede remote in output"
        );
    }

    #[test]
    fn edit_remote_updates_url_and_credentials() {
        let result = edit_remote(
            WITH_REMOTE_KDL,
            "backup",
            "s3:http://example.com/b",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "local".to_string(),
                mc_max_workers: None,
                mc_limit_upload: None,
            },
        )
        .unwrap();
        assert!(result.contains(r#"remote "rustfs:http://nas:9000/bucket""#));
        assert!(result.contains(r#"credentials "local""#));
        assert!(!result.contains(r#"remote "s3:http://example.com/b""#));
        assert!(!result.contains(r#"credentials "aws""#));
    }

    #[test]
    fn edit_remote_errors_when_url_not_found() {
        let err = edit_remote(
            WITH_REMOTE_KDL,
            "backup",
            "s3:http://other.com/b",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "local".to_string(),
                mc_max_workers: None,
                mc_limit_upload: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn edit_remote_errors_when_task_not_found() {
        let err = edit_remote(
            WITH_REMOTE_KDL,
            "ghost",
            "s3:http://example.com/b",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "local".to_string(),
                mc_max_workers: None,
                mc_limit_upload: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn edit_remote_errors_on_empty_url() {
        let err = edit_remote(
            WITH_REMOTE_KDL,
            "backup",
            "s3:http://example.com/b",
            RemoteSpec { url: String::new(), credentials: "aws".to_string(), mc_max_workers: None, mc_limit_upload: None },
        )
        .unwrap_err();
        assert!(err.contains("cannot be empty"));
    }

    #[test]
    fn edit_remote_errors_when_no_backup_block() {
        let no_backup = r#"default-task "cmd"
tasks {
    task "cmd" {
        command "echo hi"
    }
}
"#;
        let err = edit_remote(
            no_backup,
            "cmd",
            "s3:http://x",
            RemoteSpec { url: "s3:http://x".to_string(), credentials: "c".to_string(), mc_max_workers: None, mc_limit_upload: None },
        )
        .unwrap_err();
        assert!(err.contains("backup block"));
    }

    const WITH_RUSTFS_MC_KDL: &str = r#"default-task "backup"
tasks {
    task "backup" {
        backup {
            repo "/tmp/repo"
            remote "rustfs:http://nas:9000/bucket" {
                credentials "aws"
                mc-max-workers 2
                mc-limit-upload "5MiB"
            }
        }
    }
}
"#;

    #[test]
    fn edit_remote_adds_mc_max_workers_when_set() {
        let result = edit_remote(
            WITH_REMOTE_KDL,
            "backup",
            "s3:http://example.com/b",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: Some(4),
                mc_limit_upload: None,
            },
        )
        .unwrap();
        assert!(result.contains("mc-max-workers"));
        assert!(result.contains("4"));
    }

    #[test]
    fn edit_remote_removes_mc_max_workers_when_none() {
        let result = edit_remote(
            WITH_RUSTFS_MC_KDL,
            "backup",
            "rustfs:http://nas:9000/bucket",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: None,
                mc_limit_upload: Some("5MiB".to_string()),
            },
        )
        .unwrap();
        assert!(!result.contains("mc-max-workers"));
        assert!(result.contains("mc-limit-upload"));
    }

    #[test]
    fn edit_remote_removes_mc_limit_upload_when_none() {
        let result = edit_remote(
            WITH_RUSTFS_MC_KDL,
            "backup",
            "rustfs:http://nas:9000/bucket",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: Some(2),
                mc_limit_upload: None,
            },
        )
        .unwrap();
        assert!(!result.contains("mc-limit-upload"));
        assert!(result.contains("mc-max-workers"));
    }

    #[test]
    fn edit_remote_updates_mc_fields() {
        let result = edit_remote(
            WITH_RUSTFS_MC_KDL,
            "backup",
            "rustfs:http://nas:9000/bucket",
            RemoteSpec {
                url: "rustfs:http://nas:9000/bucket".to_string(),
                credentials: "aws".to_string(),
                mc_max_workers: Some(8),
                mc_limit_upload: Some("20MiB".to_string()),
            },
        )
        .unwrap();
        assert!(result.contains("8"));
        assert!(result.contains(r#""20MiB""#));
    }

    const MULTI_CALLS_KDL: &str = r#"default-task "main"
tasks {
    task "main" {
        calls "alpha"
        calls "beta"
        calls "gamma"
    }
    task "alpha" {
        command "echo alpha"
    }
    task "beta" {
        command "echo beta"
    }
    task "gamma" {
        command "echo gamma"
    }
}
"#;

    #[test]
    fn add_call_appends_call_node() {
        let result = add_call(WITH_CALLS_KDL, "backup", "secondary").unwrap();
        assert!(result.contains(r#"calls "secondary""#));
    }

    #[test]
    fn add_call_rejects_duplicate() {
        let err = add_call(WITH_CALLS_KDL, "secondary", "backup").unwrap_err();
        assert!(err.contains("already"));
    }

    #[test]
    fn add_call_errors_when_task_not_found() {
        let err = add_call(WITH_CALLS_KDL, "ghost", "backup").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn remove_call_removes_by_index() {
        let result = remove_call(MULTI_CALLS_KDL, "main", 1).unwrap();
        assert!(!result.contains(r#"calls "beta""#));
        assert!(result.contains(r#"calls "alpha""#));
        assert!(result.contains(r#"calls "gamma""#));
    }

    #[test]
    fn remove_call_errors_on_out_of_range_index() {
        let err = remove_call(MULTI_CALLS_KDL, "main", 99).unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn move_call_up_swaps_with_predecessor() {
        let result = move_call_up(MULTI_CALLS_KDL, "main", 1).unwrap();
        let beta_pos = result.find(r#"calls "beta""#).unwrap();
        let alpha_pos = result.find(r#"calls "alpha""#).unwrap();
        assert!(beta_pos < alpha_pos, "beta should precede alpha after moving index 1 up");
    }

    #[test]
    fn move_call_up_noop_at_index_zero() {
        let result = move_call_up(MULTI_CALLS_KDL, "main", 0).unwrap();
        assert_eq!(result, MULTI_CALLS_KDL);
    }

    #[test]
    fn move_call_down_swaps_with_successor() {
        let result = move_call_down(MULTI_CALLS_KDL, "main", 1).unwrap();
        let beta_pos = result.find(r#"calls "beta""#).unwrap();
        let gamma_pos = result.find(r#"calls "gamma""#).unwrap();
        assert!(beta_pos > gamma_pos, "gamma should precede beta after moving index 1 down");
    }

    #[test]
    fn move_call_down_noop_at_last_index() {
        let result = move_call_down(MULTI_CALLS_KDL, "main", 2).unwrap();
        assert_eq!(result, MULTI_CALLS_KDL);
    }

    #[test]
    fn set_default_task_updates_node() {
        let result = set_default_task(TWO_TASKS_KDL, "photos").unwrap();
        assert!(result.contains(r#"default-task "photos""#));
        assert!(!result.contains(r#"default-task "backup""#));
    }

    #[test]
    fn set_default_task_errors_when_task_not_found() {
        let err = set_default_task(TWO_TASKS_KDL, "nonexistent").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn set_task_schedule_adds_replaces_and_removes() {
        let kdl = "default-task \"t\"\ntasks {\n    task \"t\" {\n        backup {\n            repo \"/r\"\n            directory \"/d\"\n        }\n    }\n}\n";
        let added = set_task_schedule(kdl, "t", Some("weekly sun 03:00")).unwrap();
        assert!(added.contains(r#"schedule "weekly sun 03:00""#));
        let changed = set_task_schedule(&added, "t", Some("daily 02:00")).unwrap();
        assert!(changed.contains(r#"schedule "daily 02:00""#) && !changed.contains("weekly"));
        assert_eq!(changed.matches("schedule").count(), 1);
        let removed = set_task_schedule(&changed, "t", None).unwrap();
        assert!(!removed.contains("schedule"));
        // the rest of the task survives, and the result still parses as config
        assert!(removed.contains(r#"directory "/d""#));
        assert!(crate::BackupConfig::parse("t", &changed).is_ok());
    }

    #[test]
    fn set_task_schedule_rejects_bad_input() {
        let kdl = "default-task \"t\"\ntasks {\n    task \"t\" {\n    }\n}\n";
        assert!(set_task_schedule(kdl, "t", Some("sometimes")).is_err());
        assert!(set_task_schedule(kdl, "missing", Some("daily 02:00")).unwrap_err().contains("not found"));
    }

    #[test]
    fn edit_remote_keeps_limit_upload_and_recovery() {
        let kdl = "default-task \"t\"\ntasks {\n    task \"t\" {\n        backup {\n            repo \"/r\"\n            remote \"rustfs:http://h/b\" {\n                credentials \"old\"\n                limit-upload \"20MiB\"\n                recovery false\n            }\n        }\n    }\n}\n";
        let out = edit_remote(
            kdl,
            "t",
            "rustfs:http://h/b",
            RemoteSpec { url: "rustfs:http://h/b".into(), credentials: "new".into(), mc_max_workers: Some(2), mc_limit_upload: None },
        )
        .unwrap();
        assert!(out.contains(r#"limit-upload "20MiB""#) && out.contains("recovery false"), "{out}");
        assert!(out.contains(r#"credentials "new""#));
        assert!(crate::BackupConfig::parse("t", &out).is_ok());
    }

    #[test]
    fn set_backup_password_profile_adds_changes_and_removes() {
        let kdl = "default-task \"t\"\ntasks {\n    task \"t\" {\n        backup {\n            repo \"/r\"\n            directory \"/d\"\n        }\n    }\n}\n";
        let added = set_backup_password_profile(kdl, "t", Some("photos")).unwrap();
        assert!(added.contains(r#"password-profile "photos""#));
        let changed = set_backup_password_profile(&added, "t", Some("media")).unwrap();
        assert!(changed.contains(r#"password-profile "media""#) && !changed.contains("photos"));
        let removed = set_backup_password_profile(&changed, "t", None).unwrap();
        assert!(!removed.contains("password-profile") && removed.contains(r#"directory "/d""#));
        assert!(crate::BackupConfig::parse("t", &changed).is_ok());

        let calls_only = "default-task \"t\"\ntasks {\n    task \"t\" {\n    }\n}\n";
        assert!(set_backup_password_profile(calls_only, "t", Some("x")).unwrap_err().contains("no backup block"));
        assert!(set_backup_password_profile(kdl, "nope", Some("x")).unwrap_err().contains("not found"));
    }

    #[test]
    fn suggested_repo_goes_beside_the_existing_ones() {
        let existing = ["/Users/me/.restic/repo/sync", "b2:bucket:path", "/Users/me/.restic/repo/filecabinet"];
        assert_eq!(suggest_repo_path(&existing, "photos"), "/Users/me/.restic/repo/photos");
        assert_eq!(suggest_repo_path(&["$HOME/.restic/repo/sync"], "My Photos"), "$HOME/.restic/repo/my-photos");
    }

    #[test]
    fn suggested_repo_falls_back_to_the_default_location() {
        assert_eq!(suggest_repo_path(&[], "photos"), "$HOME/.local/share/restic/photos");
        // remote-only or root-level repos don't set a convention
        assert_eq!(suggest_repo_path(&["s3:http://h/b", "b2:x:y"], "photos"), "$HOME/.local/share/restic/photos");
        assert_eq!(suggest_repo_path(&["/main"], "photos"), "$HOME/.local/share/restic/photos");
    }

    #[test]
    fn suggested_repo_never_reuses_an_existing_repository() {
        let existing = ["/r/photos", "/r/photos-2/"];
        assert_eq!(suggest_repo_path(&existing, "photos"), "/r/photos-3");
        assert_eq!(suggest_repo_path(&["/r/photos/"], "Photos"), "/r/photos-2");
    }

    const PHOTOS: &str = "default-task \"t\"\ntasks {\n    task \"t\" {\n        backup {\n            repo \"/r\"\n            directory \"$HOME/Pictures\"\n        }\n    }\n}\n";

    fn parsed(kdl: &str) -> crate::BackupConfig {
        crate::BackupConfig::parse("t", kdl).unwrap()
    }

    #[test]
    fn add_and_remove_backup_nodes() {
        let with = add_backup_node(PHOTOS, "t", "include", "$HOME/Movies").unwrap();
        let with = add_backup_node(&with, "t", "include", "$HOME/Raw").unwrap();
        let with = add_backup_node(&with, "t", "exclude", "**/*.tmp").unwrap();
        // adding the same one again changes nothing
        assert_eq!(add_backup_node(&with, "t", "include", "$HOME/Movies").unwrap(), with);

        let cfg = parsed(&with);
        let backup = cfg.tasks[0].backup().unwrap();
        assert_eq!(backup.include(), ["$HOME/Movies", "$HOME/Raw"]);
        assert_eq!(backup.exclude(), ["**/*.tmp"]);
        assert_eq!(backup.directory(), Some("$HOME/Pictures"), "the rest of the backup is untouched");

        let without = remove_backup_node(&with, "t", "include", "$HOME/Movies").unwrap();
        assert_eq!(parsed(&without).tasks[0].backup().unwrap().include(), ["$HOME/Raw"]);
        assert!(remove_backup_node(&without, "t", "include", "$HOME/Movies").unwrap_err().contains("no include"));
        // a value is only removed from the node type it was added under
        assert!(remove_backup_node(&without, "t", "exclude", "$HOME/Raw").is_err());

        assert!(add_backup_node(PHOTOS, "t", "include", "  ").is_err());
        assert!(add_backup_node(PHOTOS, "nope", "include", "/x").unwrap_err().contains("not found"));
    }

    #[test]
    fn set_backup_directory_changes_and_removes() {
        let moved = set_backup_directory(PHOTOS, "t", Some("$HOME/Movies")).unwrap();
        assert_eq!(parsed(&moved).tasks[0].backup().unwrap().directory(), Some("$HOME/Movies"));
        let gone = set_backup_directory(&moved, "t", None).unwrap();
        assert_eq!(parsed(&gone).tasks[0].backup().unwrap().directory(), None);
    }

    #[test]
    fn add_backup_snippet_appends_whole_blocks() {
        let out = add_backup_snippet(PHOTOS, "t", "steps {\n    check { every \"weekly\"; subset \"5%\" }\n}\nexclude \"**/*.tmp\"").unwrap();
        let cfg = parsed(&out);
        let backup = cfg.tasks[0].backup().unwrap();
        assert_eq!(backup.steps().summary().as_deref(), Some("check weekly (5%)"));
        assert_eq!(backup.exclude(), ["**/*.tmp"]);
        assert!(add_backup_snippet(PHOTOS, "t", "steps {").unwrap_err().contains("invalid KDL snippet"));

        // it reads as if written by hand: indented like its neighbours, closing braces intact
        let expected = "            directory \"$HOME/Pictures\"\n            steps {\n                check { every \"weekly\"; subset \"5%\" }\n            }\n            exclude \"**/*.tmp\"\n        }\n";
        assert!(out.contains(expected), "{out}");
    }
}
