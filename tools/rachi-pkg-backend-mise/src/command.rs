//! The command lines of `mise`, as recorded in experiment E3.
//!
//! Every line starts with `env LC_ALL=C MISE_YES=1 mise`: the text does not
//! depend on the language and no question is ever asked. The global
//! configuration is the only one written (`--global`). Nothing here runs a
//! command. A name that goes into a line was checked by [`crate::names`]
//! and does not start with `-`.

use crate::spec::Spec;

fn mise(words: &[&str]) -> Vec<String> {
    ["env", "LC_ALL=C", "MISE_YES=1", "mise"]
        .iter()
        .chain(words)
        .map(|word| (*word).to_owned())
        .collect()
}

fn with(words: &[&str], values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut line = mise(words);
    line.extend(values);
    line
}

/// The tools the global configuration requests, installed or not.
pub fn list_global() -> Vec<String> {
    mise(&["ls", "--global", "--json"])
}

/// The versions on the disk, requested or not.
pub fn list_installed() -> Vec<String> {
    mise(&["ls", "--installed", "--json"])
}

/// Every request of every configuration the working directory sees.
pub fn list_requests() -> Vec<String> {
    mise(&["ls", "--json"])
}

/// Installs and records the requests in the global configuration.
pub fn use_global(specs: &[Spec]) -> Vec<String> {
    with(&["use", "--global"], specs.iter().map(Spec::argument))
}

/// The same without a change: finds the mistakes of a name.
pub fn use_global_dry_run(specs: &[Spec]) -> Vec<String> {
    with(
        &["use", "--global", "--dry-run"],
        specs.iter().map(Spec::argument),
    )
}

/// Takes the tool out of the configuration; what is on the disk stays.
pub fn unuse(tool: &str) -> Vec<String> {
    with(&["use", "--global", "--remove"], [tool.to_owned()])
}

/// Takes every version of the tool off the disk.
pub fn uninstall_all(tool: &str) -> Vec<String> {
    with(&["uninstall", "--all"], [tool.to_owned()])
}

pub fn uninstall_version(tool: &str, version: &str) -> Vec<String> {
    with(&["uninstall"], [format!("{tool}@{version}")])
}

pub fn outdated() -> Vec<String> {
    mise(&["outdated", "--json"])
}

pub fn upgrade(tools: &[String]) -> Vec<String> {
    with(&["upgrade"], tools.iter().cloned())
}

pub fn list_remote(tool: &str) -> Vec<String> {
    with(&["ls-remote"], [tool.to_owned()])
}
