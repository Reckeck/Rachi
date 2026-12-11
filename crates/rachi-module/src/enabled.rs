//! The enabled modules: the list of the system and the list of the user.
//!
//! Each list is a `modules.toml`:
//!
//! ```toml
//! schema = 1
//! enabled = ["pkg.flatpak"]
//! ```
//!
//! A file is edited in place: comments and keys this code does not know stay.
//! A file that is not valid is an error and is never written over.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_host::Host;
use rachi_paths::{SystemPaths, UserPaths};
use schemars::JsonSchema;
use serde::Serialize;
use toml_edit::{Array, DocumentMut, Item, Value};

use crate::errors::{CONFIG_INVALID, from_host};
use crate::manifest::Kind;

/// The version of the file this code writes and the newest it reads.
pub const SCHEMA: u32 = 1;

const FILE_MODE: u32 = 0o644;

/// Whose list a module is in, and so whether enabling it needs root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// `/etc/rachi/modules.toml`: changes the machine, so root.
    System,
    /// `~/.config/rachi/modules.toml`: no root.
    User,
}

impl Scope {
    /// ADR-0019 gives the user the `pkg` kind (`flatpak --user`, `mise`,
    /// `box`) and the system everything else.
    pub const fn of(kind: Kind) -> Self {
        match kind {
            Kind::Pkg => Scope::User,
            Kind::Wm | Kind::Fs | Kind::Locale | Kind::Hw | Kind::Shell => Scope::System,
        }
    }
}

/// One `modules.toml`, as it was read.
#[derive(Clone, Debug)]
pub struct ModulesFile {
    path: PathBuf,
    document: DocumentMut,
}

impl ModulesFile {
    /// A missing file is an empty list.
    pub fn read(host: &mut impl Host, path: &Path) -> Result<Self, AgentError> {
        let Some(bytes) = host.read(path).map_err(from_host)? else {
            return Ok(Self::empty(path));
        };
        let invalid = |reason: &str| {
            AgentError::new(CONFIG_INVALID, format!("{}: {reason}", path.display()))
                .detail("path", path.display().to_string())
                .detail("reason", reason)
        };
        let text = String::from_utf8(bytes).map_err(|_| invalid("not UTF-8"))?;
        let document: DocumentMut = text
            .parse()
            .map_err(|cause: toml_edit::TomlError| invalid(cause.message()))?;
        match document.get("schema").map(Item::as_integer) {
            None => {}
            Some(Some(number)) if (0..=i64::from(SCHEMA)).contains(&number) => {}
            Some(_) => return Err(invalid("`schema` is not a number this version reads")),
        }
        if let Some(item) = document.get("enabled")
            && !item
                .as_array()
                .is_some_and(|array| array.iter().all(Value::is_str))
        {
            return Err(invalid("`enabled` is not a list of strings"));
        }
        Ok(Self {
            path: path.to_owned(),
            document,
        })
    }

    fn empty(path: &Path) -> Self {
        let mut document = DocumentMut::new();
        document["schema"] = toml_edit::value(i64::from(SCHEMA));
        Self {
            path: path.to_owned(),
            document,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The addresses in the file, in file order.
    pub fn modules(&self) -> Vec<String> {
        self.document
            .get("enabled")
            .and_then(Item::as_array)
            .map(|array| {
                array
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the file changed: `false` when the module was there already.
    pub fn add(&mut self, address: &str) -> bool {
        if self.modules().iter().any(|known| known == address) {
            return false;
        }
        self.stamp();
        let item = self
            .document
            .entry("enabled")
            .or_insert_with(|| Item::Value(Value::Array(Array::new())));
        if let Some(array) = item.as_array_mut() {
            array.push(address);
        }
        true
    }

    /// Whether the file changed: `false` when the module was not there.
    pub fn remove(&mut self, address: &str) -> bool {
        let Some(array) = self
            .document
            .get_mut("enabled")
            .and_then(Item::as_array_mut)
        else {
            return false;
        };
        let before = array.len();
        array.retain(|value| value.as_str() != Some(address));
        let removed = array.len() != before;
        if removed {
            self.stamp();
        }
        removed
    }

    fn stamp(&mut self) {
        if !self.document.contains_key("schema") {
            self.document["schema"] = toml_edit::value(i64::from(SCHEMA));
        }
    }

    pub fn write(&self, host: &mut impl Host) -> Result<(), AgentError> {
        host.write_atomic(&self.path, self.document.to_string().as_bytes(), FILE_MODE)
            .map_err(from_host)
    }
}

/// Both lists.
#[derive(Clone, Debug)]
pub struct Enabled {
    system: ModulesFile,
    user: ModulesFile,
}

impl Enabled {
    pub fn read(
        host: &mut impl Host,
        system: &SystemPaths,
        user: &UserPaths,
    ) -> Result<Self, AgentError> {
        Ok(Self {
            system: ModulesFile::read(host, &system.modules_config())?,
            user: ModulesFile::read(host, &user.modules_config())?,
        })
    }

    /// For a process that has no user: the system's list, and an empty user
    /// list that belongs to no file, so nothing can be written to it.
    pub fn system_only(host: &mut impl Host, system: &SystemPaths) -> Result<Self, AgentError> {
        Ok(Self {
            system: ModulesFile::read(host, &system.modules_config())?,
            user: ModulesFile::empty(Path::new("")),
        })
    }

    pub fn file(&self, scope: Scope) -> &ModulesFile {
        match scope {
            Scope::System => &self.system,
            Scope::User => &self.user,
        }
    }

    pub fn file_mut(&mut self, scope: Scope) -> &mut ModulesFile {
        match scope {
            Scope::System => &mut self.system,
            Scope::User => &mut self.user,
        }
    }

    /// Every enabled address of either list, sorted, once.
    pub fn addresses(&self) -> BTreeSet<String> {
        self.system
            .modules()
            .into_iter()
            .chain(self.user.modules())
            .collect()
    }

    pub fn contains(&self, address: &str) -> bool {
        self.addresses().contains(address)
    }
}
