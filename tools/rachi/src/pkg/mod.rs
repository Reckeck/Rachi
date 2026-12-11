//! `rachi pkg`: packages from every enabled source.
//!
//! A client of `rachi-pkgd` (`daemon.rs`): the work, the manifest and the
//! rights are there. This side asks, shows what runs (`progress.rs`), lets a
//! person confirm in a terminal (`prompt.rs`) and prints the answer
//! (`render.rs`).

mod daemon;
mod progress;
mod prompt;
mod render;

use clap::{Args, Subcommand};
use rachi_agent::{AgentError, DryRunFlag, Report};
use rachi_pkg_core::engine::{self, Change};
use rachi_pkg_core::service::{
    self, How, InfoData, InstallData, ListData, RemoveData, SearchData, SyncData, UpdateData,
};
use rachi_pkg_core::types::BackendId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::Environment;
use daemon::Daemon;

#[derive(Args)]
pub struct Source {
    /// Use this source only: the id of an enabled package module
    #[arg(long, value_name = "ID", value_parser = backend)]
    via: Option<BackendId>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Search the catalogues of the sources
    Search {
        query: String,
        #[command(flatten)]
        source: Source,
    },
    /// Describe one package
    Info {
        package: String,
        #[command(flatten)]
        source: Source,
    },
    /// List the installed packages
    List {
        #[command(flatten)]
        source: Source,
    },
    /// Show where the system differs from the manifest
    Diff,
    /// Install packages and add them to the manifest
    Install {
        #[arg(required = true)]
        packages: Vec<String>,
        #[command(flatten)]
        source: Source,
        /// The version, the tag or, for a container, the image that is wanted
        #[arg(long = "version", visible_alias = "image", value_name = "VERSION")]
        wanted: Option<String>,
        /// A setting of the source for these packages, as in the manifest
        #[arg(long = "set", value_name = "KEY=VALUE", value_parser = setting)]
        settings: Vec<(String, String)>,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Remove packages and drop them from the manifest
    Remove {
        #[arg(required = true)]
        packages: Vec<String>,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Update everything the sources have installed
    Update {
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Bring the system to the manifest
    Sync {
        /// Also remove what was installed from the manifest and is no longer in it
        #[arg(long)]
        prune: bool,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

fn backend(text: &str) -> Result<BackendId, String> {
    BackendId::new(text).map_err(|error| error.message().to_owned())
}

fn setting(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.to_owned(), value.to_owned())),
        _ => Err("expected KEY=VALUE".to_owned()),
    }
}

fn report<Data: Serialize + DeserializeOwned>(
    answer: Value,
    render: impl FnOnce(&Data) -> String,
) -> Result<Report<Value>, AgentError> {
    let data: Data = serde_json::from_value(answer)
        .map_err(|cause| AgentError::internal(format!("the answer of rachi-pkgd: {cause}")))?;
    let text = render(&data);
    let data = serde_json::to_value(&data).map_err(AgentError::internal)?;
    Ok(Report::ok(data, text))
}

pub fn run(
    command: &Command,
    environment: &Environment,
    json: bool,
) -> Result<Report<Value>, AgentError> {
    let mut daemon = Daemon::reach(environment, json)?;
    let mut change = |topic: &str, data: &dyn Fn(How) -> Value, dry_run: &DryRunFlag| {
        let answer = daemon.change(topic, data, dry_run.dry_run, json)?;
        report(answer, |change: &Change| {
            render::change(change, dry_run.dry_run)
        })
    };
    match command {
        Command::Install {
            packages,
            source,
            wanted,
            settings,
            dry_run,
        } => {
            let settings: Map<String, Value> = settings
                .iter()
                .map(|(key, value)| (key.clone(), Value::from(value.as_str())))
                .collect();
            let data = |how| {
                json!(InstallData {
                    names: packages.clone(),
                    via: source.via.clone(),
                    version: wanted.clone(),
                    settings: settings.clone(),
                    shape: None,
                    how,
                })
            };
            change(service::INSTALL, &data, dry_run)
        }
        Command::Remove {
            packages,
            source,
            dry_run,
        } => {
            let data = |how| {
                json!(RemoveData {
                    names: packages.clone(),
                    via: source.via.clone(),
                    how,
                })
            };
            change(service::REMOVE, &data, dry_run)
        }
        Command::Update { source, dry_run } => {
            let data = |how| {
                json!(UpdateData {
                    names: Vec::new(),
                    via: source.via.clone(),
                    how,
                })
            };
            change(service::UPDATE, &data, dry_run)
        }
        Command::Sync { prune, dry_run } => {
            let data = |how| json!(SyncData { prune: *prune, how });
            change(service::SYNC, &data, dry_run)
        }
        Command::Search { query, source } => {
            let data = SearchData {
                query: query.clone(),
                via: source.via.clone(),
            };
            report(daemon.read(service::SEARCH, json!(data))?, render::search)
        }
        Command::Info { package, source } => {
            let data = InfoData {
                name: package.clone(),
                via: source.via.clone(),
            };
            report(daemon.read(service::INFO, json!(data))?, render::info)
        }
        Command::List { source } => {
            let data = ListData {
                via: source.via.clone(),
            };
            report(daemon.read(service::LIST, json!(data))?, render::list)
        }
        Command::Diff => report(daemon.read(service::DIFF, Value::Null)?, render::compared),
    }
}

/// The schemas of what the commands print, by command.
pub fn schema() -> Result<Value, AgentError> {
    let schemas = engine::schemas();
    Ok(json!({
        "search": schemas["search"],
        "info": schemas["info"],
        "list": schemas["info"],
        "diff": schemas["diff"],
        "install": schemas["change"],
        "remove": schemas["change"],
        "update": schemas["change"],
        "sync": schemas["change"],
    }))
}
