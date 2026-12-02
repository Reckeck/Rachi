//! `tests/testmap.toml`: which tests cover files that are not Rust.
//!
//! Why: Rust files are mapped by the package graph; docs, scripts and
//! dotfiles are mapped here by glob. Parsing and matching are pure; only
//! [`load`] reads the disk.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;

use globset::{Glob, GlobBuilder, GlobMatcher};
use rachi_agent::AgentError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::errors;
use crate::workspace::WorkspaceGraph;

/// The map's location relative to the workspace root.
pub const TESTMAP_FILE: &str = "tests/testmap.toml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TestKind {
    Crate,
    Vm,
    Task,
}

impl TestKind {
    fn parse(prefix: &str) -> Option<Self> {
        match prefix {
            "crate" => Some(Self::Crate),
            "vm" => Some(Self::Vm),
            "task" => Some(Self::Task),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Crate => "crate",
            Self::Vm => "vm",
            Self::Task => "task",
        }
    }
}

/// A test named by the map, with the first changed file that selected it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestMatch {
    pub kind: TestKind,
    pub name: String,
    pub file: String,
}

#[derive(Deserialize)]
struct RawMap {
    #[serde(default)]
    map: Vec<RawEntry>,
}

#[derive(Deserialize)]
struct RawEntry {
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    tests: Vec<String>,
}

struct Entry {
    matchers: Vec<GlobMatcher>,
    tests: Vec<(TestKind, String)>,
}

#[derive(Default)]
pub struct TestMap {
    entries: Vec<Entry>,
}

fn compile(pattern: &str) -> Result<GlobMatcher, String> {
    let glob: Glob = GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|cause| format!("invalid glob `{pattern}`: {cause}"))?;
    Ok(glob.compile_matcher())
}

fn parse_test(text: &str) -> Result<(TestKind, String), String> {
    let known = text
        .split_once(':')
        .and_then(|(prefix, name)| Some((TestKind::parse(prefix)?, name)))
        .filter(|(_, name)| !name.is_empty());
    known
        .map(|(kind, name)| (kind, name.to_owned()))
        .ok_or_else(|| {
            format!("test `{text}` must be `crate:<name>`, `vm:<name>` or `task:<name>`")
        })
}

impl TestMap {
    /// Parses the file text; the error is the reason, without the file name.
    pub fn parse(source: &str) -> Result<Self, String> {
        let raw: RawMap = toml::from_str(source).map_err(|cause| cause.to_string())?;
        let mut entries = Vec::new();
        for (index, entry) in raw.map.iter().enumerate() {
            if entry.paths.is_empty() || entry.tests.is_empty() {
                return Err(format!(
                    "entry {} needs non-empty `paths` and `tests`",
                    index + 1
                ));
            }
            entries.push(Entry {
                matchers: entry
                    .paths
                    .iter()
                    .map(|pattern| compile(pattern))
                    .collect::<Result<_, _>>()?,
                tests: entry
                    .tests
                    .iter()
                    .map(|text| parse_test(text))
                    .collect::<Result<_, _>>()?,
            });
        }
        Ok(Self { entries })
    }

    /// Every `crate:` entry must name a workspace member.
    pub fn check_crates(&self, graph: &WorkspaceGraph) -> Result<(), String> {
        for (kind, name) in self.entries.iter().flat_map(|entry| &entry.tests) {
            if *kind == TestKind::Crate && graph.package(name).is_none() {
                return Err(format!("`crate:{name}` is not a workspace package"));
            }
        }
        Ok(())
    }

    /// Tests selected by the files, deduplicated and sorted by `(kind, name)`;
    /// each carries the first matching file. `files` must be sorted.
    pub fn matches(&self, files: &[String]) -> Vec<TestMatch> {
        let mut found: BTreeMap<(TestKind, &str), &str> = BTreeMap::new();
        for entry in &self.entries {
            let first = files
                .iter()
                .find(|file| entry.matchers.iter().any(|matcher| matcher.is_match(file)));
            if let Some(file) = first {
                for (kind, name) in &entry.tests {
                    let slot = found.entry((*kind, name.as_str())).or_insert(file.as_str());
                    if file.as_str() < *slot {
                        *slot = file.as_str();
                    }
                }
            }
        }
        into_matches(found)
    }

    /// Every test named anywhere, all attributed to `file`.
    pub fn all_tests(&self, file: &str) -> Vec<TestMatch> {
        let found = self
            .entries
            .iter()
            .flat_map(|entry| &entry.tests)
            .map(|(kind, name)| ((*kind, name.as_str()), file))
            .collect();
        into_matches(found)
    }

    /// True when some entry matches the file.
    pub fn covers(&self, file: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.matchers.iter().any(|matcher| matcher.is_match(file)))
    }
}

fn into_matches(found: BTreeMap<(TestKind, &str), &str>) -> Vec<TestMatch> {
    found
        .into_iter()
        .map(|((kind, name), file)| TestMatch {
            kind,
            name: name.to_owned(),
            file: file.to_owned(),
        })
        .collect()
}

/// Reads and validates the map of a workspace; an absent file is an empty map.
pub fn load(graph: &WorkspaceGraph) -> Result<TestMap, AgentError> {
    let path = graph.root.join(TESTMAP_FILE);
    let source = match fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(TestMap::default()),
        Err(error) => return Err(errors::io_failed(&path, error)),
    };
    parse_and_check(&source, graph)
}

fn parse_and_check(source: &str, graph: &WorkspaceGraph) -> Result<TestMap, AgentError> {
    let map =
        TestMap::parse(source).map_err(|reason| errors::testmap_invalid(TESTMAP_FILE, reason))?;
    map.check_crates(graph)
        .map_err(|reason| errors::testmap_invalid(TESTMAP_FILE, reason))?;
    Ok(map)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::workspace::WorkspacePackage;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|file| (*file).to_owned()).collect()
    }

    fn map(source: &str) -> TestMap {
        TestMap::parse(source).expect("valid testmap")
    }

    fn selected(map: &TestMap, list: &[&str]) -> Vec<String> {
        map.matches(&files(list))
            .iter()
            .map(|found| format!("{}:{}", found.kind.as_str(), found.name))
            .collect()
    }

    #[test]
    fn star_md_matches_only_top_level_files() {
        let map = map("[[map]]\npaths = [\"*.md\"]\ntests = [\"task:links\"]\n");
        assert_eq!(selected(&map, &["README.md"]), ["task:links"]);
        assert!(selected(&map, &["docs/a.md"]).is_empty());
    }

    #[test]
    fn double_star_matches_nested_and_direct_children() {
        let map = map("[[map]]\npaths = [\"docs/**\"]\ntests = [\"task:links\"]\n");
        assert!(!selected(&map, &["docs/a.md"]).is_empty());
        assert!(!selected(&map, &["docs/x/y/z.png"]).is_empty());
        assert!(selected(&map, &["other/a.md"]).is_empty());
    }

    #[test]
    fn double_star_in_the_middle_and_literal_paths() {
        let map =
            map("[[map]]\npaths = [\"a/**/*.md\", \"scripts/run.sh\"]\ntests = [\"vm:one\"]\n");
        assert!(!selected(&map, &["a/b/c.md"]).is_empty());
        assert!(!selected(&map, &["a/c.md"]).is_empty());
        assert!(selected(&map, &["a/c.txt"]).is_empty());
        assert!(!selected(&map, &["scripts/run.sh"]).is_empty());
        assert!(selected(&map, &["scripts/run.sh.bak"]).is_empty());
    }

    #[test]
    fn several_entries_dedup_and_sort_with_the_first_file() {
        let map = map(
            "[[map]]\npaths = [\"docs/**\"]\ntests = [\"task:links\", \"vm:b\"]\n\n\
             [[map]]\npaths = [\"*.md\"]\ntests = [\"task:links\", \"crate:x\"]\n",
        );
        let found = map.matches(&files(&["README.md", "docs/a.md"]));
        let listed: Vec<_> = found
            .iter()
            .map(|test| (test.kind, test.name.as_str(), test.file.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                (TestKind::Crate, "x", "README.md"),
                (TestKind::Vm, "b", "docs/a.md"),
                (TestKind::Task, "links", "README.md"),
            ]
        );
    }

    #[test]
    fn invalid_maps_are_rejected_with_a_reason() {
        for source in [
            "not toml [",
            "[[map]]\npaths = []\ntests = [\"task:a\"]\n",
            "[[map]]\npaths = [\"a\"]\ntests = []\n",
            "[[map]]\npaths = [\"a[\"]\ntests = [\"task:a\"]\n",
            "[[map]]\npaths = [\"a\"]\ntests = [\"nope:a\"]\n",
            "[[map]]\npaths = [\"a\"]\ntests = [\"plain\"]\n",
        ] {
            assert!(TestMap::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn unknown_crate_is_rejected_by_check_crates() {
        let graph = WorkspaceGraph {
            root: PathBuf::from("/ws"),
            packages: vec![WorkspacePackage::new("known", "crates/known", &[])],
        };
        let good = map("[[map]]\npaths = [\"a\"]\ntests = [\"crate:known\"]\n");
        assert!(good.check_crates(&graph).is_ok());
        let bad = map("[[map]]\npaths = [\"a\"]\ntests = [\"crate:ghost\"]\n");
        assert!(bad.check_crates(&graph).unwrap_err().contains("ghost"));
        let error = parse_and_check(
            "[[map]]\npaths = [\"a\"]\ntests = [\"crate:ghost\"]\n",
            &graph,
        )
        .err()
        .expect("unknown crate fails");
        assert_eq!(error.id(), "dev.testmap_invalid");
    }

    #[test]
    fn missing_file_is_an_empty_map() {
        let graph = WorkspaceGraph {
            root: PathBuf::from("/nonexistent-fixture-root"),
            packages: Vec::new(),
        };
        let loaded = load(&graph).expect("absent file is fine");
        assert!(loaded.matches(&files(&["a.md"])).is_empty());
    }

    #[test]
    fn all_tests_lists_every_test_once() {
        let map = map(
            "[[map]]\npaths = [\"a\"]\ntests = [\"task:t\", \"vm:v\"]\n\n\
             [[map]]\npaths = [\"b\"]\ntests = [\"task:t\"]\n",
        );
        let found = map.all_tests("Cargo.lock");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|test| test.file == "Cargo.lock"));
    }
}
