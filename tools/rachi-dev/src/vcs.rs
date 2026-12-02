//! Changed files from the version control system of the workspace.
//!
//! jj is the primary tool of the repository; git is the fallback for a plain
//! checkout (CI) that has no `.jj`.

use std::path::Path;
use std::process::Command;

use rachi_agent::AgentError;

use crate::errors;

const JJ_DEFAULT_BASE: &str = "trunk()";
const GIT_DEFAULT_BASE: &str = "origin/development";

/// The base that was used and the changed paths relative to `root`, sorted.
pub struct Changes {
    pub base: String,
    pub files: Vec<String>,
}

pub fn changed_files(root: &Path, base: Option<&str>) -> Result<Changes, AgentError> {
    let (program, default_base) = if has_jj(root) {
        ("jj", JJ_DEFAULT_BASE)
    } else {
        ("git", GIT_DEFAULT_BASE)
    };
    let base = base.unwrap_or(default_base).to_owned();
    let arguments: Vec<String> = if program == "jj" {
        ["diff", "--from", &base, "--to", "@", "--name-only"]
            .map(str::to_owned)
            .into()
    } else {
        [
            "diff",
            "--name-only",
            "--relative",
            &format!("{base}...HEAD"),
        ]
        .map(str::to_owned)
        .into()
    };
    let output = run(root, program, &arguments)?;
    Ok(Changes {
        base,
        files: parse_name_list(&output),
    })
}

fn has_jj(root: &Path) -> bool {
    root.ancestors().any(|dir| dir.join(".jj").is_dir())
}

fn run(root: &Path, program: &str, arguments: &[String]) -> Result<String, AgentError> {
    let shown = format!("{program} {}", arguments.join(" "));
    let output = Command::new(program)
        .args(arguments)
        .current_dir(root)
        .output()
        .map_err(|cause| errors::vcs_failed(&shown, cause))?;
    if !output.status.success() {
        let cause = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(errors::vcs_failed(&shown, cause));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// One path per line; blank lines dropped, duplicates removed, sorted.
pub fn parse_name_list(output: &str) -> Vec<String> {
    let mut files: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_list_is_sorted_and_deduplicated() {
        assert_eq!(parse_name_list("b.rs\n\na.rs\nb.rs\n"), ["a.rs", "b.rs"]);
    }
}
