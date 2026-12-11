//! The manifest of one module and its check against the registry of capabilities.
//!
//! A manifest is data shipped by a package, so nothing in it is trusted: a
//! kind nobody knows or a capability outside the registry is a finding, and
//! a module with a finding is not enabled.

use rachi_agent::output_schema;
use rachi_caps::Cap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The kinds of module there are. A new kind is a design decision, not a
/// line in a manifest.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Wm,
    Fs,
    Pkg,
    Locale,
    Hw,
    Shell,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Wm,
        Kind::Fs,
        Kind::Pkg,
        Kind::Locale,
        Kind::Hw,
        Kind::Shell,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Kind::Wm => "wm",
            Kind::Fs => "fs",
            Kind::Pkg => "pkg",
            Kind::Locale => "locale",
            Kind::Hw => "hw",
            Kind::Shell => "shell",
        }
    }

    pub fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The capabilities a module of this kind may declare. The kinds whose
    /// capabilities are not in `rachi-caps` yet may declare none.
    pub fn registry(self) -> &'static [Cap] {
        match self {
            Kind::Fs => &rachi_caps::fs::ALL,
            Kind::Pkg => &rachi_caps::pkg::ALL,
            Kind::Wm | Kind::Locale | Kind::Hw | Kind::Shell => &[],
        }
    }
}

/// What a module says about itself, as its package ships it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Manifest {
    /// The implementation: the `<id>` of `<kind>.<id>`.
    pub id: String,
    /// One of the kinds; kept as written so that an unknown one is a
    /// finding and not a file that cannot be read.
    pub kind: String,
    /// The version of the kind's contract the module was written for.
    pub contract: u32,
    /// Names from the registry of capabilities.
    #[serde(default)]
    pub caps: Vec<String>,
    /// Modules, as `<kind>.<id>`, that must be enabled with this one.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Modules that cannot be enabled together with this one.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// The JSON Schema of the section the module adds to a configuration
    /// file; for a package backend, its section of the package manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_schema: Option<Value>,
    /// The polkit actions the module asks for.
    #[serde(default)]
    pub polkit_actions: Vec<String>,
}

/// Something wrong with a manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Finding {
    pub id: FindingId,
    /// The value that is wrong, or what the parser said.
    pub evidence: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub enum FindingId {
    /// The file is not a manifest at all.
    #[serde(rename = "module.manifest_invalid")]
    Invalid,
    #[serde(rename = "module.manifest_unknown_kind")]
    UnknownKind,
    /// A capability that is not in the registry for the module's kind.
    #[serde(rename = "module.manifest_unknown_cap")]
    UnknownCap,
    /// `id`, `requires` or `conflicts` holds something that is not a name.
    #[serde(rename = "module.manifest_bad_name")]
    BadName,
    /// The file name or the directory disagrees with the `kind` and `id` inside.
    #[serde(rename = "module.manifest_misplaced")]
    Misplaced,
    /// Another manifest declares the same address.
    #[serde(rename = "module.manifest_duplicate")]
    Duplicate,
}

impl FindingId {
    /// The id as it is printed: `module.manifest_invalid`.
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

pub(crate) fn finding(id: FindingId, evidence: impl Into<String>) -> Finding {
    Finding {
        id,
        evidence: evidence.into(),
    }
}

/// `<kind>.<id>` with a known kind and an id by the one rule of
/// `rachi_caps::is_module_id`.
pub fn is_address(text: &str) -> bool {
    text.split_once('.')
        .is_some_and(|(kind, id)| Kind::of(kind).is_some() && rachi_caps::is_module_id(id))
}

impl Manifest {
    /// Reads the text of a manifest. Fields nobody knows are ignored: a
    /// module may be newer than this code.
    pub fn parse(text: &str) -> Result<Self, Finding> {
        toml::from_str(text).map_err(|cause| finding(FindingId::Invalid, cause.message()))
    }

    /// The kind, when it is one of the known.
    pub fn kind(&self) -> Option<Kind> {
        Kind::of(&self.kind)
    }

    /// `<kind>.<id>`.
    pub fn address(&self) -> String {
        format!("{}.{}", self.kind, self.id)
    }

    /// Everything wrong with the manifest, in the order of its fields; empty
    /// when the module may be enabled as far as the manifest tells.
    pub fn check(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        if !rachi_caps::is_module_id(&self.id) {
            findings.push(finding(FindingId::BadName, &self.id));
        }
        let kind = self.kind();
        if kind.is_none() {
            findings.push(finding(FindingId::UnknownKind, &self.kind));
        }
        // Without a known kind there is no registry to hold the names against.
        if let Some(kind) = kind {
            let registry = kind.registry();
            for cap in &self.caps {
                if !registry.iter().any(|known| known.name() == cap) {
                    findings.push(finding(FindingId::UnknownCap, cap));
                }
            }
        }
        for address in self.requires.iter().chain(&self.conflicts) {
            if !is_address(address) {
                findings.push(finding(FindingId::BadName, address));
            }
        }
        findings
    }
}

/// The JSON Schema of a manifest, as `rachi schema modules` will print it.
pub fn schema() -> Value {
    output_schema::<Manifest>()
}
