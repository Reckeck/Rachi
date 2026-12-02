//! `affected`: which workspace packages a change can break.
//!
//! Why: a scoped check run needs the changed packages plus everything that
//! depends on them. This is the package-level answer; it errs on the side of
//! checking too much (fallback files select everything).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use rachi_agent::{AgentError, Report};
use schemars::JsonSchema;
use serde::Serialize;

use crate::vcs::{self, parse_name_list};
use crate::workspace::{WorkspaceGraph, load};

/// A change to any of these can affect every package.
const FALLBACK_FILES: &[&str] = &[
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    "mise.toml",
];
const FALLBACK_DIRS: &[&str] = &[".github/"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct AffectedPackage {
    pub name: String,
    /// `changed: <file>`, `depends on <package>` or `<file> changed` for a fallback.
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct AffectedOutput {
    pub base: String,
    /// True when a fallback file selected every package.
    pub all: bool,
    pub changed_files: Vec<String>,
    /// Sorted by name.
    pub packages: Vec<AffectedPackage>,
    /// For `cargo nextest -E`; `all()` when everything, empty when nothing.
    pub nextest_filter: String,
    /// Changed files that belong to no package and are no fallback.
    pub unmapped: Vec<String>,
}

fn is_fallback(file: &str) -> bool {
    FALLBACK_FILES.contains(&file) || FALLBACK_DIRS.iter().any(|dir| file.starts_with(dir))
}

/// The package whose directory contains `file`, the deepest one winning.
fn owner<'graph>(graph: &'graph WorkspaceGraph, file: &str) -> Option<&'graph str> {
    graph
        .packages
        .iter()
        .filter(|package| {
            !package.dir.is_empty()
                && file
                    .strip_prefix(package.dir.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|package| package.dir.len())
        .map(|package| package.name.as_str())
}

/// The pure core: no cargo, no VCS. `changed_files` must be sorted.
pub fn compute(graph: &WorkspaceGraph, base: &str, changed_files: Vec<String>) -> AffectedOutput {
    let fallback = changed_files.iter().find(|file| is_fallback(file));
    let mut direct: BTreeMap<&str, &str> = BTreeMap::new();
    let mut unmapped = Vec::new();
    for file in &changed_files {
        match owner(graph, file) {
            Some(name) => {
                direct.entry(name).or_insert(file.as_str());
            }
            None if is_fallback(file) => {}
            None => unmapped.push(file.clone()),
        }
    }
    let (all, packages) = match fallback {
        Some(file) => (true, everything(graph, file)),
        None => (false, closure(graph, &direct)),
    };
    let nextest_filter = if all {
        "all()".to_owned()
    } else {
        direct
            .keys()
            .map(|name| format!("rdeps({name})"))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    AffectedOutput {
        base: base.to_owned(),
        all,
        changed_files,
        packages,
        nextest_filter,
        unmapped,
    }
}

fn everything(graph: &WorkspaceGraph, fallback_file: &str) -> Vec<AffectedPackage> {
    let mut packages: Vec<AffectedPackage> = graph
        .packages
        .iter()
        .map(|package| AffectedPackage {
            name: package.name.clone(),
            why: format!("{fallback_file} changed"),
        })
        .collect();
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    packages
}

/// Changed packages plus their transitive reverse dependencies, breadth first
/// so that "depends on" names the nearest affected dependency.
fn closure(graph: &WorkspaceGraph, direct: &BTreeMap<&str, &str>) -> Vec<AffectedPackage> {
    let mut dependents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in &graph.packages {
        for dependency in &package.dependencies {
            dependents
                .entry(dependency.as_str())
                .or_default()
                .insert(package.name.as_str());
        }
    }
    let mut reasons: BTreeMap<&str, String> = direct
        .iter()
        .map(|(name, file)| (*name, format!("changed: {file}")))
        .collect();
    let mut queue: VecDeque<&str> = direct.keys().copied().collect();
    while let Some(current) = queue.pop_front() {
        for dependent in dependents.get(current).into_iter().flatten() {
            if !reasons.contains_key(dependent) {
                reasons.insert(dependent, format!("depends on {current}"));
                queue.push_back(dependent);
            }
        }
    }
    reasons
        .into_iter()
        .map(|(name, why)| AffectedPackage {
            name: name.to_owned(),
            why,
        })
        .collect()
}

fn render(output: &AffectedOutput) -> String {
    if output.packages.is_empty() && output.unmapped.is_empty() {
        return "no package is affected".to_owned();
    }
    let mut lines: Vec<String> = output
        .packages
        .iter()
        .map(|package| format!("{}: {}", package.name, package.why))
        .collect();
    lines.extend(
        output
            .unmapped
            .iter()
            .map(|file| format!("unmapped: {file}")),
    );
    lines.join("\n")
}

pub struct AffectedArgs<'args> {
    pub base: Option<&'args str>,
    pub files: &'args [String],
    pub manifest_path: Option<&'args Path>,
}

pub fn run(args: &AffectedArgs) -> Result<Report<AffectedOutput>, AgentError> {
    let graph = load(args.manifest_path)?;
    let (base, files) = if args.files.is_empty() {
        let changes = vcs::changed_files(&graph.root, args.base)?;
        (changes.base, changes.files)
    } else {
        let listed = parse_name_list(&args.files.join("\n"));
        (args.base.unwrap_or("").to_owned(), listed)
    };
    let output = compute(&graph, &base, files);
    let text = render(&output);
    Ok(Report::ok(output, text))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::workspace::WorkspacePackage;

    fn graph() -> WorkspaceGraph {
        WorkspaceGraph {
            root: PathBuf::from("/ws"),
            packages: vec![
                WorkspacePackage::new("base", "crates/base", &[]),
                WorkspacePackage::new("mid", "crates/mid", &["base"]),
                WorkspacePackage::new("tool", "tools/tool", &["mid"]),
                WorkspacePackage::new("other", "crates/other", &[]),
                WorkspacePackage::new("nested", "crates/mid/nested", &[]),
            ],
        }
    }

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|file| (*file).to_owned()).collect()
    }

    fn names(output: &AffectedOutput) -> Vec<&str> {
        output
            .packages
            .iter()
            .map(|package| package.name.as_str())
            .collect()
    }

    #[test]
    fn reverse_dependencies_are_transitive_with_reasons() {
        let output = compute(&graph(), "trunk()", files(&["crates/base/src/lib.rs"]));
        assert_eq!(names(&output), ["base", "mid", "tool"]);
        assert_eq!(output.packages[0].why, "changed: crates/base/src/lib.rs");
        assert_eq!(output.packages[1].why, "depends on base");
        assert_eq!(output.packages[2].why, "depends on mid");
        assert_eq!(output.nextest_filter, "rdeps(base)");
        assert!(!output.all);
    }

    #[test]
    fn leaf_change_affects_only_itself() {
        let output = compute(&graph(), "b", files(&["tools/tool/src/main.rs"]));
        assert_eq!(names(&output), ["tool"]);
    }

    #[test]
    fn deepest_directory_owns_the_file() {
        let output = compute(&graph(), "b", files(&["crates/mid/nested/src/lib.rs"]));
        assert_eq!(names(&output), ["nested"]);
    }

    #[test]
    fn directory_prefix_must_end_at_a_separator() {
        let output = compute(&graph(), "b", files(&["crates/base-extra/src/lib.rs"]));
        assert!(output.packages.is_empty());
        assert_eq!(output.unmapped, ["crates/base-extra/src/lib.rs"]);
    }

    #[test]
    fn two_changed_packages_make_a_joined_filter() {
        let output = compute(
            &graph(),
            "b",
            files(&["crates/base/a.rs", "crates/other/b.rs"]),
        );
        assert_eq!(output.nextest_filter, "rdeps(base) | rdeps(other)");
    }

    #[test]
    fn every_fallback_selects_all_packages() {
        for file in [
            "Cargo.lock",
            "Cargo.toml",
            "rust-toolchain.toml",
            "mise.toml",
            ".github/workflows/ci.yml",
        ] {
            let output = compute(&graph(), "b", files(&[file]));
            assert!(output.all, "{file}");
            assert_eq!(output.packages.len(), 5);
            assert_eq!(output.packages[0].why, format!("{file} changed"));
            assert_eq!(output.nextest_filter, "all()");
        }
    }

    #[test]
    fn nested_cargo_toml_is_not_the_root_fallback() {
        let output = compute(&graph(), "b", files(&["crates/base/Cargo.toml"]));
        assert!(!output.all);
        assert_eq!(names(&output), ["base", "mid", "tool"]);
    }

    #[test]
    fn non_rust_files_are_unmapped() {
        let output = compute(&graph(), "b", files(&["docs/a.md", "crates/other/x.rs"]));
        assert_eq!(output.unmapped, ["docs/a.md"]);
        assert_eq!(names(&output), ["other"]);
    }

    #[test]
    fn nothing_changed_gives_an_empty_filter() {
        let output = compute(&graph(), "b", Vec::new());
        assert_eq!(output.nextest_filter, "");
        assert_eq!(render(&output), "no package is affected");
    }
}
