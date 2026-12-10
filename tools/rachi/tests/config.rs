//! `rachi config` through the binary, with the user's layer and the system
//! in a temporary directory.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use rachi_agent::testing::{assert_json_error, assert_json_ok};
use rachi_agent::{ErrorCatalog, ExitCode};
use serde_json::json;
use tempfile::TempDir;

const HOME_KEY: &str = "snapshots.snapboot.home";

struct Sandbox {
    directory: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            directory: TempDir::new().unwrap(),
        }
    }

    fn root(&self) -> PathBuf {
        self.directory.path().join("root")
    }

    fn config_home(&self) -> PathBuf {
        self.directory.path().join("home/.config")
    }

    fn user_file(&self) -> PathBuf {
        self.config_home().join("rachi/snapshots.toml")
    }

    fn write_user(&self, text: &str) {
        fs::create_dir_all(self.user_file().parent().unwrap()).unwrap();
        fs::write(self.user_file(), text).unwrap();
    }

    fn write_system(&self, name: &str, text: &str) {
        let directory = self.root().join("etc/rachi");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(name), text).unwrap();
    }

    fn rachi_in(&self, arguments: &[&str], locale: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rachi"))
            .args(arguments)
            .arg("--root")
            .arg(self.root())
            .env("HOME", self.directory.path().join("home"))
            .env("XDG_CONFIG_HOME", self.config_home())
            .env("LANG", locale)
            .env("LC_ALL", locale)
            .output()
            .expect("rachi starts")
    }

    fn rachi(&self, arguments: &[&str]) -> Output {
        self.rachi_in(arguments, "C")
    }
}

fn catalog() -> ErrorCatalog {
    ErrorCatalog::core().with(rachi_config::ERRORS)
}

#[test]
fn get_reads_the_default_and_then_what_set_wrote() {
    let sandbox = Sandbox::new();
    let entry = assert_json_ok(
        &sandbox.rachi(&["config", "get", HOME_KEY, "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(
        entry,
        json!({"key": HOME_KEY, "value": "rw", "layer": "default"})
    );

    let applied = assert_json_ok(
        &sandbox.rachi(&["config", "set", HOME_KEY, "overlay", "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(
        applied,
        json!({"dry_run": false, "changes": [
            {"key": HOME_KEY, "before": "rw", "after": "overlay"}
        ]})
    );
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "[snapboot]\nhome = \"overlay\"\n"
    );

    let entry = assert_json_ok(
        &sandbox.rachi(&["config", "get", HOME_KEY, "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(entry["value"], "overlay");
    assert_eq!(entry["layer"], "user");
}

#[test]
fn a_dry_run_says_what_would_change_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let planned = assert_json_ok(
        &sandbox.rachi(&["config", "set", HOME_KEY, "overlay", "--dry-run", "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(planned["dry_run"], true);
    assert_eq!(planned["changes"][0]["after"], "overlay");
    assert!(!sandbox.directory.path().join("home").exists());

    sandbox.write_user("[snapboot]\nhome = \"overlay\"\n");
    let before = fs::read(sandbox.user_file()).unwrap();
    for arguments in [
        &["config", "reset", "--dry-run", "--json"][..],
        &["config", "reset", HOME_KEY, "--dry-run", "--json"][..],
        &["config", "set", HOME_KEY, "rw", "--dry-run", "--json"][..],
    ] {
        let planned = assert_json_ok(&sandbox.rachi(arguments), ExitCode::Ok);
        assert_eq!(planned["dry_run"], true, "{arguments:?}");
        assert_eq!(planned["changes"][0]["after"], "rw", "{arguments:?}");
        assert_eq!(fs::read(sandbox.user_file()).unwrap(), before);
    }
}

#[test]
fn reset_brings_the_default_back() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"overlay\"\n");
    let applied = assert_json_ok(&sandbox.rachi(&["config", "reset", "--json"]), ExitCode::Ok);
    assert_eq!(applied["changes"][0]["key"], HOME_KEY);
    assert!(!sandbox.user_file().exists());
    let entry = assert_json_ok(
        &sandbox.rachi(&["config", "get", HOME_KEY, "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(entry["value"], "rw");
}

#[test]
fn an_unknown_key_is_exit_code_2_with_the_known_keys() {
    let sandbox = Sandbox::new();
    for arguments in [
        &["config", "get", "snapshots.snapboot.hom", "--json"][..],
        &["config", "set", "snapshot.snapboot.home", "rw", "--json"][..],
        &["config", "reset", "nowhere", "--json"][..],
    ] {
        let envelope =
            assert_json_error(&sandbox.rachi(arguments), &catalog(), "config.unknown_key");
        assert_eq!(envelope.error.code.as_u8(), 2);
        assert_eq!(envelope.error.details["known"], json!([HOME_KEY]));
    }
    assert!(!sandbox.user_file().exists());
}

#[test]
fn a_value_the_schema_refuses_is_exit_code_2_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let envelope = assert_json_error(
        &sandbox.rachi(&["config", "set", HOME_KEY, "sideways", "--json"]),
        &catalog(),
        "input.invalid",
    );
    assert_eq!(envelope.error.code.as_u8(), 2);
    assert_eq!(envelope.error.details["argument"], HOME_KEY);
    assert!(!sandbox.user_file().exists());
}

#[test]
fn validate_is_0_when_clean_and_4_with_findings() {
    let sandbox = Sandbox::new();
    sandbox.write_system("install.toml", "schema = 1\nmode = \"disk\"\n");
    let clean = assert_json_ok(
        &sandbox.rachi(&["config", "validate", "--json"]),
        ExitCode::Ok,
    );
    assert_eq!(clean, json!({"issues": []}));

    sandbox.write_user("[snapboot]\nhome = \"sideways\"\n");
    sandbox.write_system("modules.toml", "enabled = []\n");
    let found = assert_json_ok(
        &sandbox.rachi(&["config", "validate", "--json"]),
        ExitCode::ProblemsFound,
    );
    let issues = found["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0]["layer"], "user");
    assert_eq!(issues[0]["file"], "snapshots.toml");
    assert_eq!(
        issues[1],
        json!({"layer": "system", "file": "modules.toml", "key": "schema",
               "message": "the field `schema` is missing"})
    );
}

#[test]
fn validate_is_the_same_under_any_locale_and_names_no_directory() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot\n");
    let plain = sandbox.rachi_in(&["config", "validate", "--json"], "C");
    let russian = sandbox.rachi_in(&["config", "validate", "--json"], "ru_RU.UTF-8");
    assert_eq!(plain.status.code(), Some(4));
    let printed = String::from_utf8(plain.stdout).unwrap();
    assert_eq!(printed, String::from_utf8(russian.stdout).unwrap());
    assert!(
        !printed.contains(sandbox.directory.path().to_str().unwrap()),
        "{printed}"
    );
}

#[test]
fn diff_is_0_without_differences_and_4_with_them() {
    let sandbox = Sandbox::new();
    let same = assert_json_ok(&sandbox.rachi(&["config", "diff", "--json"]), ExitCode::Ok);
    assert_eq!(same, json!({"differences": []}));

    sandbox.write_user("[snapboot]\nhome = \"overlay\"\n");
    let differs = assert_json_ok(
        &sandbox.rachi(&["config", "diff", "--json"]),
        ExitCode::ProblemsFound,
    );
    assert_eq!(
        differs,
        json!({"differences": [{"key": HOME_KEY, "default": "rw", "user": "overlay"}]})
    );
}

#[test]
fn a_user_file_that_is_not_toml_refuses_get_with_exit_code_4() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot\n");
    let envelope = assert_json_error(
        &sandbox.rachi(&["config", "get", HOME_KEY, "--json"]),
        &catalog(),
        "config.invalid",
    );
    assert_eq!(envelope.error.code.as_u8(), 4);
    assert_eq!(
        envelope.error.details["issues"][0]["file"],
        "snapshots.toml"
    );
}

#[test]
fn without_json_the_answers_are_text() {
    let sandbox = Sandbox::new();
    let text = |arguments: &[&str]| {
        let output = sandbox.rachi(arguments);
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    assert_eq!(text(&["config", "get", HOME_KEY]), (0, "rw\n".to_owned()));
    assert_eq!(
        text(&["config", "set", HOME_KEY, "overlay", "--dry-run"]),
        (
            0,
            format!("would change {HOME_KEY}: \"rw\" -> \"overlay\"\n")
        )
    );
    assert_eq!(
        text(&["config", "set", HOME_KEY, "overlay"]),
        (0, format!("changed {HOME_KEY}: \"rw\" -> \"overlay\"\n"))
    );
    assert_eq!(
        text(&["config", "diff"]),
        (4, format!("{HOME_KEY}: \"rw\" -> \"overlay\"\n"))
    );
    assert_eq!(
        text(&["config", "validate"]),
        (0, "the configuration is valid\n".to_owned())
    );
    assert_eq!(
        text(&["config", "set", HOME_KEY, "overlay"]),
        (0, "nothing to change\n".to_owned())
    );
}

#[test]
fn schema_config() {
    let sandbox = Sandbox::new();
    let schema = assert_json_ok(&sandbox.rachi(&["schema", "config"]), ExitCode::Ok);
    assert_eq!(schema["files"]["snapshots"]["title"], "Snapshots");
    for command in ["get", "set", "reset", "validate", "diff"] {
        assert!(schema["commands"][command].is_object(), "{command}");
    }
    insta::assert_json_snapshot!(schema);
}
