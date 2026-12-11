//! The output of the reading commands of `pacman`, parsed, and the command
//! lines that ask for it.
//!
//! Nothing here runs a command: a builder returns an argument list, a parser
//! takes the [`Output`] of a command that somebody ran. The rules, from the
//! recordings of experiment E2:
//!
//! - every command line starts with `env LC_ALL=C pacman`, so the text never
//!   depends on the language of the machine;
//! - a failed command is exit code 1 whatever went wrong, and its reason is
//!   on stdout or on stderr, so both are read;
//! - a list that is empty is exit code 1 with nothing printed; exit code 1
//!   with any text is an error;
//! - text of an unexpected shape is `pkg.failed` with `changed: false`.

use rachi_agent::AgentError;
use rachi_host::Output;
use rachi_pkg_core::errors::{FAILED, NOT_FOUND};
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgUpdate};

/// The id of this backend in every type of `rachi-pkg-core`.
pub const BACKEND: &str = "pacman";

const PRINT_FORMAT: &str = "%n %v %r %s";
const REMOVAL_PRINT_FORMAT: &str = "%n %v";
const DATABASE_CLEAN: &str = "No database errors have been found!";

/// A package a planned operation would install or upgrade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedTarget {
    pub name: String,
    pub version: String,
    pub repository: String,
    /// Bytes still to download: `0` when the file is in the cache. It is not
    /// the size of the package.
    pub download_bytes: u64,
}

/// A package a planned removal would take away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalTarget {
    pub name: String,
    pub version: String,
}

/// One thing `pacman -Dk` complains about.
///
/// `Damaged` is from a recording. `Dependency` (`missing 'X' dependency for
/// 'Y'`, `'X' conflicts with 'Y'`) and `Other` are from knowledge of pacman:
/// no recording has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseProblem {
    Damaged {
        /// As pacman names it: `<name>-<version>-<release>`.
        entry: String,
        problem: String,
    },
    Dependency {
        text: String,
    },
    Other {
        text: String,
    },
}

/// Refuses with `input.invalid` (exit code 2) a name that could be taken for
/// an option, or that no package has.
pub fn check_name(name: &str) -> Result<&str, AgentError> {
    let allowed = |symbol: char| symbol.is_ascii_alphanumeric() || "@._+-".contains(symbol);
    if !name.is_empty() && !name.starts_with('-') && name.chars().all(allowed) {
        return Ok(name);
    }
    Err(
        AgentError::invalid_input(format!("`{name}` is not a package name"))
            .detail("value", name)
            .detail(
                "expected",
                "letters, digits and @ . _ + -, not starting with -",
            ),
    )
}

pub(crate) fn command(options: &[&str], names: &[&str]) -> Result<Vec<String>, AgentError> {
    let names = names
        .iter()
        .map(|name| check_name(name))
        .collect::<Result<Vec<_>, _>>()?;
    let mut line: Vec<String> = ["env", "LC_ALL=C", "pacman"]
        .into_iter()
        .chain(options.iter().copied())
        .map(str::to_owned)
        .collect();
    if !names.is_empty() {
        line.push("--".to_owned());
        line.extend(names.into_iter().map(str::to_owned));
    }
    Ok(line)
}

/// `-Qqe`: the names installed on purpose.
pub fn explicit_command() -> Vec<String> {
    fixed(&["-Qqe"])
}

/// `-Qqm`: the names of packages no repository knows.
pub fn foreign_command() -> Vec<String> {
    fixed(&["-Qqm"])
}

/// `-Q`: every installed package, or the named ones.
pub fn installed_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-Q"], names)
}

/// `-Qi`: the description of installed packages.
pub fn installed_info_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-Qi"], names)
}

/// `-Si`: the description of packages as the repositories offer them.
pub fn sync_info_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&["-Si"], names)
}

/// `-Ss`: the packages whose name or description matches the pattern.
pub fn search_command(pattern: &str) -> Result<Vec<String>, AgentError> {
    if pattern.is_empty() || pattern.starts_with('-') || pattern.contains(['\n', '\0']) {
        return Err(AgentError::invalid_input(
            "a search pattern is not empty, does not start with - and has one line",
        )
        .detail("value", pattern));
    }
    Ok(["env", "LC_ALL=C", "pacman", "-Ss", "--", pattern]
        .map(str::to_owned)
        .to_vec())
}

/// `-Qu`: what the databases already known would upgrade; `dbpath` names a
/// private database that needs no root.
pub fn upgradable_command(dbpath: Option<&str>) -> Result<Vec<String>, AgentError> {
    with_dbpath(&["-Qu"], dbpath)
}

/// `unshare -r pacman -Sy` on a private database: refreshes it without root.
pub fn private_refresh_command(dbpath: &str) -> Result<Vec<String>, AgentError> {
    let mut line = vec!["unshare".to_owned(), "-r".to_owned()];
    line.extend(with_dbpath(&["-Sy"], Some(dbpath))?);
    line.extend(["--logfile", "/dev/null"].map(str::to_owned));
    Ok(line)
}

fn with_dbpath(options: &[&str], dbpath: Option<&str>) -> Result<Vec<String>, AgentError> {
    let mut line = fixed(options);
    if let Some(path) = dbpath {
        if path.is_empty() || path.starts_with('-') || path.contains(['\n', '\0']) {
            return Err(AgentError::invalid_input(
                "a database path is not empty and does not start with -",
            )
            .detail("value", path));
        }
        line.extend(["--dbpath".to_owned(), path.to_owned()]);
    }
    Ok(line)
}

/// `-S --print`: what installing the names would fetch, dependencies first.
pub fn plan_install_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    plan_command("-S", PRINT_FORMAT, names)
}

/// `-Rs --print`: what removing the names would take away, the dependencies
/// nothing else needs included.
pub fn plan_remove_command(names: &[&str]) -> Result<Vec<String>, AgentError> {
    plan_command("-Rs", REMOVAL_PRINT_FORMAT, names)
}

/// `-Su --print`: what a system upgrade of the known databases would fetch.
pub fn plan_upgrade_command(dbpath: Option<&str>) -> Result<Vec<String>, AgentError> {
    with_dbpath(&["-Su", "--print", "--print-format", PRINT_FORMAT], dbpath)
}

/// `-Dk`: whether every entry of the database is whole.
pub fn database_check_command() -> Vec<String> {
    fixed(&["-Dk"])
}

pub(crate) fn fixed(options: &[&str]) -> Vec<String> {
    ["env", "LC_ALL=C", "pacman"]
        .into_iter()
        .chain(options.iter().copied())
        .map(str::to_owned)
        .collect()
}

fn plan_command(operation: &str, format: &str, names: &[&str]) -> Result<Vec<String>, AgentError> {
    command(&[operation, "--print", "--print-format", format], names)
}

/// The names of `-Qqe` or `-Qqm`.
pub fn parse_names(output: &Output) -> Result<Vec<String>, AgentError> {
    let text = list_text(output)?;
    text.lines()
        .map(|line| check_listed_name(line).map(str::to_owned))
        .collect()
}

/// `-Q`: `name version` per line.
pub fn parse_installed(output: &Output) -> Result<Vec<PkgInfo>, AgentError> {
    let text = whole_text(output)?;
    text.lines()
        .map(|line| {
            let [name, version] = fields::<2>(line)?;
            package(name, version, None, true)
        })
        .collect()
}

/// `-Qi`: the blocks of installed packages.
pub fn parse_installed_info(output: &Output) -> Result<Vec<PkgInfo>, AgentError> {
    parse_blocks(&whole_text(output)?, true)
}

/// `-Si`: the blocks of packages of the repositories, with the repository
/// as the origin.
pub fn parse_sync_info(output: &Output) -> Result<Vec<PkgInfo>, AgentError> {
    parse_blocks(&whole_text(output)?, false)
}

/// `-Ss`: two lines per hit.
pub fn parse_search(output: &Output) -> Result<Vec<PkgInfo>, AgentError> {
    let text = list_text(output)?;
    let mut lines = text.lines();
    let mut found = Vec::new();
    while let Some(head) = lines.next() {
        let description = lines
            .next()
            .and_then(|line| line.strip_prefix("    "))
            .ok_or_else(|| unexpected("a search hit without its description line", head))?;
        let (address, rest) = head
            .split_once(' ')
            .ok_or_else(|| unexpected("a search hit", head))?;
        let (repository, name) = address
            .split_once('/')
            .ok_or_else(|| unexpected("a search hit", head))?;
        let version = rest
            .split(' ')
            .next()
            .filter(|version| !version.is_empty())
            .ok_or_else(|| unexpected("a search hit", head))?;
        let mut info = package(name, version, Some(repository), rest.contains("[installed"))?;
        info.description = Some(description.to_owned());
        found.push(info);
    }
    Ok(found)
}

/// `-Qu`: `name old -> new` per line. A package in `IgnorePkg` is printed
/// with a trailing `[ignored]` and is left out: an update would not bring it.
pub fn parse_updates(output: &Output) -> Result<Vec<PkgUpdate>, AgentError> {
    let text = list_text(output)?;
    let mut updates = Vec::new();
    for line in text.lines() {
        let (entry, ignored) = match line.strip_suffix(" [ignored]") {
            Some(entry) => (entry, true),
            None => (line, false),
        };
        let [name, from, "->", to] = fields::<4>(entry)? else {
            return Err(unexpected("an update", line));
        };
        if !ignored {
            updates.push(PkgUpdate {
                backend: backend_id()?,
                name: check_listed_name(name)?.to_owned(),
                from: from.to_owned(),
                to: to.to_owned(),
            });
        }
    }
    Ok(updates)
}

/// `-S --print` and `-Su --print` with the format `%n %v %r %s`. Nothing
/// printed and exit code 0 is a plan of nothing.
pub fn parse_plan(output: &Output) -> Result<Vec<PlannedTarget>, AgentError> {
    let text = whole_text(output)?;
    text.lines()
        .map(|line| {
            let [name, version, repository, bytes] = fields::<4>(line)?;
            Ok(PlannedTarget {
                name: check_listed_name(name)?.to_owned(),
                version: version.to_owned(),
                repository: repository.to_owned(),
                download_bytes: bytes
                    .parse()
                    .map_err(|_| unexpected("a download size", line))?,
            })
        })
        .collect()
}

/// `-Rs --print` with the format `%n %v`.
pub fn parse_removal_plan(output: &Output) -> Result<Vec<RemovalTarget>, AgentError> {
    let text = whole_text(output)?;
    text.lines()
        .map(|line| {
            let [name, version] = fields::<2>(line)?;
            Ok(RemovalTarget {
                name: check_listed_name(name)?.to_owned(),
                version: version.to_owned(),
            })
        })
        .collect()
}

/// `-Dk`: no problems when the database is whole, else every `error: ` line.
pub fn parse_database_check(output: &Output) -> Result<Vec<DatabaseProblem>, AgentError> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.success() {
        let clean = stdout.trim() == DATABASE_CLEAN || stdout.trim().is_empty();
        return if clean && stderr.trim().is_empty() {
            Ok(Vec::new())
        } else {
            Err(unexpected("the answer of a clean database", &stdout))
        };
    }
    if output.status != 1 || stderr.trim().is_empty() {
        return Err(failure(output));
    }
    stderr.lines().map(database_problem).collect()
}

fn database_problem(line: &str) -> Result<DatabaseProblem, AgentError> {
    let text = line
        .strip_prefix("error: ")
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| unexpected("a problem of the database", line))?;
    let damaged = text
        .strip_prefix('\'')
        .and_then(|rest| rest.split_once("': "))
        .filter(|(entry, problem)| !entry.is_empty() && !problem.is_empty());
    if let Some((entry, problem)) = damaged {
        return Ok(DatabaseProblem::Damaged {
            entry: entry.to_owned(),
            problem: problem.to_owned(),
        });
    }
    let text = text.to_owned();
    if text.starts_with("missing '") || text.contains("' conflicts with '") {
        Ok(DatabaseProblem::Dependency { text })
    } else {
        Ok(DatabaseProblem::Other { text })
    }
}

/// stdout of a command that must succeed.
fn whole_text(output: &Output) -> Result<String, AgentError> {
    if output.success() {
        Ok(output.stdout_text())
    } else {
        Err(failure(output))
    }
}

/// stdout of a command whose empty answer is exit code 1 and nothing printed.
fn list_text(output: &Output) -> Result<String, AgentError> {
    let silent = output
        .stdout
        .iter()
        .chain(&output.stderr)
        .all(u8::is_ascii_whitespace);
    if output.status == 1 && silent {
        return Ok(String::new());
    }
    whole_text(output)
}

fn backend_id() -> Result<BackendId, AgentError> {
    BackendId::new(BACKEND)
}

fn package(
    name: &str,
    version: &str,
    origin: Option<&str>,
    installed: bool,
) -> Result<PkgInfo, AgentError> {
    Ok(PkgInfo {
        backend: backend_id()?,
        name: check_listed_name(name)?.to_owned(),
        version: Some(version.to_owned()),
        requested: None,
        description: None,
        origin: origin.map(str::to_owned),
        size: None,
        installed,
    })
}

fn check_listed_name(name: &str) -> Result<&str, AgentError> {
    check_name(name).map_err(|_| unexpected("a package name", name))
}

fn fields<const COUNT: usize>(line: &str) -> Result<[&str; COUNT], AgentError> {
    let parts: Vec<&str> = line.split(' ').collect();
    parts
        .try_into()
        .ok()
        .filter(|parts: &[&str; COUNT]| parts.iter().all(|part| !part.is_empty()))
        .ok_or_else(|| unexpected("a line of fields", line))
}

fn parse_blocks(text: &str, installed: bool) -> Result<Vec<PkgInfo>, AgentError> {
    let mut packages = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if !block.is_empty() {
                packages.push(parse_block(&block, installed)?);
                block.clear();
            }
        } else {
            block.push(line);
        }
    }
    if packages.is_empty() {
        return Err(unexpected("a description", text));
    }
    Ok(packages)
}

fn parse_block(lines: &[&str], installed: bool) -> Result<PkgInfo, AgentError> {
    let mut keys: Vec<(&str, &str)> = Vec::new();
    for line in lines {
        if line.starts_with(' ') {
            keys.last()
                .ok_or_else(|| unexpected("a description", line))?;
            continue;
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| unexpected("a description line", line))?;
        keys.push((key.trim(), value.trim()));
    }
    let value_of = |wanted: &str| {
        keys.iter()
            .find(|(key, _)| *key == wanted)
            .map(|(_, value)| *value)
    };
    let name =
        value_of("Name").ok_or_else(|| unexpected("a description without Name", lines[0]))?;
    let version =
        value_of("Version").ok_or_else(|| unexpected("a description without Version", name))?;
    let mut info = package(name, version, value_of("Repository"), installed)?;
    info.description = value_of("Description").map(str::to_owned);
    info.size = value_of("Installed Size").map(parse_size).transpose()?;
    Ok(info)
}

/// `17.00 B`, `4.77 MiB`: pacman's rounding, back to bytes.
fn parse_size(text: &str) -> Result<u64, AgentError> {
    let (number, unit) = text
        .split_once(' ')
        .ok_or_else(|| unexpected("a size", text))?;
    let shift = match unit {
        "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        "PiB" => 50,
        _ => return Err(unexpected("a size unit", text)),
    };
    let amount: f64 = number
        .parse()
        .ok()
        .filter(|amount: &f64| amount.is_finite() && *amount >= 0.0)
        .ok_or_else(|| unexpected("a size", text))?;
    Ok((amount * (1u64 << shift) as f64).round() as u64)
}

/// What a failed command says, as the error that tells the cases apart: an
/// unknown name is `pkg.not_found`, everything else `pkg.failed` and nothing
/// changed.
pub(crate) fn failure(output: &Output) -> AgentError {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = [stdout.trim(), stderr.trim()]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(name) = text.lines().find_map(unknown_name) {
        return AgentError::new(NOT_FOUND, format!("no package `{name}`"))
            .detail("backend", BACKEND)
            .detail("package", name);
    }
    let reason = if text.is_empty() {
        format!(
            "pacman exited with status {} and said nothing",
            output.status
        )
    } else {
        text
    };
    failed(reason)
}

pub(crate) fn unknown_name(line: &str) -> Option<&str> {
    let line = line.strip_prefix("error: ")?;
    if let Some(name) = line.strip_prefix("target not found: ") {
        return Some(name);
    }
    line.strip_prefix("package '")?
        .strip_suffix("' was not found")
}

fn unexpected(what: &str, text: &str) -> AgentError {
    failed(format!(
        "pacman printed something that is not {what}: {text:?}"
    ))
}

pub(crate) fn failed(reason: String) -> AgentError {
    AgentError::new(FAILED, format!("pacman failed: {reason}"))
        .detail("backend", BACKEND)
        .detail("changed", false)
        .detail("reason", reason)
}
