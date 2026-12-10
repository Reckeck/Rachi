//! The binary end to end, on throw-away fixture workspaces with fake names.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use rachi_agent::testing::{assert_json_error, assert_json_ok};
use rachi_agent::{DetailField, ErrorCatalog, ErrorSpec, ExitCode};
use serde_json::{Value, json};
use tempfile::TempDir;

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rachi-dev"))
        .args(arguments)
        .output()
        .expect("rachi-dev starts")
}

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("a file has a parent")).unwrap();
    fs::write(path, content).unwrap();
}

fn add_package(root: &Path, dir: &str, name: &str, dependencies: &[(&str, &str)], main: bool) {
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[dependencies]\n"
    );
    for (dependency, path) in dependencies {
        manifest.push_str(&format!("{dependency} = {{ path = \"{path}\" }}\n"));
    }
    write(root, &format!("{dir}/Cargo.toml"), &manifest);
    let source = if main { "src/main.rs" } else { "src/lib.rs" };
    write(
        root,
        &format!("{dir}/{source}"),
        if main { "fn main() {}\n" } else { "" },
    );
}

/// `crates/a` (lib), `crates/c` (lib, uses a), `tools/b` (bin, uses c).
fn fixture(violating: bool) -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\", \"tools/*\"]\n",
    );
    if violating {
        add_package(
            root,
            "crates/a",
            "fake-a",
            &[("fake-b", "../../tools/b")],
            false,
        );
        add_package(root, "tools/b", "fake-b", &[], true);
    } else {
        add_package(root, "crates/a", "fake-a", &[], false);
        add_package(
            root,
            "tools/b",
            "fake-b",
            &[("fake-c", "../../crates/c")],
            true,
        );
    }
    add_package(root, "crates/c", "fake-c", &[("fake-a", "../a")], false);
    temp
}

fn manifest(temp: &TempDir) -> String {
    temp.path().join("Cargo.toml").display().to_string()
}

#[test]
fn deps_reports_a_library_depending_on_a_tool() {
    let temp = fixture(true);
    let output = run(&["deps", "--json", "--manifest-path", &manifest(&temp)]);
    let document = assert_json_ok(&output, ExitCode::ProblemsFound);
    assert_eq!(
        document,
        json!({
            "violations": [{"from": "fake-a", "to": "fake-b", "rule": "crate-depends-on-tool"}],
            "packages": 3
        })
    );
}

#[test]
fn deps_is_clean_on_a_valid_workspace() {
    let temp = fixture(false);
    let output = run(&["deps", "--json", "--manifest-path", &manifest(&temp)]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    assert_eq!(document, json!({"violations": [], "packages": 3}));
}

#[test]
fn deps_text_output_names_the_violation() {
    let temp = fixture(true);
    let output = run(&["deps", "--manifest-path", &manifest(&temp)]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "fake-a (library) depends on fake-b (tool)\n"
    );
}

#[test]
fn missing_manifest_is_invalid_input() {
    let output = run(&[
        "deps",
        "--json",
        "--manifest-path",
        "/nonexistent-fixture/Cargo.toml",
    ]);
    assert_json_error(&output, &ErrorCatalog::core(), "input.invalid");
}

#[test]
fn missing_lint_root_is_invalid_input() {
    let output = run(&["lint", "--json", "--root", "/nonexistent-fixture"]);
    assert_json_error(&output, &ErrorCatalog::core(), "input.invalid");
}

#[test]
fn lint_flags_one_bad_literal_and_skips_platform_crates() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write(
        root,
        "tools/x/src/main.rs",
        "fn main() {\n    let path = \"/etc/hosts\";\n}\n",
    );
    write(
        root,
        "tools/x/src/ok.rs",
        "// \"/etc/in-a-comment\"\nconst URL: &str = \"https://x/etc/\";\n",
    );
    write(
        root,
        "crates/rachi-paths/src/lib.rs",
        "pub const ETC: &str = \"/etc/rachi\";\n",
    );
    write(
        root,
        "tools/x/target/debug/gen.rs",
        "const A: &str = \"/boot/x\";\n",
    );
    let output = run(&["lint", "--json", "--root", &root.display().to_string()]);
    let document = assert_json_ok(&output, ExitCode::ProblemsFound);
    assert_eq!(
        document,
        json!({
            "findings": [{"file": "tools/x/src/main.rs", "line": 2, "literal": format!("/{}", "etc/hosts"), "rule": "system-path-literal"}],
            "files": 2
        })
    );
}

#[test]
fn lint_is_clean_without_findings() {
    let temp = TempDir::new().unwrap();
    write(temp.path(), "crates/x/src/lib.rs", "pub fn f() {}\n");
    let output = run(&[
        "lint",
        "--json",
        "--root",
        &temp.path().display().to_string(),
    ]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    assert_eq!(document, json!({"findings": [], "files": 1}));
}

#[test]
fn affected_follows_reverse_dependencies_of_given_files() {
    let temp = fixture(false);
    let output = run(&[
        "affected",
        "--json",
        "--manifest-path",
        &manifest(&temp),
        "--base",
        "main",
        "--files",
        "crates/a/src/lib.rs",
        "notes/readme.md",
    ]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    assert_eq!(
        document,
        json!({
            "base": "main",
            "all": false,
            "changed_files": ["crates/a/src/lib.rs", "notes/readme.md"],
            "packages": [
                {"name": "fake-a", "why": "changed: crates/a/src/lib.rs"},
                {"name": "fake-b", "why": "depends on fake-c"},
                {"name": "fake-c", "why": "depends on fake-a"}
            ],
            "nextest_filter": "rdeps(fake-a)",
            "tests": [],
            "unmapped": ["notes/readme.md"]
        })
    );
}

#[test]
fn affected_lockfile_change_selects_everything() {
    let temp = fixture(false);
    let output = run(&[
        "affected",
        "--json",
        "--manifest-path",
        &manifest(&temp),
        "--files",
        "Cargo.lock",
    ]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    assert_eq!(document["all"], json!(true));
    assert_eq!(document["nextest_filter"], json!("all()"));
    assert_eq!(document["packages"].as_array().map(Vec::len), Some(3));
}

/// The binary's own id, declared again here: the binary has no library target.
const TESTMAP_INVALID: ErrorSpec = ErrorSpec {
    id: "dev.testmap_invalid",
    code: ExitCode::InvalidInput,
    summary: "",
    details: &[
        DetailField::required("file", ""),
        DetailField::required("reason", ""),
    ],
};

#[test]
fn affected_reports_tests_and_crates_of_the_testmap() {
    let temp = fixture(false);
    write(
        temp.path(),
        "tests/testmap.toml",
        "[[map]]\npaths = [\"docs/**\"]\ntests = [\"task:links\", \"crate:fake-c\"]\n",
    );
    let output = run(&[
        "affected",
        "--json",
        "--manifest-path",
        &manifest(&temp),
        "--files",
        "docs/x.md",
    ]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    assert_eq!(
        document["tests"],
        json!([
            {"kind": "crate", "name": "fake-c", "why": "changed: docs/x.md"},
            {"kind": "task", "name": "links", "why": "changed: docs/x.md"}
        ])
    );
    assert_eq!(
        document["packages"],
        json!([
            {"name": "fake-b", "why": "depends on fake-c"},
            {"name": "fake-c", "why": "testmap: docs/x.md"}
        ])
    );
    assert_eq!(document["nextest_filter"], json!("rdeps(fake-c)"));
    assert_eq!(document["unmapped"], json!([]));
}

#[test]
fn broken_testmap_is_invalid_input() {
    let temp = fixture(false);
    write(temp.path(), "tests/testmap.toml", "[[map]]\npaths = []\n");
    let output = run(&[
        "affected",
        "--json",
        "--manifest-path",
        &manifest(&temp),
        "--files",
        "docs/x.md",
    ]);
    let catalog = ErrorCatalog::core().with(&[TESTMAP_INVALID]);
    assert_json_error(&output, &catalog, "dev.testmap_invalid");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn schema_errors_snapshot() {
    let output = run(&["schema", "errors"]);
    let document = assert_json_ok(&output, ExitCode::Ok);
    insta::assert_json_snapshot!(document);
}

#[test]
fn schema_of_each_command_is_a_json_schema() {
    for name in ["deps", "lint", "affected"] {
        let document: Value = assert_json_ok(&run(&["schema", name]), ExitCode::Ok);
        assert!(document.get("properties").is_some(), "{name}");
    }
}

#[test]
fn unknown_schema_name_exits_with_2() {
    assert_eq!(run(&["schema", "nope"]).status.code(), Some(2));
}

#[test]
fn a_line_the_parser_refuses_is_invalid_input_in_the_form_that_was_asked_for() {
    let asked = run(&["--json", "deps", "--no-such-flag"]);
    assert_eq!(asked.status.code(), Some(2));
    assert_json_error(&asked, &ErrorCatalog::core(), "input.invalid");

    let plain = run(&["deps", "--no-such-flag"]);
    assert_eq!(plain.status.code(), Some(2));
    assert!(plain.stdout.is_empty());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("--no-such-flag"));
}
