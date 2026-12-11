//! The package backend of the system package manager, as the daemon of a
//! user uses it.
//!
//! It never runs as root. It reads through the commands of
//! [`query`](super::query) and asks for every change through the port
//! [`SystemSteps`], which the helper stands behind.
//!
//! # What the methods read
//!
//! | Method | Commands |
//! |---|---|
//! | `list_installed` | `-Qqe`, `-Qqm`, `-Q` |
//! | `info` | `-Qi`, and `-Si` when the package is not installed |
//! | `search` | `-Ss` |
//! | `list_updates` | `ln -s`, `unshare -r pacman -Sy --dbpath`, `-Qu --dbpath` |
//! | `install` | `-Qqe`, then the port |
//! | `remove` | `-Q`, then the port |
//!
//! # `list_installed` and `info` differ
//!
//! `list_installed` is what a person asked for: the packages installed
//! explicitly (`-Qqe`) that a repository knows (not `-Qqm`: those belong to
//! the `aur` section). `info` answers for any installed package, so
//! `installed` is true for one that is there only as a dependency, and that
//! package is not in `list_installed`.
//!
//! # What a change refuses and what it skips
//!
//! A version or any setting in a [`PkgRef`] is `input.invalid` before any
//! command: `pacman` installs what the repositories offer. `install` hands
//! the port only the names that are not installed explicitly yet; a package
//! installed as a dependency is handed over so that it is marked as asked
//! for, and an installed package with a newer version on offer is left to
//! `update` (installing one package of a newer repository state is a partial
//! upgrade). When nothing is left the port is not called at all, so nobody
//! is asked for a password for nothing. `remove` hands over only what is
//! installed. A dry run is [`SystemSteps::plan`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};
use rachi_host::{Host, HostError, Output};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::engine::{SystemOp, SystemSteps};
use rachi_pkg_core::errors::NOT_FOUND;
use rachi_pkg_core::types::{BackendId, PkgInfo, PkgRef, PkgUpdate};

use super::query::{self, BACKEND, check_name};

/// The databases the private one borrows its `local` from.
const SYSTEM_LOCAL_DATABASE: &str = "/var/lib/pacman/local";

/// What a call nobody can cancel is given.
static NEVER: AtomicBool = AtomicBool::new(false);

pub struct PacmanBackend<H: Host, S: SystemSteps> {
    host: H,
    steps: S,
    private_database: PathBuf,
}

impl<H: Host, S: SystemSteps> PacmanBackend<H, S> {
    /// `private_database` is a directory of the user, made when it is
    /// missing: `list_updates` refreshes the databases in it and reads the
    /// installed packages from the real ones through a link.
    pub fn new(host: H, steps: S, private_database: impl Into<PathBuf>) -> Self {
        Self {
            host,
            steps,
            private_database: private_database.into(),
        }
    }

    fn read(&mut self, line: &[String]) -> Result<Output> {
        let words: Vec<&str> = line.iter().map(String::as_str).collect();
        self.host.query(&words).map_err(host_failure)
    }

    fn explicit_names(&mut self) -> Result<BTreeSet<String>> {
        let output = self.read(&query::explicit_command())?;
        Ok(query::parse_names(&output)?.into_iter().collect())
    }

    fn installed_names(&mut self) -> Result<BTreeSet<String>> {
        let output = self.read(&query::installed_command(&[])?)?;
        Ok(query::parse_installed(&output)?
            .into_iter()
            .map(|info| info.name)
            .collect())
    }

    /// Hands `operation` to the port: planned for a dry run, else carried out
    /// with the job's progress and cancel flag.
    fn submit(&mut self, operation: &SystemOp, job: &mut Job<'_>) -> Result<()> {
        if job.dry_run() {
            return self.steps.plan(operation).map(drop);
        }
        let cancel = job.cancel_flag().unwrap_or(&NEVER);
        self.steps
            .apply(operation, &mut |progress| job.report(progress), cancel)
            .map(drop)
    }

    fn database_directory(&self) -> Result<&str> {
        self.private_database.to_str().ok_or_else(|| {
            AgentError::invalid_input("the private database path is not UTF-8").detail(
                "value",
                self.private_database.to_string_lossy().into_owned(),
            )
        })
    }

    /// The directory with the real `local` database linked in and fresh
    /// `sync` databases, made without root.
    fn refresh_private_database(&mut self) -> Result<String> {
        let directory = self.database_directory()?.to_owned();
        self.host
            .create_dir(Path::new(&directory))
            .map_err(host_failure)?;
        let local = Path::new(&directory).join("local");
        if !self.host.exists(&local).map_err(host_failure)? {
            let link = [
                "ln",
                "-s",
                "--",
                SYSTEM_LOCAL_DATABASE,
                &local.to_string_lossy(),
            ];
            let made = self.host.run(&link, None).map_err(host_failure)?;
            if !made.success() {
                return Err(refresh_failure(&made));
            }
        }
        let refresh = query::private_refresh_command(&directory)?;
        let words: Vec<&str> = refresh.iter().map(String::as_str).collect();
        let refreshed = self.host.run(&words, None).map_err(host_failure)?;
        if !refreshed.success() {
            return Err(refresh_failure(&refreshed));
        }
        Ok(directory)
    }
}

impl<H: Host, S: SystemSteps> PkgBackend for PacmanBackend<H, S> {
    fn id(&self) -> BackendId {
        BackendId::new(BACKEND).expect("the id is well formed")
    }

    fn caps(&self) -> CapSet {
        CapSet::of(&[pkg::SEARCH])
    }

    fn search(&mut self, text: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        let output = self.read(&query::search_command(&literal(text))?)?;
        Ok(query::parse_search(&output)?
            .iter()
            .map(PkgInfo::package)
            .map(|found| PkgRef {
                version: None,
                ..found
            })
            .collect())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        let name = check_name(&package.name)?;
        let installed = self.read(&query::installed_info_command(&[name])?)?;
        match query::parse_installed_info(&installed) {
            Err(error) if error.id() == NOT_FOUND.id => {
                let offered = self.read(&query::sync_info_command(&[name])?)?;
                first(query::parse_sync_info(&offered)?, name)
            }
            found => first(found?, name),
        }
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let names = names_of(packages)?;
        if names.is_empty() {
            return Ok(());
        }
        let explicit = self.explicit_names()?;
        let missing: Vec<String> = names
            .into_iter()
            .filter(|name| !explicit.contains(name))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        self.submit(&SystemOp::Install { names: missing }, job)
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let names = names_of(packages)?;
        if names.is_empty() {
            return Ok(());
        }
        let installed = self.installed_names()?;
        let present: Vec<String> = names
            .into_iter()
            .filter(|name| installed.contains(name))
            .collect();
        if present.is_empty() {
            return Ok(());
        }
        self.submit(&SystemOp::Remove { names: present }, job)
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        self.submit(&SystemOp::Update, job)
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        let explicit = self.explicit_names()?;
        let foreign: BTreeSet<String> = query::parse_names(&self.read(&query::foreign_command())?)?
            .into_iter()
            .collect();
        let output = self.read(&query::installed_command(&[])?)?;
        Ok(query::parse_installed(&output)?
            .into_iter()
            .filter(|info| explicit.contains(&info.name) && !foreign.contains(&info.name))
            .collect())
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        let directory = self.refresh_private_database()?;
        let output = self.read(&query::upgradable_command(Some(&directory))?)?;
        query::parse_updates(&output)
    }
}

/// The names of `packages`, after the refusals: pacman has no say over a
/// version and takes no setting.
fn names_of(packages: &[PkgRef]) -> Result<Vec<String>> {
    packages
        .iter()
        .map(|package| {
            if let Some(version) = &package.version {
                return Err(refusal(package, "a version", version));
            }
            if let Some(key) = package.settings.keys().next() {
                return Err(refusal(package, "the setting", key));
            }
            check_name(&package.name).map(str::to_owned)
        })
        .collect()
}

fn refusal(package: &PkgRef, what: &str, value: &str) -> AgentError {
    AgentError::invalid_input(format!(
        "pacman cannot honour {what} for `{}`: it installs what the repositories offer",
        package.name
    ))
    .detail("value", value)
    .detail("expected", "a package name alone")
}

fn first(mut found: Vec<PkgInfo>, name: &str) -> Result<PkgInfo> {
    if found.is_empty() {
        return Err(query::failed(format!(
            "no description of `{name}` was printed"
        )));
    }
    Ok(found.swap_remove(0))
}

/// `-Ss` reads a regular expression; the text asked for is a literal one.
fn literal(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for symbol in text.chars() {
        if "\\.^$*+?()[]{}|".contains(symbol) {
            escaped.push('\\');
        }
        escaped.push(symbol);
    }
    escaped
}

fn host_failure(error: HostError) -> AgentError {
    query::failed(format!("{}: {}", error.operation(), error.cause()))
}

fn refresh_failure(output: &Output) -> AgentError {
    let said = query::failure(output);
    let reason = said
        .details()
        .get("reason")
        .and_then(|reason| reason.as_str())
        .unwrap_or_else(|| said.message());
    query::failed(format!(
        "the updates cannot be listed: the private database was not refreshed \
         (it needs unprivileged user namespaces and a mirror that answers): {reason}"
    ))
}
