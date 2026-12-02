//! `lint`: distribution isolation, milestone M0 scope: literal system paths.
//!
//! Why: code that spells an absolute system path cannot be tested against a
//! fake root and breaks the isolation of the distribution layers. Such paths
//! belong in the platform crates, reached through `rachi-paths`.

mod patterns;
mod tokenizer;

use std::fs;
use std::path::{Path, PathBuf};

use rachi_agent::{AgentError, Report};
use schemars::JsonSchema;
use serde::Serialize;

use crate::errors;
use patterns::{PATTERN_TABLE_FILE, PLATFORM_CRATES, SYSTEM_PATH_PREFIXES};
use tokenizer::string_literals;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LintRule {
    SystemPathLiteral,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Finding {
    /// Relative to the root, forward slashes.
    pub file: String,
    pub line: usize,
    pub literal: String,
    pub rule: LintRule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct LintOutput {
    pub findings: Vec<Finding>,
    /// Number of Rust files scanned; exempt files are not counted.
    pub files: usize,
}

/// Directories scanned under the root.
const SCANNED_DIRS: &[&str] = &["crates", "tools"];

/// Platform crates and the pattern table may name system paths.
pub fn is_exempt(relative_file: &str) -> bool {
    relative_file == PATTERN_TABLE_FILE
        || PLATFORM_CRATES.iter().any(|platform| {
            relative_file
                .strip_prefix(platform)
                .is_some_and(|rest| rest.starts_with('/'))
        })
}

/// Findings of one source file; `relative_file` is used for the report only.
pub fn lint_source(relative_file: &str, source: &str) -> Vec<Finding> {
    string_literals(source)
        .into_iter()
        .filter(|literal| {
            SYSTEM_PATH_PREFIXES
                .iter()
                .any(|prefix| literal.text.starts_with(prefix))
        })
        .map(|literal| Finding {
            file: relative_file.to_owned(),
            line: literal.line,
            literal: literal.text,
            rule: LintRule::SystemPathLiteral,
        })
        .collect()
}

pub fn run(root: Option<&Path>) -> Result<Report<LintOutput>, AgentError> {
    let root = root.unwrap_or(Path::new("."));
    if !root.is_dir() {
        return Err(AgentError::invalid_input(format!(
            "root is not a directory: {}",
            root.display()
        ))
        .detail("argument", "--root")
        .detail("value", root.display().to_string()));
    }
    let mut files = Vec::new();
    for dir in SCANNED_DIRS {
        collect_rust_files(&root.join(dir), &mut files)?;
    }
    files.sort();
    let mut findings = Vec::new();
    let mut scanned = 0;
    for file in files {
        let relative = relative_path(root, &file);
        if is_exempt(&relative) {
            continue;
        }
        let source = fs::read_to_string(&file).map_err(|cause| errors::io_failed(&file, cause))?;
        scanned += 1;
        findings.extend(lint_source(&relative, &source));
    }
    Ok(report(findings, scanned))
}

fn report(findings: Vec<Finding>, files: usize) -> Report<LintOutput> {
    if findings.is_empty() {
        let text = format!("no system path literals in {files} files");
        return Report::ok(LintOutput { findings, files }, text);
    }
    let text = findings
        .iter()
        .map(|finding| {
            format!(
                "{}:{}: literal system path \"{}\" outside the platform crates",
                finding.file, finding.line, finding.literal
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Report::problems(LintOutput { findings, files }, text)
}

/// Recursive walk that skips `target`; a missing directory is simply empty.
fn collect_rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), AgentError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(cause) => return Err(errors::io_failed(dir, cause)),
    };
    for entry in entries {
        let path = entry.map_err(|cause| errors::io_failed(dir, cause))?.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            collect_rust_files(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn relative_path(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_a_system_path_literal_with_its_line() {
        let findings = lint_source(
            "tools/x/src/main.rs",
            "fn f() {\n    open(\"/etc/hosts\");\n}",
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(
            (findings[0].line, &findings[0].literal[1..]),
            (2, "etc/hosts")
        );
    }

    #[test]
    fn every_prefix_is_covered() {
        for prefix in SYSTEM_PATH_PREFIXES {
            let source = format!("let a = \"{prefix}x\";");
            assert_eq!(
                lint_source("crates/x/src/lib.rs", &source).len(),
                1,
                "{prefix}"
            );
        }
    }

    #[test]
    fn path_in_a_comment_is_not_flagged() {
        assert!(lint_source("crates/x/src/lib.rs", "// see /etc/hosts\nlet a = 1;").is_empty());
    }

    #[test]
    fn url_like_literal_is_not_flagged() {
        assert!(lint_source("crates/x/src/lib.rs", "let a = \"https://x/etc/\";").is_empty());
    }

    #[test]
    fn literal_only_mentioning_a_path_is_not_flagged() {
        assert!(lint_source("crates/x/src/lib.rs", "let a = \"under /etc/ only\";").is_empty());
    }

    #[test]
    fn raw_string_path_is_flagged() {
        assert_eq!(
            lint_source("crates/x/src/lib.rs", "let a = r#\"/boot/loader\"#;").len(),
            1
        );
    }

    #[test]
    fn test_modules_are_not_exempt() {
        let source = "#[cfg(test)]\nmod tests {\n    const A: &str = \"/var/lib/x\";\n}";
        assert_eq!(lint_source("crates/x/src/lib.rs", source).len(), 1);
    }

    #[test]
    fn platform_crates_and_the_pattern_table_are_exempt() {
        assert!(is_exempt("crates/rachi-paths/src/lib.rs"));
        assert!(is_exempt("crates/rachi-paths/tests/a.rs"));
        assert!(is_exempt("tools/rachi-pkgd/src/main.rs"));
        assert!(is_exempt(PATTERN_TABLE_FILE));
    }

    #[test]
    fn neighbours_of_platform_crates_are_not_exempt() {
        assert!(!is_exempt("crates/rachi-paths-extra/src/lib.rs"));
        assert!(!is_exempt("tools/rachi-dev/src/lint.rs"));
    }
}
