//! `rachi config`: RachiOS's own configuration files, read and changed by key.

use std::path::PathBuf;

use clap::Subcommand;
use rachi_agent::{AgentError, DryRunFlag, Report, output_schema};
use rachi_config::{Applied, Config, Difference, Entry, Issue};
use rachi_paths::UserPaths;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::Environment;

#[derive(Subcommand)]
pub enum Command {
    /// Print the value of a key, of a table or of a whole file
    Get { key: String },
    /// Set a key in the user's layer
    Set {
        key: String,
        value: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Check every configuration file against its schema
    Validate,
    /// Show where the user's layer differs from the defaults
    Diff,
    /// Drop a key, or everything, from the user's layer
    Reset {
        key: Option<String>,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

/// What `rachi config validate` prints.
#[derive(Serialize, JsonSchema)]
struct Validation {
    issues: Vec<Issue>,
}

/// What `rachi config diff` prints.
#[derive(Serialize, JsonSchema)]
struct Differences {
    differences: Vec<Difference>,
}

/// A system service has no `HOME`; the user it runs as still has a home.
pub(crate) fn home_in_user_database(environment: &Environment) -> Option<PathBuf> {
    let mut host = environment.reader();
    let database = host.read(&environment.system.user_database()).ok()??;
    rachi_paths::home_in_database(&String::from_utf8_lossy(&database), host.effective_uid())
}

pub(crate) fn configuration(environment: &Environment) -> Result<Config, AgentError> {
    let user =
        UserPaths::from_env_or_home(|| home_in_user_database(environment)).ok_or_else(|| {
            AgentError::internal(
                "neither HOME nor XDG_CONFIG_HOME says where the user's configuration is, and \
                 the local user database names no home directory for this user",
            )
        })?;
    Ok(Config::new(&user, &environment.system))
}

fn printed<Data: Serialize>(data: &Data) -> Result<Value, AgentError> {
    serde_json::to_value(data).map_err(AgentError::internal)
}

fn entry_text(entry: &Entry) -> String {
    match &entry.value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn applied_text(applied: &Applied) -> String {
    if applied.changes.is_empty() {
        return "nothing to change".to_owned();
    }
    let verb = if applied.dry_run {
        "would change"
    } else {
        "changed"
    };
    applied
        .changes
        .iter()
        .map(|change| {
            format!(
                "{verb} {}: {} -> {}",
                change.key, change.before, change.after
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn issues_text(issues: &[Issue]) -> String {
    if issues.is_empty() {
        return "the configuration is valid".to_owned();
    }
    issues
        .iter()
        .map(|issue| {
            let layer = printed(&issue.layer)
                .ok()
                .and_then(|layer| layer.as_str().map(str::to_owned))
                .unwrap_or_default();
            match &issue.key {
                Some(key) => format!("{layer} {}: {key}: {}", issue.file, issue.message),
                None => format!("{layer} {}: {}", issue.file, issue.message),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn differences_text(differences: &[Difference]) -> String {
    differences
        .iter()
        .map(|difference| {
            format!(
                "{}: {} -> {}",
                difference.key, difference.default, difference.user
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn found(data: Value, text: String, problems: bool) -> Report<Value> {
    if problems {
        Report::problems(data, text)
    } else {
        Report::ok(data, text)
    }
}

pub fn run(command: &Command, environment: &Environment) -> Result<Report<Value>, AgentError> {
    let config = configuration(environment)?;
    match command {
        Command::Get { key } => {
            let entry = config.get(key)?;
            Ok(Report::ok(printed(&entry)?, entry_text(&entry)))
        }
        Command::Set {
            key,
            value,
            dry_run,
        } => {
            let applied = config.set(key, value, dry_run.dry_run)?;
            Ok(Report::ok(printed(&applied)?, applied_text(&applied)))
        }
        Command::Reset { key, dry_run } => {
            let applied = config.reset(key.as_deref(), dry_run.dry_run)?;
            Ok(Report::ok(printed(&applied)?, applied_text(&applied)))
        }
        Command::Validate => {
            let issues = config.validate();
            let text = issues_text(&issues);
            let problems = !issues.is_empty();
            Ok(found(printed(&Validation { issues })?, text, problems))
        }
        Command::Diff => {
            let differences = config.diff()?;
            let text = differences_text(&differences);
            let problems = !differences.is_empty();
            Ok(found(
                printed(&Differences { differences })?,
                text,
                problems,
            ))
        }
    }
}

/// The schema of every configuration file and of what each command prints.
pub fn schema() -> Result<Value, AgentError> {
    Ok(json!({
        "files": rachi_config::file_schemas(),
        "commands": {
            "get": output_schema::<Entry>(),
            "set": output_schema::<Applied>(),
            "reset": output_schema::<Applied>(),
            "validate": output_schema::<Validation>(),
            "diff": output_schema::<Differences>(),
        },
    }))
}
