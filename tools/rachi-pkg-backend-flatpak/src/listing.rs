//! The output of the reading commands of `flatpak`, parsed.
//!
//! Columns are separated by a tab, there is no header, and an empty answer
//! is empty text (experiment E3). A line of another shape is `pkg.failed`
//! with `changed: false`: guessing would be worse than saying so.

use rachi_agent::AgentError;
use rachi_pkg_core::errors;

use crate::backend_id;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Application,
    Runtime,
}

/// One line of `list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub branch: String,
    pub remote: String,
    /// The first 12 characters of the commit.
    pub commit: String,
    pub kind: Kind,
}

/// One line of `remote-ls`: an application or a runtime a remote offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    pub id: String,
    pub branch: String,
    pub remote: String,
    /// `app/id/arch/branch` or `runtime/…`, or the commit of an update.
    pub last: String,
}

impl Offered {
    pub fn is_application(&self) -> bool {
        self.last.starts_with("app/")
    }
}

/// One line of `search`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub id: String,
    pub remote: Option<String>,
}

fn unexpected(what: &str, line: &str) -> AgentError {
    errors::failed(
        &backend_id(),
        &format!("`flatpak` printed a line of another shape ({what}): {line}"),
        false,
    )
}

fn rows<'text>(
    text: &'text str,
    columns: usize,
    what: &str,
) -> Result<Vec<Vec<&'text str>>, AgentError> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < columns {
                return Err(unexpected(what, line));
            }
            Ok(fields)
        })
        .collect()
}

/// `list` with [`crate::command::LIST_COLUMNS`]. The `ref` column has no
/// `app/` or `runtime/` in it; the last column, `options`, has `runtime`
/// for a runtime.
pub fn parse_list(text: &str) -> Result<Vec<Installed>, AgentError> {
    rows(text, 6, "list")?
        .into_iter()
        .map(|fields| {
            let runtime = fields
                .get(7)
                .is_some_and(|options| options.contains("runtime"));
            let kind = if runtime {
                Kind::Runtime
            } else {
                Kind::Application
            };
            Ok(Installed {
                id: fields[0].to_owned(),
                branch: fields[1].to_owned(),
                remote: fields[2].to_owned(),
                commit: fields[5].to_owned(),
                kind,
            })
        })
        .collect()
}

/// `remote-ls` with the columns `application,branch,origin` and a fourth
/// that is the ref or the commit.
pub fn parse_offered(text: &str) -> Result<Vec<Offered>, AgentError> {
    Ok(rows(text, 4, "remote-ls")?
        .into_iter()
        .map(|fields| Offered {
            id: fields[0].to_owned(),
            branch: fields[1].to_owned(),
            remote: fields[2].to_owned(),
            last: fields[3].to_owned(),
        })
        .collect())
}

/// The names of the configured remotes.
pub fn parse_remotes(text: &str) -> Result<Vec<String>, AgentError> {
    Ok(rows(text, 1, "remotes")?
        .into_iter()
        .map(|fields| fields[0].to_owned())
        .collect())
}

/// `search` with the columns `application,branch,remotes`. The text for no
/// hit is from the recording; the columns are from the help only: the
/// test repository had no appstream data.
pub fn parse_search(text: &str) -> Result<Vec<Found>, AgentError> {
    if text.trim() == "No matches found" {
        return Ok(Vec::new());
    }
    Ok(rows(text, 3, "search")?
        .into_iter()
        .map(|fields| Found {
            id: fields[0].to_owned(),
            remote: fields[2]
                .split(',')
                .next()
                .filter(|remote| !remote.is_empty())
                .map(str::to_owned),
        })
        .collect())
}

/// `Installed Size: 1.5 kB` of `info`, in bytes. The unit is the SI one of
/// GLib, so the number is rounded.
pub fn parse_size(info: &str) -> Option<u64> {
    let value = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("Installed Size:"))?;
    let (number, unit) = value.trim().split_once(char::is_whitespace)?;
    let number: f64 = number.parse().ok()?;
    let factor = match unit.trim() {
        "bytes" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * factor).round() as u64)
}
