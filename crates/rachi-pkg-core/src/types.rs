//! What a backend talks about: a package, its description, an update, progress.

use std::fmt;

use rachi_agent::{AgentError, output_schema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The kind of module a package backend is.
pub const MODULE_KIND: &str = "pkg";

/// The backend of the system's own packages: it has no module to enable and
/// is always there.
pub const SYSTEM_BACKEND: &str = "pacman";

/// The version of the contract of the kind `pkg` that this code speaks; the
/// `contract` of a module's manifest is held against it.
pub const CONTRACT_VERSION: u32 = 1;

/// The id of a backend: the `<id>` of the module `pkg.<id>`, of the manifest
/// section `[<id>]` and of `--via <id>`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
pub struct BackendId(String);

impl BackendId {
    /// Refuses with `input.invalid` (exit code 2) what cannot be an id: it
    /// becomes a part of file and process names. The rule is the one of
    /// every module id, `rachi_caps::is_module_id`.
    pub fn new(id: impl Into<String>) -> Result<Self, AgentError> {
        let id = id.into();
        if rachi_caps::is_module_id(&id) {
            return Ok(Self(id));
        }
        Err(
            AgentError::invalid_input(format!("`{id}` is not the id of a package backend"))
                .detail("value", id)
                .detail("expected", rachi_caps::MODULE_ID_RULE),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where the backend stands when several are listed: the system
    /// packages first, then the applications, the builds, the boxes, and
    /// every other source after them by id.
    pub fn priority(&self) -> (u8, &str) {
        let rank = match self.0.as_str() {
            SYSTEM_BACKEND => 0,
            "flatpak" => 1,
            "aur" => 2,
            "box" => 3,
            _ => 4,
        };
        (rank, &self.0)
    }

    /// Whether this is the backend of the system's own packages.
    pub fn is_system(&self) -> bool {
        self.0 == SYSTEM_BACKEND
    }

    /// The address of the module: `pkg.<id>`.
    pub fn module(&self) -> String {
        format!("{MODULE_KIND}.{}", self.0)
    }
}

impl fmt::Display for BackendId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TryFrom<String> for BackendId {
    type Error = String;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        Self::new(id).map_err(|error| error.message().to_owned())
    }
}

impl From<BackendId> for String {
    fn from(id: BackendId) -> Self {
        id.0
    }
}

/// One package of one backend, as a person names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PkgRef {
    pub backend: BackendId,
    /// The name in the words of the source: a package, an application id, a
    /// tool, an image.
    pub name: String,
    /// The version, tag or channel that is wanted; `None` is whatever the
    /// source offers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What the manifest says about the package beyond name and version
    /// (`remote`, `url`, `checksum`), in the words of the backend.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
}

impl PkgRef {
    pub fn new(backend: BackendId, name: impl Into<String>) -> Self {
        Self {
            backend,
            name: name.into(),
            version: None,
            settings: Map::new(),
        }
    }

    pub fn with_setting(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.settings.insert(key.into(), value.into());
        self
    }

    pub fn at(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }
}

/// What a backend knows about a package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PkgInfo {
    pub backend: BackendId,
    pub name: String,
    /// The installed version when `installed`, else the one the source offers.
    #[serde(default)]
    pub version: Option<String>,
    /// The version as it was asked for (`lts`, a tag, an image), when the
    /// source remembers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Where it comes from inside the source: a repository, a remote.
    #[serde(default)]
    pub origin: Option<String>,
    /// Bytes on the disk once installed.
    #[serde(default)]
    pub size: Option<u64>,
    pub installed: bool,
}

impl PkgInfo {
    /// The package this describes, at the version described.
    pub fn package(&self) -> PkgRef {
        PkgRef {
            backend: self.backend.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            settings: Map::new(),
        }
    }
}

/// An installed package the source has a newer version of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PkgUpdate {
    pub backend: BackendId,
    pub name: String,
    /// The installed version.
    pub from: String,
    /// The version an update would bring.
    pub to: String,
}

/// What a long operation is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Resolve,
    Download,
    Build,
    Install,
    Remove,
    Configure,
    /// A phase of a later version: shown as activity without a name.
    #[serde(other)]
    Other,
}

/// One step of a long operation. An operation that sends none for too long
/// is taken for hung.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Progress {
    pub phase: Phase,
    /// The package the step is about, when it is about one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// How much of `total` is done, in the unit of the phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl Progress {
    pub fn of(phase: Phase) -> Self {
        Self {
            phase,
            package: None,
            done: None,
            total: None,
        }
    }

    pub fn package(mut self, package: impl Into<String>) -> Self {
        self.package = Some(package.into());
        self
    }

    pub fn counted(mut self, done: u64, total: u64) -> Self {
        self.done = Some(done);
        self.total = Some(total);
        self
    }
}

/// The transaction a changing call belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TxCtx {
    /// The id of the open transaction; `None` for a change outside one, as
    /// those in a home directory are.
    #[serde(default)]
    pub tx: Option<String>,
    /// Work out what would change and change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

impl TxCtx {
    /// A change outside a transaction.
    pub fn outside() -> Self {
        Self::default()
    }

    pub fn dry_run() -> Self {
        Self {
            tx: None,
            dry_run: true,
        }
    }

    pub fn inside(tx: impl Into<String>) -> Self {
        Self {
            tx: Some(tx.into()),
            dry_run: false,
        }
    }
}

/// The JSON Schemas of the types, by name.
pub fn schemas() -> Value {
    let mut schemas = Map::new();
    schemas.insert("backend_id".to_owned(), output_schema::<BackendId>());
    schemas.insert("pkg_ref".to_owned(), output_schema::<PkgRef>());
    schemas.insert("pkg_info".to_owned(), output_schema::<PkgInfo>());
    schemas.insert("pkg_update".to_owned(), output_schema::<PkgUpdate>());
    schemas.insert("progress".to_owned(), output_schema::<Progress>());
    schemas.insert("tx_ctx".to_owned(), output_schema::<TxCtx>());
    Value::Object(schemas)
}
