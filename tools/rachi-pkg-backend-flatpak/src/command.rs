//! The command lines of `flatpak`, as recorded in experiment E3.
//!
//! Every line starts with `env LC_ALL=C flatpak` and has `--user`: the
//! installation of the user, never the system one. Nothing here runs a
//! command. Changing commands have `--noninteractive`, so no question is
//! ever asked. Names come after `--` and are checked by [`crate::names`].

use rachi_agent::AgentError;

use crate::names;

/// Every column of `list`, kept as the experiment ran it: the parser in
/// [`crate::listing`] reads by position.
pub const LIST_COLUMNS: &str = "application,branch,origin,arch,ref,active,runtime,options";

fn flatpak(words: &[&str]) -> Vec<String> {
    ["env", "LC_ALL=C", "flatpak"]
        .iter()
        .chain(words)
        .map(|word| (*word).to_owned())
        .collect()
}

fn with_names(words: &[&str], values: &[String]) -> Vec<String> {
    let mut line = flatpak(words);
    line.push("--".to_owned());
    line.extend(values.iter().cloned());
    line
}

/// The partial ref of an application: `id`, or `id//branch`.
pub fn reference(id: &str, branch: Option<&str>) -> Result<String, AgentError> {
    let id = names::application(id)?;
    Ok(match branch {
        Some(branch) => format!("{id}//{}", names::branch(branch)?),
        None => id.to_owned(),
    })
}

/// Everything installed, applications and runtimes.
pub fn list() -> Vec<String> {
    let columns = format!("--columns={LIST_COLUMNS}");
    flatpak(&["list", "--user", &columns])
}

pub fn remotes() -> Vec<String> {
    flatpak(&["remotes", "--user", "--columns=name,url"])
}

/// What a remote offers.
pub fn remote_ls(remote: &str) -> Result<Vec<String>, AgentError> {
    let remote = names::remote(remote)?;
    Ok(with_names(
        &[
            "remote-ls",
            "--user",
            "--columns=application,branch,origin,ref",
        ],
        &[remote.to_owned()],
    ))
}

/// What a remote has newer than the installed.
pub fn remote_updates(remote: &str) -> Result<Vec<String>, AgentError> {
    let remote = names::remote(remote)?;
    Ok(with_names(
        &[
            "remote-ls",
            "--user",
            "--updates",
            "--columns=application,branch,origin,commit",
        ],
        &[remote.to_owned()],
    ))
}

pub fn info(id: &str, branch: Option<&str>) -> Result<Vec<String>, AgentError> {
    let mut values = vec![names::application(id)?.to_owned()];
    values.extend(
        branch
            .map(|branch| names::branch(branch).map(str::to_owned))
            .transpose()?,
    );
    Ok(with_names(&["info", "--user"], &values))
}

pub fn search(text: &str) -> Result<Vec<String>, AgentError> {
    let text = names::query(text)?;
    Ok(with_names(
        &["search", "--user", "--columns=application,branch,remotes"],
        &[text.to_owned()],
    ))
}

/// Installs from `remote`; the refs come from [`reference`].
pub fn install(remote: &str, references: &[String]) -> Result<Vec<String>, AgentError> {
    let mut values = vec![names::remote(remote)?.to_owned()];
    values.extend(references.iter().cloned());
    Ok(with_names(
        &["install", "--user", "--noninteractive"],
        &values,
    ))
}

pub fn uninstall(references: &[String]) -> Vec<String> {
    with_names(&["uninstall", "--user", "--noninteractive"], references)
}

/// Takes away the runtimes no installed application needs.
pub fn uninstall_unused() -> Vec<String> {
    flatpak(&["uninstall", "--user", "--noninteractive", "--unused"])
}

pub fn update() -> Vec<String> {
    flatpak(&["update", "--user", "--noninteractive"])
}
