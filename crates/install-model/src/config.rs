use std::fmt;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The answer file schema this version reads and writes.
pub const SCHEMA_VERSION: u32 = 1;

/// Everything the installer needs to know, as written in an answer file and
/// later in the installed system's install record. Secrets are never part of
/// it: only paths to the files that hold them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallConfig {
    pub schema: u32,
    pub mode: Mode,
    #[serde(default)]
    pub firmware: Firmware,
    pub locale: String,
    pub keymap: Vec<String>,
    pub timezone: String,
    pub hostname: String,
    #[serde(default)]
    pub source: Source,
    /// Pins the release of an online install; without it the latest stable one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    pub disk: Disk,
    pub users: Vec<User>,
    #[serde(default)]
    pub storage: Storage,
    #[serde(default)]
    pub session: Session,
    #[serde(default)]
    pub sizes: Sizes,
    #[serde(default)]
    pub browsers: Browsers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Install nothing; meaningless in an answer file and rejected there.
    Live,
    UsbFull,
    UsbPersist,
    Disk,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Firmware {
    #[default]
    Auto,
    Uefi,
    Bios,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    #[default]
    Offline,
    Online,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Scenario {
    Erase,
    Alongside,
    Replace,
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// A stable device path, such as one under `by-id`.
    pub target: String,
    pub scenario: Scenario,
    pub encryption: Encryption,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Encryption {
    /// A file with the passphrase; the passphrase itself is never in the answer file.
    pub password_file: PathBuf,
    #[serde(default)]
    pub tpm2_pin: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct User {
    pub name: String,
    /// A file with the password hash in the format of the shadow file.
    pub password_hash_file: PathBuf,
    #[serde(default)]
    pub admin: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    /// Id of the `fs` module. A string, not an enum: the allowed values come
    /// from the registered modules.
    pub fs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_inner: Option<FsInner>,
}

impl Default for Storage {
    fn default() -> Self {
        Self {
            fs: "btrfs".to_owned(),
            fs_inner: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FsInner {
    Ext4,
    Xfs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Session {
    /// Ids of the `wm` modules to install.
    pub wm: Vec<String>,
    #[serde(default)]
    pub sets: Vec<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            wm: vec!["niri".to_owned()],
            sets: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sizes {
    /// Room for the user's data and software, on top of the system itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data_gib: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Browsers {
    #[serde(default)]
    pub install: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
}

/// The answer file could not be read at all; nothing was validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// Not TOML, or a field of the wrong type, or an unknown field or value.
    Syntax(String),
    /// Written by a newer installer: refused without trying to install.
    SchemaTooNew { found: u32, known: u32 },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) => write!(formatter, "the answer file does not parse: {message}"),
            Self::SchemaTooNew { found, known } => write!(
                formatter,
                "the answer file has schema {found}, this installer knows up to {known}"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: Option<u32>,
}

impl InstallConfig {
    /// Parses an answer file. The schema version is looked at first, so a file
    /// from a newer installer is refused for that reason and not for the
    /// fields this version does not know.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let probe: SchemaProbe =
            toml::from_str(text).map_err(|error| ConfigError::Syntax(error.to_string()))?;
        if let Some(found) = probe.schema
            && found > SCHEMA_VERSION
        {
            return Err(ConfigError::SchemaTooNew {
                found,
                known: SCHEMA_VERSION,
            });
        }
        toml::from_str(text).map_err(|error| ConfigError::Syntax(error.to_string()))
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("the model holds only values TOML can express")
    }
}
