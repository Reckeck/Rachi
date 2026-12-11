//! `rachi module`: the installed modules and which of them are enabled.
//!
//! `list` and `info` read; `enable` and `disable` change the lists
//! (`change.rs`).

mod change;
mod render;
mod report;

use clap::Subcommand;
use clap::builder::PossibleValuesParser;
use rachi_agent::{AgentError, DryRunFlag, Report, output_schema};
use rachi_module::enabled::Enabled;
use rachi_module::manifest::{Kind, is_address};
use rachi_module::ops::Change;
use rachi_module::registry::Registry;
use rachi_paths::UserPaths;
use serde::Serialize;
use serde_json::{Value, json};

use crate::Environment;
use crate::config::home_in_user_database;
use change::Changed;
use report::{Described, Listing};

#[derive(Subcommand)]
pub enum Command {
    /// List the installed modules, whether each is enabled, and what is wrong
    List {
        /// Only the modules of this kind
        #[arg(long, value_parser = PossibleValuesParser::new(Kind::ALL.map(Kind::name)))]
        kind: Option<String>,
    },
    /// Describe one module
    Info {
        /// The module, `<kind>.<id>`
        module: String,
    },
    /// Enable a module
    Enable {
        /// The module, `<kind>.<id>`
        module: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Disable a module; its data stays
    Disable {
        /// The module, `<kind>.<id>`
        module: String,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
}

/// What is installed and what is enabled, read without any right.
struct Modules {
    registry: Registry,
    enabled: Enabled,
    /// Whether the user's list could be read: a process without a home has none.
    user_list_read: bool,
}

fn load(environment: &Environment) -> Result<Modules, AgentError> {
    let mut host = environment.reader();
    let registry = Registry::read(&mut host, &environment.system)?;
    let user = UserPaths::from_env_or_home(|| home_in_user_database(environment));
    let enabled = match &user {
        Some(user) => Enabled::read(&mut host, &environment.system, user)?,
        None => Enabled::system_only(&mut host, &environment.system)?,
    };
    Ok(Modules {
        registry,
        enabled,
        user_list_read: user.is_some(),
    })
}

fn printed<Data: Serialize>(data: &Data) -> Result<Value, AgentError> {
    serde_json::to_value(data).map_err(AgentError::internal)
}

fn list(kind: Option<&str>, environment: &Environment) -> Result<Report<Value>, AgentError> {
    let modules = load(environment)?;
    let kind = kind.and_then(Kind::of);
    let listing = Listing::build(&modules, kind);
    Ok(Report::ok(
        printed(&listing)?,
        render::listing(&listing, kind),
    ))
}

fn require_address(address: &str) -> Result<(), AgentError> {
    if is_address(address) {
        return Ok(());
    }
    Err(
        AgentError::invalid_input(format!("`{address}` is not a module address"))
            .detail("argument", "module")
            .detail("value", address)
            .detail("expected", "<kind>.<id>"),
    )
}

fn info(address: &str, environment: &Environment) -> Result<Report<Value>, AgentError> {
    require_address(address)?;
    let described = Described::build(&load(environment)?, address)?;
    Ok(Report::ok(
        printed(&described)?,
        render::described(&described),
    ))
}

pub fn run(command: &Command, environment: &Environment) -> Result<Report<Value>, AgentError> {
    match command {
        Command::List { kind } => list(kind.as_deref(), environment),
        Command::Info { module } => info(module, environment),
        Command::Enable { module, dry_run } => {
            change::run(Change::Enable, module, dry_run.dry_run, environment)
        }
        Command::Disable { module, dry_run } => {
            change::run(Change::Disable, module, dry_run.dry_run, environment)
        }
    }
}

/// The schemas of the manifest, of what `list` and `info` print, of the
/// findings over the set, and of what `enable` and `disable` print.
pub fn schema() -> Result<Value, AgentError> {
    Ok(json!({
        "manifest": rachi_module::manifest::schema(),
        "commands": {
            "list": output_schema::<Listing>(),
            "info": output_schema::<Described>(),
            "enable": output_schema::<Changed>(),
            "disable": output_schema::<Changed>(),
        },
        "findings": rachi_module::registry::findings_schema(),
        "plan": rachi_module::ops::schema(),
    }))
}
