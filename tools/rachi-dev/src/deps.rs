//! `deps`: the dependency rule between libraries (`crates/`) and binaries (`tools/`).
//!
//! Why: a library that needs a binary, or a binary that needs another binary,
//! means shared code is hiding in the wrong place. Shared code belongs in a
//! library crate.

use std::path::Path;

use rachi_agent::{AgentError, Report};
use schemars::JsonSchema;
use serde::Serialize;

use crate::workspace::{PackageKind, WorkspaceGraph, load};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    CrateDependsOnTool,
    ToolDependsOnTool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct Violation {
    pub from: String,
    pub to: String,
    pub rule: Rule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct DepsOutput {
    pub violations: Vec<Violation>,
    /// Number of workspace packages checked.
    pub packages: usize,
}

/// Every edge of the graph that breaks the rule, sorted.
pub fn find_violations(graph: &WorkspaceGraph) -> Vec<Violation> {
    let mut violations = Vec::new();
    for package in &graph.packages {
        for target_name in &package.dependencies {
            let Some(target) = graph.package(target_name) else {
                continue;
            };
            let rule = match (package.kind, target.kind) {
                (PackageKind::Library, PackageKind::Tool) => Rule::CrateDependsOnTool,
                (PackageKind::Tool, PackageKind::Tool) => Rule::ToolDependsOnTool,
                _ => continue,
            };
            violations.push(Violation {
                from: package.name.clone(),
                to: target.name.clone(),
                rule,
            });
        }
    }
    violations.sort();
    violations
}

pub fn check(graph: &WorkspaceGraph) -> Report<DepsOutput> {
    let violations = find_violations(graph);
    let packages = graph.packages.len();
    if violations.is_empty() {
        let text = format!("dependency rule holds for {packages} packages");
        return Report::ok(
            DepsOutput {
                violations,
                packages,
            },
            text,
        );
    }
    let text = violations
        .iter()
        .map(|violation| match violation.rule {
            Rule::CrateDependsOnTool => {
                format!(
                    "{} (library) depends on {} (tool)",
                    violation.from, violation.to
                )
            }
            Rule::ToolDependsOnTool => {
                format!(
                    "{} (tool) depends on {} (tool)",
                    violation.from, violation.to
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    Report::problems(
        DepsOutput {
            violations,
            packages,
        },
        text,
    )
}

pub fn run(manifest_path: Option<&Path>) -> Result<Report<DepsOutput>, AgentError> {
    Ok(check(&load(manifest_path)?))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rachi_agent::ExitCode;

    use super::*;
    use crate::workspace::WorkspacePackage;

    fn graph(packages: Vec<WorkspacePackage>) -> WorkspaceGraph {
        WorkspaceGraph {
            root: PathBuf::from("/ws"),
            packages,
        }
    }

    #[test]
    fn clean_graph_has_no_violations() {
        let report = check(&graph(vec![
            WorkspacePackage::new("lib-a", "crates/a", &[]),
            WorkspacePackage::new("lib-b", "crates/b", &["lib-a"]),
            WorkspacePackage::new("tool-c", "tools/c", &["lib-a", "lib-b"]),
        ]));
        assert_eq!(report.code, ExitCode::Ok);
        assert_eq!(report.text, "dependency rule holds for 3 packages");
        assert!(report.data.violations.is_empty());
    }

    #[test]
    fn library_depending_on_a_tool_is_a_violation() {
        let violations = find_violations(&graph(vec![
            WorkspacePackage::new("lib-a", "crates/a", &["tool-b"]),
            WorkspacePackage::new("tool-b", "tools/b", &[]),
        ]));
        assert_eq!(
            violations,
            [Violation {
                from: "lib-a".into(),
                to: "tool-b".into(),
                rule: Rule::CrateDependsOnTool
            }]
        );
    }

    #[test]
    fn tool_depending_on_a_tool_is_a_violation() {
        let report = check(&graph(vec![
            WorkspacePackage::new("tool-a", "tools/a", &["tool-b"]),
            WorkspacePackage::new("tool-b", "tools/b", &[]),
        ]));
        assert_eq!(report.code, ExitCode::ProblemsFound);
        assert_eq!(report.data.violations[0].rule, Rule::ToolDependsOnTool);
        assert_eq!(report.text, "tool-a (tool) depends on tool-b (tool)");
    }

    #[test]
    fn tools_may_use_libraries_and_apps_are_unrestricted() {
        let violations = find_violations(&graph(vec![
            WorkspacePackage::new("lib-a", "crates/a", &[]),
            WorkspacePackage::new("tool-b", "tools/b", &["lib-a"]),
            WorkspacePackage::new("app-c", "apps/c", &["tool-b"]),
        ]));
        assert!(violations.is_empty());
    }
}
