//! The JSON of `mise ls --json` and `mise outdated --json`, parsed.
//!
//! `ls` is an object keyed by the tool as it is written in the
//! configuration; each value lists the versions. A tool that is configured
//! but not on the disk has `"installed": false`; a version on the disk that
//! nobody requests has neither `requested_version` nor `source`
//! (experiment E3). `install_path` holds the home directory and is not read.

use std::collections::BTreeMap;

use rachi_agent::AgentError;
use rachi_pkg_core::errors;
use serde::Deserialize;

use crate::backend_id;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub requested_version: Option<String>,
    #[serde(default)]
    pub source: Option<Source>,
    #[serde(default)]
    pub installed: bool,
}

/// Tool to versions.
pub type Tools = BTreeMap<String, Vec<Entry>>;

/// One tool of `mise outdated --json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Outdated {
    #[serde(default)]
    pub current: Option<String>,
    pub latest: String,
}

fn unexpected(what: &str, error: &serde_json::Error) -> AgentError {
    errors::failed(
        &backend_id(),
        &format!("`mise` printed {what} of another shape: {error}"),
        false,
    )
}

pub fn parse_tools(text: &str) -> Result<Tools, AgentError> {
    serde_json::from_str(text).map_err(|error| unexpected("a list of tools", &error))
}

pub fn parse_outdated(text: &str) -> Result<BTreeMap<String, Outdated>, AgentError> {
    serde_json::from_str(text).map_err(|error| unexpected("a list of updates", &error))
}

/// The last line of `ls-remote`: the newest version the source knows.
pub fn newest_remote(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}
