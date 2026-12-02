//! The workspace as plain data, plus the one place that asks cargo for it.
//!
//! Every command reasons over [`WorkspaceGraph`]; only [`load`] touches cargo,
//! so the logic of the commands is testable without a cargo process.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cargo_metadata::MetadataCommand;
use rachi_agent::AgentError;

use crate::errors;

/// Where a package lives decides what it may depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageKind {
    /// Under `crates/`: a library.
    Library,
    /// Under `tools/`: a binary.
    Tool,
    /// Anywhere else (a root package, for instance).
    Other,
}

impl PackageKind {
    /// Classifies by the first component of the directory relative to the
    /// workspace root, the layout rule of the repository.
    pub fn of_dir(dir: &str) -> Self {
        match dir.split('/').next() {
            Some("crates") => Self::Library,
            Some("tools") => Self::Tool,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspacePackage {
    pub name: String,
    /// Directory relative to the workspace root, forward slashes; empty for the root.
    pub dir: String,
    pub kind: PackageKind,
    /// Names of workspace members this package depends on (normal, build, dev).
    pub dependencies: BTreeSet<String>,
}

#[cfg(test)]
impl WorkspacePackage {
    /// Test fixture builder.
    pub fn new(name: &str, dir: &str, dependencies: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            dir: dir.to_owned(),
            kind: PackageKind::of_dir(dir),
            dependencies: dependencies.iter().map(|name| (*name).to_owned()).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGraph {
    /// Absolute workspace root; the directory VCS commands run in.
    pub root: PathBuf,
    pub packages: Vec<WorkspacePackage>,
}

impl WorkspaceGraph {
    pub fn package(&self, name: &str) -> Option<&WorkspacePackage> {
        self.packages.iter().find(|package| package.name == name)
    }
}

/// Asks cargo for the workspace members and the edges between them.
///
/// `--no-deps` is enough and keeps it offline: only edges between members matter.
pub fn load(manifest_path: Option<&Path>) -> Result<WorkspaceGraph, AgentError> {
    let mut command = MetadataCommand::new();
    let shown = manifest_path.map_or_else(
        || "Cargo.toml".to_owned(),
        |path| path.display().to_string(),
    );
    if let Some(path) = manifest_path {
        if !path.is_file() {
            return Err(
                AgentError::invalid_input(format!("manifest not found: {shown}"))
                    .detail("argument", "--manifest-path")
                    .detail("value", shown),
            );
        }
        command.manifest_path(path);
    }
    let metadata = command
        .no_deps()
        .exec()
        .map_err(|cause| errors::metadata_failed(&shown, cause))?;
    let root = PathBuf::from(metadata.workspace_root.as_std_path());
    let members: BTreeSet<String> = metadata
        .packages
        .iter()
        .map(|package| package.name.to_string())
        .collect();
    let packages = metadata
        .packages
        .iter()
        .map(|package| {
            let manifest = package.manifest_path.as_std_path();
            let dir = relative_dir(&root, manifest);
            WorkspacePackage {
                name: package.name.to_string(),
                kind: PackageKind::of_dir(&dir),
                dir,
                dependencies: package
                    .dependencies
                    .iter()
                    .map(|dependency| dependency.name.clone())
                    .filter(|name| members.contains(name))
                    .collect(),
            }
        })
        .collect();
    Ok(WorkspaceGraph { root, packages })
}

fn relative_dir(root: &Path, manifest: &Path) -> String {
    let dir = manifest.parent().unwrap_or(manifest);
    let relative = dir.strip_prefix(root).unwrap_or(dir);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_follows_the_first_directory() {
        assert_eq!(PackageKind::of_dir("crates/a"), PackageKind::Library);
        assert_eq!(PackageKind::of_dir("tools/b"), PackageKind::Tool);
        assert_eq!(PackageKind::of_dir("apps/c"), PackageKind::Other);
        assert_eq!(PackageKind::of_dir(""), PackageKind::Other);
    }

    #[test]
    fn relative_dir_uses_forward_slashes() {
        let root = Path::new("/ws");
        assert_eq!(
            relative_dir(root, Path::new("/ws/tools/b/Cargo.toml")),
            "tools/b"
        );
        assert_eq!(relative_dir(root, Path::new("/ws/Cargo.toml")), "");
    }
}
