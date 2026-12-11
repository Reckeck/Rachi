//! The manifest of wanted packages, `packages.toml`.
//!
//! A section is `[<backend id>]` or `[[<backend id>]]`, and its shape decides
//! how it is read, whatever the id:
//!
//! - `packages = ["a", "b"]`: names; every other key of the section
//!   (`remote`) is a setting of each of them;
//! - `tools = { rust = "stable", other = { version = "1", url = "…" } }`:
//!   name to version, or a table whose `version` is the version and the
//!   rest settings;
//! - an array of tables with a `name`: `image` is the version, the rest
//!   settings.
//!
//! The file is edited in place: comments, order, unknown keys and other
//! sections stay byte for byte. A file that is not valid is an error and is
//! never written over.

mod applied;
mod edit;
mod sections;
mod value;

use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_host::Host;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use toml_edit::DocumentMut;

pub use applied::Applied;

use crate::errors::{MANIFEST_INVALID, from_host};
use crate::types::{BackendId, PkgRef};

const FILE_MODE: u32 = 0o644;
const FILE_KEY: &str = "<file>";

/// How a section is written.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// `[id]` with `packages = [...]`: names only, no version.
    #[default]
    Packages,
    /// `[id]` with `tools = { name = "version" }`.
    Tools,
    /// `[[id]]` with `name` and `image`.
    Tables,
}

impl Shape {
    /// How a section of `backend` is written when the file has none yet.
    pub fn usual(backend: &BackendId) -> Self {
        match backend.as_str() {
            "mise" => Self::Tools,
            "box" | "oci" => Self::Tables,
            _ => Self::Packages,
        }
    }
}

/// What is wrong at a key of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    /// Where, as `section.key[index]`; `<file>` for the file as a whole.
    pub key: String,
    pub message: String,
}

impl Finding {
    pub(crate) fn new(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            message: message.into(),
        }
    }
}

/// One section as it was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub backend: BackendId,
    pub shape: Shape,
    pub packages: Vec<PkgRef>,
}

/// `packages.toml`, as it was read and edited since.
#[derive(Clone, Debug)]
pub struct Manifest {
    path: PathBuf,
    document: DocumentMut,
}

impl Manifest {
    /// A missing file is an empty manifest.
    pub fn read(host: &mut impl Host, path: &Path) -> Result<Self, AgentError> {
        let Some(bytes) = host.read(path).map_err(from_host)? else {
            return Ok(Self::empty(path));
        };
        Self::from_bytes(path, &bytes).map_err(|findings| invalid(path, &findings))
    }

    /// Every finding at once, for those who list them.
    pub fn from_bytes(path: &Path, bytes: &[u8]) -> Result<Self, Vec<Finding>> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| vec![Finding::new(FILE_KEY, "not UTF-8")])?;
        let document: DocumentMut = text
            .parse()
            .map_err(|cause: toml_edit::TomlError| vec![Finding::new(FILE_KEY, cause.message())])?;
        let mut findings = Vec::new();
        sections::read_all(&document, &mut findings);
        if !findings.is_empty() {
            return Err(findings);
        }
        Ok(Self {
            path: path.to_owned(),
            document,
        })
    }

    pub fn empty(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            document: DocumentMut::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn text(&self) -> String {
        self.document.to_string()
    }

    pub fn write(&self, host: &mut impl Host) -> Result<(), AgentError> {
        host.write_atomic(&self.path, self.text().as_bytes(), FILE_MODE)
            .map_err(from_host)
    }

    /// The sections in file order.
    pub fn sections(&self) -> Vec<Section> {
        sections::read_all(&self.document, &mut Vec::new())
    }

    /// What the file wants of one backend; nothing when it has no section.
    pub fn wanted(&self, backend: &BackendId) -> Vec<PkgRef> {
        self.sections()
            .into_iter()
            .find(|section| section.backend == *backend)
            .map(|section| section.packages)
            .unwrap_or_default()
    }

    /// Adds the package, or changes the version and the settings of the one
    /// that is there. A section that is not there yet is made in `shape`;
    /// one that is there keeps its own. In a `packages` section there is no
    /// version, and the settings are those of the section, written only when
    /// it is made. Whether the text changed.
    pub fn add(&mut self, package: &PkgRef, shape: Shape) -> bool {
        self.edited(|document| edit::add(document, package, shape))
    }

    /// Whether the package was there.
    pub fn remove(&mut self, package: &PkgRef) -> bool {
        self.edited(|document| edit::remove(document, package))
    }

    fn edited(&mut self, change: impl FnOnce(&mut DocumentMut)) -> bool {
        let before = self.text();
        change(&mut self.document);
        before != self.text()
    }
}

fn invalid(path: &Path, findings: &[Finding]) -> AgentError {
    let reason = findings
        .iter()
        .map(|finding| format!("{}: {}", finding.key, finding.message))
        .collect::<Vec<_>>()
        .join("; ");
    AgentError::new(MANIFEST_INVALID, format!("{}: {reason}", path.display()))
        .detail("path", path.display().to_string())
        .detail("reason", reason)
        .detail(
            "findings",
            serde_json::to_value(findings).unwrap_or_default(),
        )
}
