use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `snapshots.toml`: how snapshots behave for this user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Snapshots {
    pub snapboot: Snapboot,
}

/// A boot from a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Snapboot {
    /// What the home directories are while the system runs from a snapshot.
    pub home: HomeMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HomeMode {
    /// Mounted as usual: what is written there stays.
    #[default]
    Rw,
    /// Under an overlay: what is written there is gone after the reboot.
    Overlay,
}
