//! The configuration as data, for programs that edit it (`vivo config show --json`).
//!
//! Like the status report, the JSON shape is a contract (the tray app reads it): add
//! fields freely, but changing or removing one means bumping [`SCHEMA`]. It holds
//! names of credential profiles, never their values.

use serde::Serialize;

use crate::backup_config::BackupConfig;

/// Version of the JSON document.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Serialize)]
pub struct Settings {
    pub schema: u32,
    pub vivo_version: &'static str,
    pub default_task: String,
    pub tasks: Vec<TaskSettings>,
    /// Names of the credential profiles in the secrets; `None` when the secrets could not be read.
    pub credential_profiles: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct TaskSettings {
    pub name: String,
    pub description: Option<String>,
    /// `false` for a task that only runs others (`calls`): it has no folders or repository to edit.
    pub has_backup: bool,
    pub repo: Option<String>,
    /// The `directory` followed by each `include`, as written in the config.
    pub folders: Vec<String>,
    pub exclude: Vec<String>,
    /// `daily 03:00` or `weekly mon 03:00`.
    pub schedule: Option<String>,
    /// Not scheduled and skipped by groups until resumed.
    pub paused: bool,
    pub remotes: Vec<RemoteSettings>,
    pub calls: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RemoteSettings {
    pub url: String,
    pub credentials: String,
}

pub fn build(config: &BackupConfig, credential_profiles: Option<Vec<String>>) -> Settings {
    let tasks = config
        .tasks
        .iter()
        .map(|task| {
            let backup = task.backup();
            TaskSettings {
                name: task.name.clone(),
                description: task.description().map(String::from),
                has_backup: backup.is_some(),
                repo: backup.map(|b| b.repo().to_string()),
                folders: backup.map_or_else(Vec::new, |b| b.source_folders().into_iter().map(String::from).collect()),
                exclude: backup.map_or_else(Vec::new, |b| b.exclude().to_vec()),
                schedule: task.schedule().map(|w| w.to_string()),
                paused: task.paused(),
                remotes: task
                    .backup_remotes()
                    .into_iter()
                    .map(|(url, credentials)| RemoteSettings { url: url.to_string(), credentials: credentials.to_string() })
                    .collect(),
                calls: task.call_names().to_vec(),
            }
        })
        .collect();
    Settings {
        schema: SCHEMA,
        vivo_version: env!("CARGO_PKG_VERSION"),
        default_task: config.default_task.clone(),
        tasks,
        credential_profiles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_lists_folders_schedule_and_remotes() {
        let kdl = r#"default-task "a"
tasks {
    task "a" {
        schedule "daily 03:00"
        paused #true
        backup {
            repo "/r"
            directory "/d"
            include "/i"
            exclude "*.tmp"
            remote "s3:https://h/b" {
                credentials "aws"
            }
        }
    }
    task "all" {
        calls "a"
    }
}
"#;
        let config = BackupConfig::parse("t.kdl", kdl).unwrap();
        let s = build(&config, Some(vec!["aws".into()]));
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["tasks"][0]["folders"], serde_json::json!(["/d", "/i"]));
        assert_eq!(json["tasks"][0]["schedule"], "daily 03:00");
        assert_eq!(json["tasks"][0]["paused"], true);
        assert_eq!(json["tasks"][1]["paused"], false);
        assert_eq!(json["tasks"][0]["remotes"][0]["credentials"], "aws");
        assert_eq!(json["tasks"][1]["has_backup"], false);
        assert_eq!(json["credential_profiles"], serde_json::json!(["aws"]));
    }
}
