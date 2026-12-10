//! `rachi tx`: a change to the system that can be taken back as a whole.

use clap::{Subcommand, ValueEnum};
use rachi_agent::{AgentError, DryRunFlag, Report, output_schema};
use rachi_snap::{ConfigId, RollbackOutcome};
use rachi_tx::{CommittedConfig, Transactions, TxId, TxRecord, TxRecordState, TxState, Validate};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::Environment;

#[derive(Clone, Copy, ValueEnum)]
pub enum Who {
    User,
    Agent,
    App,
}

impl From<Who> for rachi_tx::Who {
    fn from(who: Who) -> Self {
        match who {
            Who::User => Self::User,
            Who::Agent => Self::Agent,
            Who::App => Self::App,
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Open a transaction: snapshot the system before it is changed
    Begin {
        /// Who opens the transaction
        #[arg(long, value_enum, default_value = "user")]
        who: Who,
        /// What the transaction is for
        #[arg(long, default_value = "")]
        description: String,
        /// Take the home directories into the transaction as well
        #[arg(long)]
        home: bool,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Keep the changes of the open transaction
    Commit {
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// Take back the open transaction, or a closed one named by its id
    Rollback {
        id: Option<String>,
        #[command(flatten)]
        dry_run: DryRunFlag,
    },
    /// List the transactions the snapshots still remember
    List,
}

/// What `rachi tx begin` prints.
#[derive(Serialize, JsonSchema)]
struct Begun {
    dry_run: bool,
    /// The transaction that was opened; `null` under `--dry-run`.
    transaction: Option<TxState>,
    /// What is snapshotted for the transaction.
    configs: Vec<ConfigId>,
}

/// What `rachi tx commit` prints.
#[derive(Serialize, JsonSchema)]
struct Kept {
    dry_run: bool,
    id: TxId,
    /// The pair of snapshots of each configuration; empty under `--dry-run`.
    snapshots: Vec<CommittedConfig>,
}

/// What `rachi tx rollback` prints.
#[derive(Serialize, JsonSchema)]
struct TakenBack {
    dry_run: bool,
    id: TxId,
    /// `applied`: the root already shows the old content. `needs_reboot`: it
    /// does after the next reboot, and nothing changes the system until
    /// then. `null` under `--dry-run`.
    outcome: Option<RollbackOutcome>,
}

/// What `rachi tx list` prints.
#[derive(Serialize, JsonSchema)]
struct Listing {
    /// Oldest first.
    transactions: Vec<TxRecord>,
}

/// `rachi config validate` as the question a commit asks.
struct ConfigurationIsValid<'environment>(&'environment Environment);

impl Validate for ConfigurationIsValid<'_> {
    fn validate(&self) -> rachi_tx::Result<()> {
        let issues = crate::config::configuration(self.0)?.validate();
        if issues.is_empty() {
            Ok(())
        } else {
            Err(rachi_config::invalid(&issues))
        }
    }
}

fn word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn names(configs: &[ConfigId]) -> String {
    let names: Vec<&str> = configs.iter().map(ConfigId::as_str).collect();
    names.join(", ")
}

fn report<Data: Serialize>(data: &Data, text: String) -> Result<Report<Value>, AgentError> {
    let data = serde_json::to_value(data).map_err(AgentError::internal)?;
    Ok(Report::ok(data, text))
}

fn listing_text(records: &[TxRecord]) -> String {
    if records.is_empty() {
        return "no transactions".to_owned();
    }
    records
        .iter()
        .map(|record| {
            let state = match record.state {
                TxRecordState::Open => "open",
                TxRecordState::Committed => "committed",
                TxRecordState::RolledBack => "rolled back",
                TxRecordState::Unknown => "committed, perhaps rolled back since",
            };
            let who = record.who.map_or_else(|| "unknown".to_owned(), word);
            format!(
                "{}  {state}  {who}  {}  {}",
                record.id,
                record.opened_at,
                names(&record.configs)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn run(command: &Command, environment: &Environment) -> Result<Report<Value>, AgentError> {
    let snapshots = environment.snapshots()?;
    let transactions = Transactions::new(&*snapshots, environment.host()?, &environment.system);
    match command {
        Command::Begin {
            who,
            description,
            home,
            dry_run,
        } => {
            if dry_run.dry_run {
                let configs = transactions.plan_begin(*home)?;
                let text = format!("would open a transaction over {}", names(&configs));
                return report(
                    &Begun {
                        dry_run: true,
                        transaction: None,
                        configs,
                    },
                    text,
                );
            }
            let state = transactions.begin((*who).into(), description, *home)?;
            let configs: Vec<ConfigId> = state
                .configs
                .iter()
                .map(|taking_part| taking_part.config.clone())
                .collect();
            let text = format!("opened transaction {} over {}", state.id, names(&configs));
            report(
                &Begun {
                    dry_run: false,
                    transaction: Some(state),
                    configs,
                },
                text,
            )
        }
        Command::Commit { dry_run } => {
            let checks = ConfigurationIsValid(environment);
            if dry_run.dry_run {
                let state = transactions.plan_commit(&checks)?;
                let text = format!("would commit transaction {}", state.id);
                return report(
                    &Kept {
                        dry_run: true,
                        id: state.id,
                        snapshots: Vec::new(),
                    },
                    text,
                );
            }
            let committed = transactions.commit(&checks)?;
            let text = format!("committed transaction {}", committed.id);
            report(
                &Kept {
                    dry_run: false,
                    id: committed.id,
                    snapshots: committed.configs,
                },
                text,
            )
        }
        Command::Rollback { id, dry_run } => {
            let id: Option<TxId> = id.as_deref().map(str::parse).transpose()?;
            if dry_run.dry_run {
                let id = transactions.plan_rollback(id.as_ref())?;
                let text = format!("would roll back transaction {id}");
                return report(
                    &TakenBack {
                        dry_run: true,
                        id,
                        outcome: None,
                    },
                    text,
                );
            }
            let rolled_back = transactions.rollback(id.as_ref())?;
            let text = match rolled_back.outcome {
                RollbackOutcome::Applied => {
                    format!("rolled back transaction {}", rolled_back.id)
                }
                RollbackOutcome::NeedsReboot => format!(
                    "rolled back transaction {}: reboot to complete it, nothing changes the system until then",
                    rolled_back.id
                ),
            };
            report(
                &TakenBack {
                    dry_run: false,
                    id: rolled_back.id,
                    outcome: Some(rolled_back.outcome),
                },
                text,
            )
        }
        Command::List => {
            let transactions = transactions.list()?;
            let text = listing_text(&transactions);
            report(&Listing { transactions }, text)
        }
    }
}

/// The schema of the state file and of what each command prints.
pub fn schema() -> Result<Value, AgentError> {
    Ok(json!({
        "state_file": output_schema::<TxState>(),
        "commands": {
            "begin": output_schema::<Begun>(),
            "commit": output_schema::<Kept>(),
            "rollback": output_schema::<TakenBack>(),
            "list": output_schema::<Listing>(),
        },
    }))
}
