//! RachiOS's own configuration files: the defaults under the user's layer.
//!
//! A key is `<file>.<path>`: `snapshots.snapboot.home` is `home` of the table
//! `snapboot` in `snapshots.toml`. The defaults are the `Default` of the
//! file's type, so every key has one; the user's layer holds only what was
//! changed. Nothing here prints a path of the user's directory.

mod layers;
mod snapshots;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use rachi_agent::{AgentError, DetailField, ErrorSpec, ExitCode};
use rachi_paths::{SystemPaths, UserPaths};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use toml::{Table, Value};

pub use snapshots::{HomeMode, Snapboot, Snapshots};

/// The error ids of this crate; a binary adds them to its catalogue.
pub mod ids {
    use super::{DetailField, ErrorSpec, ExitCode};

    pub const CONFIG_INVALID: ErrorSpec = ErrorSpec {
        id: "config.invalid",
        code: ExitCode::ProblemsFound,
        summary: "A configuration file does not pass validation",
        details: &[DetailField::required(
            "issues",
            "The findings, each with layer, file, key and message",
        )],
    };

    pub const CONFIG_UNKNOWN_KEY: ErrorSpec = ErrorSpec {
        id: "config.unknown_key",
        code: ExitCode::InvalidInput,
        summary: "No configuration file has this key",
        details: &[
            DetailField::required("key", "The key as it was given"),
            DetailField::required("known", "Every key that can be read and set"),
        ],
    };
}

pub const ERRORS: &[ErrorSpec] = &[ids::CONFIG_INVALID, ids::CONFIG_UNKNOWN_KEY];

/// Where a value or a finding comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    /// Shipped with RachiOS.
    Default,
    /// The user's own file.
    User,
    /// A file of the machine, written by the installer or the administrator.
    System,
}

/// The value of a key as the layers give it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Entry {
    pub key: String,
    pub value: Json,
    /// `user` when the user's layer has the key or anything under it.
    pub layer: Layer,
}

/// One key whose value a `set` or a `reset` changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Change {
    pub key: String,
    pub before: Json,
    pub after: Json,
}

/// What a `set` or a `reset` did, or would do under `--dry-run`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Applied {
    pub dry_run: bool,
    pub changes: Vec<Change>,
}

/// A key the user's layer sets to something else than the default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Difference {
    pub key: String,
    pub default: Json,
    pub user: Json,
}

/// Something wrong in a configuration file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Issue {
    pub layer: Layer,
    /// The name of the file inside its layer's directory.
    pub file: String,
    /// The key at fault, when the finding is about one.
    pub key: Option<String>,
    /// Not localised.
    pub message: String,
}

struct FileSpec {
    name: &'static str,
    defaults: fn() -> Table,
    check: fn(Table) -> Result<(), String>,
    schema: fn() -> Json,
}

fn defaults_of<File: Default + Serialize>() -> Table {
    Table::try_from(File::default()).expect("a configuration type is a table of TOML values")
}

fn check_of<File: DeserializeOwned>(table: Table) -> Result<(), String> {
    table
        .try_into::<File>()
        .map(drop)
        .map_err(|cause| layers::one_line(&cause.to_string()))
}

const fn file<File>(name: &'static str) -> FileSpec
where
    File: Default + Serialize + DeserializeOwned + JsonSchema,
{
    FileSpec {
        name,
        defaults: defaults_of::<File>,
        check: check_of::<File>,
        schema: rachi_agent::output_schema::<File>,
    }
}

const FILES: &[FileSpec] = &[file::<Snapshots>("snapshots")];

/// The JSON Schema of every configuration file, by its name.
pub fn file_schemas() -> BTreeMap<&'static str, Json> {
    FILES
        .iter()
        .map(|spec| (spec.name, (spec.schema)()))
        .collect()
}

/// Every key that can be read and set, sorted.
pub fn known_keys() -> Vec<String> {
    let mut keys: Vec<String> = FILES
        .iter()
        .flat_map(|spec| layers::leaves(spec.name, &(spec.defaults)()))
        .map(|(key, _)| key)
        .collect();
    keys.sort();
    keys
}

/// The refusal of an operation that needs a valid configuration, such as the
/// commit of a transaction: exit code 4 with the findings in `details`.
pub fn invalid(issues: &[Issue]) -> AgentError {
    let first = issues
        .first()
        .map(|issue| format!(": {} ({})", issue.message, issue.file))
        .unwrap_or_default();
    AgentError::new(
        ids::CONFIG_INVALID,
        format!("The configuration has {} problem(s){first}", issues.len()),
    )
    .detail(
        "issues",
        serde_json::to_value(issues).expect("a finding holds only JSON values"),
    )
}

fn unknown_key(key: &str) -> AgentError {
    AgentError::new(
        ids::CONFIG_UNKNOWN_KEY,
        format!("No configuration file has the key `{key}`"),
    )
    .detail("key", key)
    .detail("known", known_keys())
}

struct Located<'key> {
    spec: &'static FileSpec,
    path: Vec<&'key str>,
    defaults: Table,
}

fn locate(key: &str) -> Result<Located<'_>, AgentError> {
    let mut segments = key.split('.');
    let name = segments.next().unwrap_or_default();
    let path: Vec<&str> = segments.collect();
    let spec = FILES
        .iter()
        .find(|spec| spec.name == name)
        .ok_or_else(|| unknown_key(key))?;
    let defaults = (spec.defaults)();
    if !path.is_empty() && layers::lookup(&defaults, &path).is_none() {
        return Err(unknown_key(key));
    }
    Ok(Located {
        spec,
        path,
        defaults,
    })
}

fn at(table: &Table, path: &[&str]) -> Option<Value> {
    if path.is_empty() {
        Some(Value::Table(table.clone()))
    } else {
        layers::lookup(table, path).cloned()
    }
}

/// The configuration of one user on one system.
#[derive(Clone, Debug)]
pub struct Config {
    user_dir: PathBuf,
    system_dir: PathBuf,
}

impl Config {
    pub fn new(user: &UserPaths, system: &SystemPaths) -> Self {
        Self::at(user.config_dir(), system.config_dir())
    }

    /// With the directories given outright: the user's layer and the
    /// machine's configuration.
    pub fn at(user_dir: impl Into<PathBuf>, system_dir: impl Into<PathBuf>) -> Self {
        Self {
            user_dir: user_dir.into(),
            system_dir: system_dir.into(),
        }
    }

    fn user_file(&self, spec: &FileSpec) -> PathBuf {
        self.user_dir.join(format!("{}.toml", spec.name))
    }

    fn user_issue(spec: &FileSpec, key: Option<String>, message: String) -> Issue {
        Issue {
            layer: Layer::User,
            file: format!("{}.toml", spec.name),
            key,
            message,
        }
    }

    fn user_issues(&self, spec: &FileSpec) -> Vec<Issue> {
        let defaults = (spec.defaults)();
        let user = match layers::read(&self.user_file(spec)) {
            Ok(user) => user,
            Err(message) => return vec![Self::user_issue(spec, None, message)],
        };
        let mut issues: Vec<Issue> = layers::unknown_keys(spec.name, &user, &defaults)
            .into_iter()
            .map(|key| Self::user_issue(spec, Some(key), "the key is not known".to_owned()))
            .collect();
        let effective = layers::merged(&defaults, &layers::known_only(&user, &defaults));
        if let Err(message) = (spec.check)(effective) {
            issues.push(Self::user_issue(spec, None, message));
        }
        issues
    }

    /// The user's layer as written; a file that is not TOML is refused.
    fn parsed_user_layer(&self, spec: &FileSpec) -> Result<Table, AgentError> {
        layers::read(&self.user_file(spec))
            .map_err(|message| invalid(&[Self::user_issue(spec, None, message)]))
    }

    /// The user's layer of a file whose values can be trusted.
    fn user_layer(&self, spec: &FileSpec) -> Result<Table, AgentError> {
        let blocking: Vec<Issue> = self
            .user_issues(spec)
            .into_iter()
            .filter(|issue| issue.key.is_none())
            .collect();
        if !blocking.is_empty() {
            return Err(invalid(&blocking));
        }
        self.parsed_user_layer(spec)
    }

    pub fn get(&self, key: &str) -> Result<Entry, AgentError> {
        let located = locate(key)?;
        let user = self.user_layer(located.spec)?;
        let known = layers::known_only(&user, &located.defaults);
        let effective = layers::merged(&located.defaults, &known);
        let value = at(&effective, &located.path).ok_or_else(|| unknown_key(key))?;
        let from_user = if located.path.is_empty() {
            !known.is_empty()
        } else {
            layers::lookup(&known, &located.path).is_some()
        };
        Ok(Entry {
            key: key.to_owned(),
            value: layers::json(&value),
            layer: if from_user {
                Layer::User
            } else {
                Layer::Default
            },
        })
    }

    /// Sets one value in the user's layer. `raw` is the value as typed: a
    /// string key takes it as it is, any other key reads it as TOML.
    pub fn set(&self, key: &str, raw: &str, dry_run: bool) -> Result<Applied, AgentError> {
        let located = locate(key)?;
        let refuse = |expected: String| {
            AgentError::invalid_input(format!("`{raw}` is not a value of `{key}`: {expected}"))
                .detail("argument", key)
                .detail("value", raw)
                .detail("expected", expected)
        };
        let default = at(&located.defaults, &located.path)
            .filter(|value| !value.is_table() && !located.path.is_empty())
            .ok_or_else(|| refuse("the key names a table; set one of the keys in it".to_owned()))?;
        let value = match (&default, raw.parse::<Value>()) {
            (Value::String(_), Ok(Value::String(text))) => Value::String(text),
            (Value::String(_), _) => Value::String(raw.to_owned()),
            (_, Ok(value)) => value,
            (_, Err(cause)) => return Err(refuse(layers::one_line(&cause.to_string()))),
        };

        let user = self.parsed_user_layer(located.spec)?;
        let known = layers::known_only(&user, &located.defaults);
        let before = at(&layers::merged(&located.defaults, &known), &located.path)
            .unwrap_or_else(|| default.clone());
        if before == value {
            return Ok(Applied {
                dry_run,
                changes: Vec::new(),
            });
        }
        let mut candidate = known;
        layers::set_at(&mut candidate, &located.path, value.clone());
        (located.spec.check)(layers::merged(&located.defaults, &candidate)).map_err(refuse)?;

        if !dry_run {
            let file = self.user_file(located.spec);
            let written = layers::read_text(&file).map_err(AgentError::internal)?;
            let edited = layers::set_in_text(&written, &located.path, &value)
                .map_err(AgentError::internal)?;
            layers::write_text(&file, &edited).map_err(AgentError::internal)?;
        }
        Ok(Applied {
            dry_run,
            changes: vec![Change {
                key: key.to_owned(),
                before: layers::json(&before),
                after: layers::json(&value),
            }],
        })
    }

    /// Drops a key, a table, a file (`snapshots`) or, without a key, the
    /// whole user's layer: the defaults show through again.
    pub fn reset(&self, key: Option<&str>, dry_run: bool) -> Result<Applied, AgentError> {
        let targets: Vec<Located> = match key {
            Some(key) => vec![locate(key)?],
            None => FILES
                .iter()
                .map(|spec| Located {
                    spec,
                    path: Vec::new(),
                    defaults: (spec.defaults)(),
                })
                .collect(),
        };
        let mut changes = Vec::new();
        for located in targets {
            let file = self.user_file(located.spec);
            let (user, unreadable) = match self.parsed_user_layer(located.spec) {
                Ok(user) => (user, false),
                Err(_) if located.path.is_empty() => (Table::new(), true),
                Err(refusal) => return Err(refusal),
            };
            let prefix = std::iter::once(located.spec.name)
                .chain(located.path.iter().copied())
                .collect::<Vec<_>>()
                .join(".");
            let dropped = match at(&user, &located.path) {
                Some(Value::Table(table)) => layers::leaves(&prefix, &table),
                Some(value) => vec![(prefix, value)],
                None => Vec::new(),
            };
            if dropped.is_empty() && !unreadable {
                continue;
            }
            for (dotted, before) in dropped {
                let path: Vec<&str> = dotted.split('.').skip(1).collect();
                let after = layers::lookup(&located.defaults, &path);
                changes.push(Change {
                    key: dotted.clone(),
                    before: layers::json(&before),
                    after: after.map_or(Json::Null, layers::json),
                });
            }
            if !dry_run {
                if located.path.is_empty() {
                    layers::remove_file(&file).map_err(AgentError::internal)?;
                } else {
                    let written = layers::read_text(&file).map_err(AgentError::internal)?;
                    let edited = layers::remove_in_text(&written, &located.path)
                        .map_err(AgentError::internal)?;
                    layers::write_text(&file, &edited).map_err(AgentError::internal)?;
                }
            }
        }
        Ok(Applied { dry_run, changes })
    }

    /// Where the user's layer differs from the defaults.
    pub fn diff(&self) -> Result<Vec<Difference>, AgentError> {
        let mut differences = Vec::new();
        for spec in FILES {
            let defaults = (spec.defaults)();
            let user = layers::known_only(&self.user_layer(spec)?, &defaults);
            for (key, value) in layers::leaves(spec.name, &user) {
                let path: Vec<&str> = key.split('.').skip(1).collect();
                let default = layers::lookup(&defaults, &path);
                if default != Some(&value) {
                    differences.push(Difference {
                        key,
                        default: default.map_or(Json::Null, layers::json),
                        user: layers::json(&value),
                    });
                }
            }
        }
        Ok(differences)
    }

    /// Checks the user's layer of every file against its schema and every
    /// TOML file of the machine's configuration for its `schema` field.
    /// What cannot be read is a finding too.
    pub fn validate(&self) -> Vec<Issue> {
        let mut issues: Vec<Issue> = FILES
            .iter()
            .flat_map(|spec| self.user_issues(spec))
            .collect();
        issues.extend(self.system_issues());
        issues
    }

    fn system_issues(&self) -> Vec<Issue> {
        let Ok(entries) = fs::read_dir(&self.system_dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "toml")
            })
            .collect();
        files.sort();
        let mut issues = Vec::new();
        for path in files {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let issue = |key: Option<&str>, message: String| Issue {
                layer: Layer::System,
                file: name.clone(),
                key: key.map(str::to_owned),
                message,
            };
            match layers::read(&path) {
                Err(message) => issues.push(issue(None, message)),
                Ok(table) => match table.get("schema") {
                    Some(Value::Integer(number)) if *number >= 0 => {}
                    Some(_) => issues.push(issue(
                        Some("schema"),
                        "the field `schema` is not a whole number".to_owned(),
                    )),
                    None => issues.push(issue(
                        Some("schema"),
                        "the field `schema` is missing".to_owned(),
                    )),
                },
            }
        }
        issues
    }
}
