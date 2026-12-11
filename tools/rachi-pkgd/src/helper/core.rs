//! The steps of one privileged operation and what a failure leaves.
//!
//! Who may ask is decided before this is called: here everybody is root.

use rachi_agent::{AgentError, ids};
use rachi_host::{Host, HostError};
use rachi_paths::SystemPaths;
use rachi_pkg_core::errors::failed;
use rachi_pkg_core::types::{BackendId, Progress};
use rachi_snap::{RollbackOutcome, SnapshotFs};
use rachi_tx::{Condition, NoChecks, Transactions, TxId, Who};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::pacman::change::{self, Change, Failure, ProgressWatch, Verdict};
use crate::pacman::query;

const SETTINGS: &str = "etc/pacman.conf";
/// How many packages the description of a transaction names.
const NAMED: usize = 5;

/// What the helper is asked to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Install {
        names: Vec<String>,
    },
    Remove {
        names: Vec<String>,
    },
    /// The whole system: single packages are not upgraded alone.
    Update,
    /// Files that were built for this user. Refused until the files are
    /// taken over from the user in a way nobody can change them after.
    InstallFiles {
        files: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Package {
    pub name: String,
    pub version: String,
}

/// What an operation would do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Planned {
    pub install: Vec<Package>,
    pub remove: Vec<Package>,
    /// Installed already as a dependency, and now asked for.
    pub mark: Vec<String>,
    /// `false` for an update: the databases are refreshed first, and only
    /// then is it known what there is to upgrade.
    pub complete: bool,
}

impl Planned {
    pub fn is_empty(&self) -> bool {
        self.complete && self.install.is_empty() && self.remove.is_empty() && self.mark.is_empty()
    }
}

/// What an operation did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outcome {
    pub changed: bool,
    /// What became of the packages, for a person to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// The transaction that holds the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<String>,
    /// The transaction was open before and still is: whoever opened it
    /// decides.
    pub joined: bool,
}

/// The transaction an operation runs in.
enum Held {
    Own(TxId),
    Joined(TxId),
}

impl Held {
    fn id(&self) -> &TxId {
        match self {
            Self::Own(id) | Self::Joined(id) => id,
        }
    }
}

/// Runs one operation at a time over a system.
pub struct Core<'fs, H: Host + Clone> {
    host: H,
    transactions: Transactions<'fs, H>,
    paths: SystemPaths,
}

impl<'fs, H: Host + Clone> Core<'fs, H> {
    /// `host` and its clones are one machine.
    pub fn new(fs: &'fs dyn SnapshotFs, host: H, paths: &SystemPaths) -> Self {
        Self {
            transactions: Transactions::new(fs, host.clone(), paths),
            host,
            paths: paths.clone(),
        }
    }

    /// What `operation` would do. Changes nothing and refuses what the tool
    /// would refuse: a name nobody has, a package others need.
    pub fn plan(&mut self, operation: &Operation) -> Result<Planned, AgentError> {
        match operation {
            Operation::Install { names } => self.plan_install(&words(names)),
            Operation::Remove { names } => self.plan_remove(&words(names)),
            Operation::Update => self.plan_update(),
            Operation::InstallFiles { .. } => Err(AgentError::new(
                ids::MODULE_DEFERRED,
                "installing package files is not written yet",
            )
            .detail("module", "pkg.aur")),
        }
    }

    /// Carries `operation` out inside a transaction: in the one that is
    /// open, or in one of its own, which is committed after a success, given
    /// up when nothing changed and rolled back when a failure left changes.
    pub fn apply(
        &mut self,
        operation: &Operation,
        who: Who,
        progress: &mut dyn FnMut(Progress),
        stop: &dyn Fn() -> bool,
    ) -> Result<Outcome, AgentError> {
        self.refuse_unsafe_settings()?;
        self.transactions.guard_mutation()?;
        let planned = self.plan(operation)?;
        if planned.is_empty() {
            return Ok(Outcome::default());
        }
        if stop() {
            return Err(failed(&pacman(), "cancelled", false));
        }
        let held = self.hold(who, &described(operation))?;
        let total = planned
            .complete
            .then(|| (planned.install.len() + planned.remove.len()) as u64);
        let mut watch = ProgressWatch::new(total, progress, stop);
        let change = match operation {
            Operation::Install { names } => {
                change::install(&mut self.host, &words(names), &mut watch)
            }
            Operation::Remove { names } => {
                change::remove(&mut self.host, &words(names), &mut watch)
            }
            Operation::Update => change::update(&mut self.host, &mut watch),
            Operation::InstallFiles { files } => {
                change::install_files(&mut self.host, &words(files), &mut watch)
            }
        };
        self.settle(&held, change)
    }

    fn hold(&self, who: Who, description: &str) -> Result<Held, AgentError> {
        match self.transactions.condition()? {
            Condition::Open(state) => Ok(Held::Joined(state.id)),
            Condition::None | Condition::Stale(_) => self
                .transactions
                .begin(who, description, false)
                .map(|state| Held::Own(state.id)),
        }
    }

    fn settle(&self, held: &Held, change: Change) -> Result<Outcome, AgentError> {
        match change {
            Ok(done) => match done.verdict {
                Verdict::Changed { what } => self.keep(held, what),
                Verdict::NothingChanged => {
                    self.give_up(held)?;
                    Ok(Outcome::default())
                }
            },
            Err(failure) => {
                let Failure { error, verdict, .. } = *failure;
                Err(match verdict {
                    Verdict::NothingChanged => match self.give_up(held) {
                        Ok(()) => error,
                        Err(second) => left_open(&error, held, &second),
                    },
                    Verdict::Changed { .. } => self.take_back(held, error),
                })
            }
        }
    }

    fn keep(&self, held: &Held, what: String) -> Result<Outcome, AgentError> {
        if let Held::Own(id) = held {
            self.transactions.commit(&NoChecks).map_err(|error| {
                failed(
                    &pacman(),
                    &format!(
                        "the packages were changed ({what}), but transaction {id} could not be \
                         committed: {}",
                        error.message()
                    ),
                    true,
                )
                .detail("tx", id.as_str())
            })?;
        }
        Ok(Outcome {
            changed: true,
            what: Some(what),
            tx: Some(held.id().to_string()),
            joined: matches!(held, Held::Joined(_)),
        })
    }

    fn give_up(&self, held: &Held) -> Result<(), AgentError> {
        match held {
            Held::Own(id) => self.transactions.discard(id).map(|_| ()),
            Held::Joined(_) => Ok(()),
        }
    }

    /// A half changed system is worse than a restart, but only a transaction
    /// of its own is this operation's to decide.
    fn take_back(&self, held: &Held, error: AgentError) -> AgentError {
        let error = error.detail("tx", held.id().as_str());
        let Held::Own(id) = held else {
            return error;
        };
        match self.transactions.rollback(Some(id)) {
            Ok(rolled_back) => error
                .detail("rolled_back", true)
                .detail("outcome", word(rolled_back.outcome)),
            Err(refusal) => left_open(&error.detail("rolled_back", false), held, &refusal),
        }
    }

    fn refuse_unsafe_settings(&mut self) -> Result<(), AgentError> {
        let path = self.paths.root().join(SETTINGS);
        let content = self.host.read(&path).map_err(AgentError::internal)?;
        let text = String::from_utf8_lossy(content.as_deref().unwrap_or_default()).into_owned();
        change::settings_refusal(&text).map_or(Ok(()), Err)
    }

    fn plan_install(&mut self, names: &[&str]) -> Result<Planned, AgentError> {
        let targets = query::parse_plan(&self.ask(&query::plan_install_command(names)?)?)?;
        let state = change::observe(&mut self.host)?;
        Ok(Planned {
            install: targets
                .into_iter()
                .filter(|target| !state.has(&target.name, &target.version))
                .map(|target| Package {
                    name: target.name,
                    version: target.version,
                })
                .collect(),
            mark: state
                .not_asked_for(names)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            complete: true,
            ..Planned::default()
        })
    }

    fn plan_remove(&mut self, names: &[&str]) -> Result<Planned, AgentError> {
        let targets = query::parse_removal_plan(&self.ask(&query::plan_remove_command(names)?)?)?;
        Ok(Planned {
            remove: targets
                .into_iter()
                .map(|target| Package {
                    name: target.name,
                    version: target.version,
                })
                .collect(),
            complete: true,
            ..Planned::default()
        })
    }

    fn plan_update(&mut self) -> Result<Planned, AgentError> {
        let targets = query::parse_plan(&self.ask(&query::plan_upgrade_command(None)?)?)?;
        Ok(Planned {
            install: targets
                .into_iter()
                .map(|target| Package {
                    name: target.name,
                    version: target.version,
                })
                .collect(),
            ..Planned::default()
        })
    }

    fn ask(&mut self, argv: &[String]) -> Result<rachi_host::Output, AgentError> {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        self.host.query(&words).map_err(|error: HostError| {
            failed(
                &pacman(),
                &format!("{}: {}", error.operation(), error.cause()),
                false,
            )
        })
    }
}

/// The operation ended, its transaction did not.
fn left_open(error: &AgentError, held: &Held, second: &AgentError) -> AgentError {
    let mut said = error.clone();
    let reason = format!(
        "{}\ntransaction {} is still open: {}",
        error
            .details()
            .get("reason")
            .and_then(|reason| reason.as_str())
            .unwrap_or(error.message()),
        held.id(),
        second.message()
    );
    if error.id() != "pkg.failed" {
        said = failed(&pacman(), &reason, false);
    }
    said.detail("reason", reason)
        .detail("tx", held.id().as_str())
}

fn pacman() -> BackendId {
    BackendId::new(query::BACKEND).expect("the id is well formed")
}

fn word(outcome: RollbackOutcome) -> serde_json::Value {
    serde_json::to_value(outcome).unwrap_or_default()
}

fn words(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

fn described(operation: &Operation) -> String {
    let (verb, names) = match operation {
        Operation::Install { names } => ("install", names.as_slice()),
        Operation::Remove { names } => ("remove", names.as_slice()),
        Operation::Update => return "pkg: update".to_owned(),
        Operation::InstallFiles { files } => ("install files", files.as_slice()),
    };
    let named = names
        .iter()
        .take(NAMED)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    match names.len().saturating_sub(NAMED) {
        0 => format!("pkg: {verb} {named}"),
        more => format!("pkg: {verb} {named} and {more} more"),
    }
}
