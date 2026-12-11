//! `PkgBackend` over `flatpak`.
//!
//! Every changing command is followed by a look at `flatpak list`: an exit
//! code of 0 is not success until the list shows the change, and a failure
//! says what the list shows had changed. Nothing here asks the tool a
//! question and nothing touches the system installation.

use std::collections::BTreeMap;

use rachi_agent::AgentError;
use rachi_caps::{CapSet, pkg};
use rachi_host::{Host, HostError, Output};
use rachi_pkg_core::backend::{Job, PkgBackend, Result};
use rachi_pkg_core::errors;
use rachi_pkg_core::types::{BackendId, Phase, PkgInfo, PkgRef, PkgUpdate, Progress};
use serde_json::Value;

use crate::failure::{self, with_left_behind};
use crate::listing::{self, Installed, Kind, Offered};
use crate::progress::JobWatch;
use crate::{DEFAULT_REMOTE, backend_id, command, names};

/// A package as asked for, checked.
struct Target {
    id: String,
    branch: Option<String>,
    remote: String,
}

impl Target {
    fn parse(package: &PkgRef) -> Result<Self> {
        if let Some(unknown) = package.settings.keys().find(|key| key.as_str() != "remote") {
            return Err(AgentError::invalid_input(format!(
                "`{unknown}` is not a setting of a flatpak application"
            ))
            .detail("value", unknown.as_str())
            .detail("expected", "remote"));
        }
        let remote = match package.settings.get("remote") {
            None => DEFAULT_REMOTE,
            Some(Value::String(remote)) => remote,
            Some(other) => {
                return Err(AgentError::invalid_input(format!(
                    "the setting `remote` of {} is a name, not {other}",
                    package.name
                )));
            }
        };
        Ok(Self {
            id: names::application(&package.name)?.to_owned(),
            branch: package
                .version
                .as_deref()
                .map(|branch| names::branch(branch).map(str::to_owned))
                .transpose()?,
            remote: names::remote(remote)?.to_owned(),
        })
    }

    fn reference(&self) -> Result<String> {
        command::reference(&self.id, self.branch.as_deref())
    }

    fn is(&self, installed: &Installed) -> bool {
        installed.kind == Kind::Application
            && installed.id == self.id
            && self
                .branch
                .as_ref()
                .is_none_or(|branch| *branch == installed.branch)
    }

    fn is_offered(&self, offered: &Offered) -> bool {
        offered.is_application()
            && offered.id == self.id
            && self
                .branch
                .as_ref()
                .is_none_or(|branch| *branch == offered.branch)
    }
}

/// Why a changing command did not end well.
enum Stopped {
    Cancelled,
    Failed(Output),
    Unrunnable(HostError),
}

pub struct FlatpakBackend<H: Host> {
    host: H,
}

impl<H: Host> FlatpakBackend<H> {
    /// Refuses when run as root: the installation is the user's.
    pub fn new(host: H) -> Result<Self> {
        if host.effective_uid() == 0 {
            return Err(AgentError::invalid_input(
                "the flatpak backend works on the installation of a user and refuses to run as \
                 root; start it as the user",
            ));
        }
        Ok(Self { host })
    }

    fn failed(reason: &str, changed: bool) -> AgentError {
        errors::failed(&backend_id(), reason, changed)
    }

    fn unrunnable(error: &HostError) -> String {
        format!("{}: {}", error.operation(), error.cause())
    }

    /// Runs a reading command; a failure of the tool changed nothing.
    fn read(&mut self, line: &[String]) -> Result<String> {
        let words: Vec<&str> = line.iter().map(String::as_str).collect();
        let output = self
            .host
            .query(&words)
            .map_err(|error| Self::failed(&Self::unrunnable(&error), false))?;
        if output.success() {
            Ok(output.stdout_text())
        } else {
            Err(failure::error_of(&output, ""))
        }
    }

    fn installed(&mut self) -> Result<Vec<Installed>> {
        listing::parse_list(&self.read(&command::list())?)
    }

    fn applications(&mut self) -> Result<Vec<Installed>> {
        let mut all = self.installed()?;
        all.retain(|entry| entry.kind == Kind::Application);
        Ok(all)
    }

    /// The remote has to be configured; adding one is not this backend's
    /// business.
    fn require_remote(&mut self, remote: &str) -> Result<()> {
        if listing::parse_remotes(&self.read(&command::remotes())?)?
            .iter()
            .any(|known| known == remote)
        {
            return Ok(());
        }
        Err(Self::failed(
            &format!(
                "the remote `{remote}` is not configured for the user; add it first, for \
                 flathub: flatpak remote-add --user --if-not-exists flathub \
                 https://dl.flathub.org/repo/flathub.flatpakrepo"
            ),
            false,
        ))
    }

    fn offered(&mut self, remote: &str) -> Result<Vec<Offered>> {
        self.require_remote(remote)?;
        let mut offered = listing::parse_offered(&self.read(&command::remote_ls(remote)?)?)?;
        offered.retain(Offered::is_application);
        Ok(offered)
    }

    fn info_of(installed: &Installed, size: Option<u64>) -> PkgInfo {
        PkgInfo {
            backend: backend_id(),
            name: installed.id.clone(),
            version: Some(installed.commit.clone()),
            requested: Some(installed.branch.clone()),
            description: None,
            origin: Some(installed.remote.clone()),
            size,
            installed: true,
        }
    }

    /// What changed in the list since `before`, in words; empty for nothing.
    fn left_behind(&mut self, before: &[Installed]) -> String {
        let after = match self.installed() {
            Ok(after) => after,
            Err(error) => {
                return format!("the list could not be read afterwards: {}", error.message());
            }
        };
        let key = |entry: &Installed| (entry.id.clone(), entry.branch.clone());
        let old: BTreeMap<_, _> = before
            .iter()
            .map(|entry| (key(entry), &entry.commit))
            .collect();
        let new: BTreeMap<_, _> = after
            .iter()
            .map(|entry| (key(entry), &entry.commit))
            .collect();
        let mut what = Vec::new();
        for ((id, branch), commit) in &new {
            match old.get(&(id.clone(), branch.clone())) {
                None => what.push(format!("{id}//{branch} was added")),
                Some(was) if was != commit => what.push(format!("{id}//{branch} was updated")),
                Some(_) => {}
            }
        }
        for (id, branch) in old.keys() {
            if !new.contains_key(&(id.clone(), branch.clone())) {
                what.push(format!("{id}//{branch} was removed"));
            }
        }
        what.join("; ")
    }

    /// Runs one changing command watched. On any failure, and on a stop,
    /// looks at the list and says what it left behind compared with `before`.
    fn change(&mut self, line: &[String], job: &mut Job<'_>, before: &[Installed]) -> Result<()> {
        let stopped = if job.is_cancelled() {
            Stopped::Cancelled
        } else {
            let words: Vec<&str> = line.iter().map(String::as_str).collect();
            let mut watch = JobWatch::new(job);
            match self.host.follow(&words, &mut watch) {
                Ok(_) if rachi_host::Watch::cancelled(&watch) => Stopped::Cancelled,
                Ok(output) if output.success() => return Ok(()),
                Ok(output) => Stopped::Failed(output),
                Err(error) => Stopped::Unrunnable(error),
            }
        };
        let left = self.left_behind(before);
        Err(match stopped {
            Stopped::Cancelled => {
                Self::failed(&with_left_behind("cancelled", &left), !left.is_empty())
            }
            Stopped::Failed(output) => failure::error_of(&output, &left),
            Stopped::Unrunnable(error) => Self::failed(
                &with_left_behind(&Self::unrunnable(&error), &left),
                !left.is_empty(),
            ),
        })
    }

    /// The tool said yes; the list has to agree.
    fn confirm(
        &mut self,
        before: &[Installed],
        holds: impl Fn(&[Installed]) -> Option<String>,
    ) -> Result<()> {
        let after = self.installed()?;
        let Some(disagreement) = holds(&after) else {
            return Ok(());
        };
        let left = self.left_behind(before);
        Err(Self::failed(
            &with_left_behind(&format!("flatpak exited with 0, but {disagreement}"), &left),
            !left.is_empty(),
        ))
    }
}

impl<H: Host> PkgBackend for FlatpakBackend<H> {
    fn id(&self) -> BackendId {
        backend_id()
    }

    fn caps(&self) -> CapSet {
        CapSet::of(&[pkg::SEARCH])
    }

    fn search(&mut self, query: &str) -> Result<Vec<PkgRef>> {
        self.require(pkg::SEARCH)?;
        let text = self.read(&command::search(query)?)?;
        Ok(listing::parse_search(&text)?
            .into_iter()
            .map(|found| {
                let package = PkgRef::new(backend_id(), found.id);
                match found.remote {
                    Some(remote) => package.with_setting("remote", remote),
                    None => package,
                }
            })
            .collect())
    }

    fn info(&mut self, package: &PkgRef) -> Result<PkgInfo> {
        let target = Target::parse(package)?;
        if let Some(installed) = self
            .applications()?
            .into_iter()
            .find(|entry| target.is(entry))
        {
            let line = command::info(&installed.id, Some(&installed.branch))?;
            let size = listing::parse_size(&self.read(&line)?);
            return Ok(Self::info_of(&installed, size));
        }
        let offered = self.offered(&target.remote)?;
        match offered.iter().find(|entry| target.is_offered(entry)) {
            Some(entry) => Ok(PkgInfo {
                backend: backend_id(),
                name: entry.id.clone(),
                version: None,
                requested: None,
                description: None,
                origin: Some(entry.remote.clone()),
                size: None,
                installed: false,
            }),
            None => Err(errors::not_found(&backend_id(), &target.id)),
        }
    }

    fn install(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let targets = packages
            .iter()
            .map(Target::parse)
            .collect::<Result<Vec<_>>>()?;
        let before = self.installed()?;
        let missing: Vec<&Target> = targets
            .iter()
            .filter(|target| !before.iter().any(|entry| target.is(entry)))
            .collect();
        let mut by_remote: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for target in &missing {
            by_remote
                .entry(&target.remote)
                .or_default()
                .push(target.reference()?);
        }
        for remote in by_remote.keys() {
            let offered = self.offered(remote)?;
            for target in missing.iter().filter(|target| target.remote == *remote) {
                if !offered.iter().any(|entry| target.is_offered(entry)) {
                    return Err(errors::not_found(&backend_id(), &target.id));
                }
            }
        }
        if job.dry_run() || missing.is_empty() {
            return Ok(());
        }
        job.report(Progress::of(Phase::Resolve));
        for (remote, references) in &by_remote {
            self.change(&command::install(remote, references)?, job, &before)?;
        }
        self.confirm(&before, |after| {
            let absent = targets
                .iter()
                .find(|target| !after.iter().any(|entry| target.is(entry)))?;
            Some(format!("{} is not in its list", absent.id))
        })
    }

    fn remove(&mut self, packages: &[PkgRef], job: &mut Job<'_>) -> Result<()> {
        let targets = packages
            .iter()
            .map(Target::parse)
            .collect::<Result<Vec<_>>>()?;
        let before = self.installed()?;
        let present: Vec<&Target> = targets
            .iter()
            .filter(|target| before.iter().any(|entry| target.is(entry)))
            .collect();
        if job.dry_run() || present.is_empty() {
            return Ok(());
        }
        let references = present
            .iter()
            .map(|target| target.reference())
            .collect::<Result<Vec<_>>>()?;
        job.report(Progress::of(Phase::Resolve));
        self.change(&command::uninstall(&references), job, &before)?;
        self.change(&command::uninstall_unused(), job, &before)?;
        self.confirm(&before, |after| {
            let left = present
                .iter()
                .find(|target| after.iter().any(|entry| target.is(entry)))?;
            Some(format!("{} is still in its list", left.id))
        })
    }

    fn update(&mut self, job: &mut Job<'_>) -> Result<()> {
        if job.dry_run() {
            return Ok(());
        }
        let before = self.installed()?;
        job.report(Progress::of(Phase::Resolve));
        self.change(&command::update(), job, &before)?;
        let pending = self.list_updates()?;
        if let Some(first) = pending.first() {
            let left = self.left_behind(&before);
            return Err(Self::failed(
                &with_left_behind(
                    &format!(
                        "flatpak exited with 0, but {} still has a newer version offered",
                        first.name
                    ),
                    &left,
                ),
                !left.is_empty(),
            ));
        }
        Ok(())
    }

    fn list_installed(&mut self) -> Result<Vec<PkgInfo>> {
        Ok(self
            .applications()?
            .iter()
            .map(|entry| Self::info_of(entry, None))
            .collect())
    }

    fn list_updates(&mut self) -> Result<Vec<PkgUpdate>> {
        let installed = self.applications()?;
        let mut remotes: Vec<&str> = installed
            .iter()
            .map(|entry| entry.remote.as_str())
            .collect();
        remotes.sort_unstable();
        remotes.dedup();
        let mut updates = Vec::new();
        for remote in remotes {
            let text = self.read(&command::remote_updates(remote)?)?;
            for row in listing::parse_offered(&text)? {
                let known = installed.iter().find(|entry| {
                    entry.id == row.id && entry.branch == row.branch && entry.remote == remote
                });
                if let Some(entry) = known {
                    updates.push(PkgUpdate {
                        backend: backend_id(),
                        name: entry.id.clone(),
                        from: entry.commit.clone(),
                        to: row.last,
                    });
                }
            }
        }
        Ok(updates)
    }
}
