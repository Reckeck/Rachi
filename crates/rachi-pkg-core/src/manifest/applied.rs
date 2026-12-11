//! The record of what rachi installed by the manifest.
//!
//! Machine-written, so nothing of it is kept but its content. A record that
//! cannot be read is an error the caller shows; deleting the file is safe.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_host::Host;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::{APPLIED_INVALID, from_host};
use crate::types::{BackendId, PkgRef};

const FILE_MODE: u32 = 0o644;

const LOSS: &str = "deleting the file is safe, but what was removed from packages.toml since \
                    is then no longer recognised as installed by rachi";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    settings: Map<String, Value>,
}

/// What was applied: per backend and name, the version asked and the
/// settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    path: PathBuf,
    records: BTreeMap<BackendId, BTreeMap<String, Record>>,
}

impl Applied {
    pub fn empty(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            records: BTreeMap::new(),
        }
    }

    /// A missing file is an empty record.
    pub fn read(host: &mut impl Host, path: &Path) -> Result<Self, AgentError> {
        let Some(bytes) = host.read(path).map_err(from_host)? else {
            return Ok(Self::empty(path));
        };
        let invalid = |reason: &str| {
            AgentError::new(
                APPLIED_INVALID,
                format!("{}: {reason}; {LOSS}", path.display()),
            )
            .detail("path", path.display().to_string())
            .detail("reason", reason)
        };
        let text = String::from_utf8(bytes).map_err(|_| invalid("not UTF-8"))?;
        let records = toml::from_str(&text).map_err(|cause| invalid(cause.message()))?;
        Ok(Self {
            path: path.to_owned(),
            records,
        })
    }

    pub fn write(&self, host: &mut impl Host) -> Result<(), AgentError> {
        let text = toml::to_string(&self.records).map_err(AgentError::internal)?;
        host.write_atomic(&self.path, text.as_bytes(), FILE_MODE)
            .map_err(from_host)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, backend: &BackendId, name: &str) -> Option<PkgRef> {
        let record = self.records.get(backend)?.get(name)?;
        Some(PkgRef {
            backend: backend.clone(),
            name: name.to_owned(),
            version: record.version.clone(),
            settings: record.settings.clone(),
        })
    }

    /// Every record, by backend and name.
    pub fn packages(&self) -> Vec<PkgRef> {
        self.records
            .iter()
            .flat_map(|(backend, names)| names.keys().filter_map(|name| self.get(backend, name)))
            .collect()
    }

    /// Records the package as applied, replacing what was recorded of it.
    pub fn record(&mut self, package: &PkgRef) {
        self.records
            .entry(package.backend.clone())
            .or_default()
            .insert(
                package.name.clone(),
                Record {
                    version: package.version.clone(),
                    settings: package.settings.clone(),
                },
            );
    }

    /// Whether there was a record of it.
    pub fn forget(&mut self, package: &PkgRef) -> bool {
        let Some(names) = self.records.get_mut(&package.backend) else {
            return false;
        };
        let was = names.remove(&package.name).is_some();
        if names.is_empty() {
            self.records.remove(&package.backend);
        }
        was
    }
}
