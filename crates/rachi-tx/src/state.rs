//! What is known of the open transaction.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use rachi_agent::AgentError;
use rachi_snap::{ConfigId, SnapshotId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The version of the state file this code writes and reads.
pub const SCHEMA: u32 = 1;

/// The name of one transaction: the moment it was opened and four hexadecimal
/// digits, `20261210-043229-1a2b`. It is kept with every snapshot of the
/// transaction, so it holds only what any snapshot store can keep.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(into = "String", try_from = "String")]
pub struct TxId(String);

const TX_ID_MAX_LENGTH: usize = 64;

impl TxId {
    /// `salt` tells apart two transactions opened within one second.
    pub fn generate(opened_at: Timestamp, salt: u16) -> Self {
        let (year, month, day, hour, minute, second) = opened_at.civil();
        Self(format!(
            "{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{salt:04x}"
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TxId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for TxId {
    type Err = AgentError;

    fn from_str(text: &str) -> Result<Self, AgentError> {
        let well_formed = !text.is_empty()
            && text.len() <= TX_ID_MAX_LENGTH
            && text.chars().all(|symbol| {
                symbol.is_ascii_lowercase() || symbol.is_ascii_digit() || symbol == '-'
            });
        if well_formed {
            Ok(Self(text.to_owned()))
        } else {
            Err(
                AgentError::invalid_input(format!("`{text}` is not a transaction id"))
                    .detail("value", text)
                    .detail("expected", "lowercase letters, digits and -"),
            )
        }
    }
}

impl TryFrom<String> for TxId {
    type Error = AgentError;

    fn try_from(text: String) -> Result<Self, AgentError> {
        text.parse()
    }
}

impl From<TxId> for String {
    fn from(id: TxId) -> String {
        id.0
    }
}

/// Who opened the transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    User,
    Agent,
    App,
}

impl Who {
    pub const fn as_str(self) -> &'static str {
        match self {
            Who::User => "user",
            Who::Agent => "agent",
            Who::App => "app",
        }
    }
}

impl fmt::Display for Who {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Who {
    type Err = AgentError;

    fn from_str(text: &str) -> Result<Self, AgentError> {
        [Who::User, Who::Agent, Who::App]
            .into_iter()
            .find(|who| who.as_str() == text)
            .ok_or_else(|| {
                AgentError::invalid_input(format!("`{text}` cannot open a transaction"))
                    .detail("value", text)
                    .detail("expected", "user, agent or app")
            })
    }
}

/// One snapshot configuration that takes part in the transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TxConfig {
    pub config: ConfigId,
    /// The snapshot taken before the first change.
    pub pre: SnapshotId,
    /// The files the transaction changed, where a rollback restores files
    /// one by one instead of the whole configuration.
    pub files: Vec<PathBuf>,
}

/// The content of the state file. No file means no transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TxState {
    pub schema: u32,
    pub id: TxId,
    pub who: Who,
    pub description: String,
    pub opened_at: Timestamp,
    /// The boot the transaction was opened in: found open in another boot,
    /// it was left behind by a crash or a reboot.
    pub boot_id: String,
    pub configs: Vec<TxConfig>,
}

impl TxState {
    pub fn config(&self, config: &ConfigId) -> Option<&TxConfig> {
        self.configs
            .iter()
            .find(|taking_part| &taking_part.config == config)
    }
}

/// What the state file says, read in the current boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// No transaction.
    None,
    /// A transaction opened in this boot: changes belong to it.
    Open(TxState),
    /// A transaction opened in another boot. Nothing may change until a
    /// person or an agent commits it or rolls it back.
    Stale(TxState),
}
