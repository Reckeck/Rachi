//! The user's layer over the defaults, in a temporary directory.

use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use rachi_config::{Config, Layer};
use serde_json::{Value, json};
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

    fn user_dir(&self) -> PathBuf {
        self.directory.path().join("user")
    }

    fn system_dir(&self) -> PathBuf {
        self.directory.path().join("system")
    }

    fn config(&self) -> Config {
        Config::at(self.user_dir(), self.system_dir())
    }

    fn user_file(&self) -> PathBuf {
        self.user_dir().join("snapshots.toml")
    }

    fn write_user(&self, text: &str) {
        fs::create_dir_all(self.user_dir()).unwrap();
        fs::write(self.user_file(), text).unwrap();
    }

    fn write_system(&self, name: &str, text: &str) {
        fs::create_dir_all(self.system_dir()).unwrap();
        fs::write(self.system_dir().join(name), text).unwrap();
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        collect(self.directory.path(), &mut found);
        found.sort();
        found
    }
}

fn collect(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, found);
        } else {
            found.push(path);
        }
    }
}

#[test]
fn without_a_user_layer_the_default_is_read() {
    let sandbox = Sandbox::new();
    let entry = sandbox.config().get(HOME_KEY).unwrap();
    assert_eq!(entry.key, HOME_KEY);
    assert_eq!(entry.value, json!("rw"));
    assert_eq!(entry.layer, Layer::Default);
}

#[test]
fn a_whole_file_and_a_table_can_be_read() {
    let sandbox = Sandbox::new();
    let whole = sandbox.config().get("snapshots").unwrap();
    assert_eq!(whole.value, json!({"snapboot": {"home": "rw"}}));
    let table = sandbox.config().get("snapshots.snapboot").unwrap();
    assert_eq!(table.value, json!({"home": "rw"}));
}

#[test]
fn set_writes_the_user_layer_and_get_reads_it_back() {
    let sandbox = Sandbox::new();
    let applied = sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(applied.changes[0].key, HOME_KEY);
    assert_eq!(applied.changes[0].before, json!("rw"));
    assert_eq!(applied.changes[0].after, json!("overlay"));

    let entry = sandbox.config().get(HOME_KEY).unwrap();
    assert_eq!(entry.value, json!("overlay"));
    assert_eq!(entry.layer, Layer::User);
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "[snapboot]\nhome = \"overlay\"\n"
    );
    assert_eq!(sandbox.files(), [sandbox.user_file()]);
}

#[test]
fn a_dry_run_of_set_and_reset_writes_nothing() {
    let sandbox = Sandbox::new();
    let planned = sandbox.config().set(HOME_KEY, "overlay", true).unwrap();
    assert!(planned.dry_run);
    assert_eq!(planned.changes[0].after, json!("overlay"));
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());

    sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    let before = fs::read(sandbox.user_file()).unwrap();
    let planned = sandbox.config().reset(None, true).unwrap();
    assert_eq!(planned.changes.len(), 1);
    assert_eq!(planned.changes[0].after, json!("rw"));
    assert_eq!(fs::read(sandbox.user_file()).unwrap(), before);
}

#[test]
fn setting_the_value_it_already_has_is_no_change() {
    let sandbox = Sandbox::new();
    let applied = sandbox.config().set(HOME_KEY, "rw", false).unwrap();
    assert_eq!(applied.changes, []);
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
}

#[test]
fn an_unknown_key_is_wrong_input_with_its_own_id() {
    let sandbox = Sandbox::new();
    let config = sandbox.config();
    let refusals = [
        config.get("snapshots.snapboot.hom").unwrap_err(),
        config.get("snapshot.snapboot.home").unwrap_err(),
        config.set("snapshots.nothing", "1", false).unwrap_err(),
        config.reset(Some("nowhere"), false).unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal.id(), "config.unknown_key");
        assert_eq!(refusal.code().as_u8(), 2);
        assert!(refusal.missing_details().is_empty());
    }
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
}

#[test]
fn a_value_the_schema_refuses_is_wrong_input_and_nothing_is_written() {
    let sandbox = Sandbox::new();
    let refusal = sandbox
        .config()
        .set(HOME_KEY, "sideways", false)
        .unwrap_err();
    assert_eq!(refusal.id(), "input.invalid");
    assert_eq!(refusal.code().as_u8(), 2);
    assert_eq!(refusal.details()["argument"], HOME_KEY);
    assert_eq!(refusal.details()["value"], "sideways");
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
}

#[test]
fn a_table_cannot_be_set_as_a_whole() {
    let sandbox = Sandbox::new();
    let refusal = sandbox
        .config()
        .set("snapshots.snapboot", "x", false)
        .unwrap_err();
    assert_eq!(refusal.id(), "input.invalid");
}

#[test]
fn diff_lists_what_differs_from_the_defaults() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.config().diff().unwrap(), []);
    sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    let differences = sandbox.config().diff().unwrap();
    assert_eq!(differences.len(), 1);
    assert_eq!(differences[0].key, HOME_KEY);
    assert_eq!(differences[0].default, json!("rw"));
    assert_eq!(differences[0].user, json!("overlay"));
}

#[test]
fn a_user_value_equal_to_the_default_is_no_difference() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"rw\"\n");
    assert_eq!(sandbox.config().diff().unwrap(), []);
}

#[test]
fn reset_of_a_key_removes_it_and_the_empty_file() {
    let sandbox = Sandbox::new();
    sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    let applied = sandbox.config().reset(Some(HOME_KEY), false).unwrap();
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(applied.changes[0].before, json!("overlay"));
    assert_eq!(applied.changes[0].after, json!("rw"));
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
    assert_eq!(sandbox.config().get(HOME_KEY).unwrap().value, json!("rw"));
}

#[test]
fn reset_of_what_is_not_set_changes_nothing() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.config().reset(None, false).unwrap().changes, []);
    assert_eq!(
        sandbox
            .config()
            .reset(Some(HOME_KEY), false)
            .unwrap()
            .changes,
        []
    );
}

#[test]
fn a_clean_configuration_validates() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"overlay\"\n");
    sandbox.write_system("install.toml", "schema = 1\nmode = \"disk\"\n");
    assert_eq!(sandbox.config().validate(), []);
}

#[test]
fn a_wrong_value_in_the_user_layer_is_a_finding() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"sideways\"\n");
    let issues = sandbox.config().validate();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].layer, Layer::User);
    assert_eq!(issues[0].file, "snapshots.toml");
    assert!(issues[0].message.contains("sideways"));
}

#[test]
fn an_unknown_key_in_the_user_layer_is_a_finding_that_names_it() {
    let sandbox = Sandbox::new();
    sandbox.write_user("extra = 1\n[snapboot]\nhome = \"rw\"\ntypo = true\n");
    let issues = sandbox.config().validate();
    let keys: Vec<Option<&str>> = issues.iter().map(|issue| issue.key.as_deref()).collect();
    assert_eq!(
        keys,
        [Some("snapshots.extra"), Some("snapshots.snapboot.typo")]
    );
}

#[test]
fn a_user_file_that_is_not_toml_is_a_finding_and_stops_get_and_set() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot\n");
    let issues = sandbox.config().validate();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].key, None);

    for refusal in [
        sandbox.config().get(HOME_KEY).unwrap_err(),
        sandbox
            .config()
            .set(HOME_KEY, "overlay", false)
            .unwrap_err(),
    ] {
        assert_eq!(refusal.id(), "config.invalid");
        assert_eq!(refusal.code().as_u8(), 4);
        assert!(refusal.missing_details().is_empty());
    }
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "[snapboot\n"
    );
}

#[test]
fn set_repairs_a_wrong_value_and_reset_removes_a_file_that_is_not_toml() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"sideways\"\n");
    assert_eq!(
        sandbox.config().get(HOME_KEY).unwrap_err().id(),
        "config.invalid"
    );
    sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    assert_eq!(sandbox.config().validate(), []);

    sandbox.write_user("[snapboot\n");
    assert_eq!(
        sandbox
            .config()
            .reset(Some(HOME_KEY), false)
            .unwrap_err()
            .id(),
        "config.invalid"
    );
    sandbox.config().reset(None, false).unwrap();
    assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
    assert_eq!(sandbox.config().validate(), []);
}

#[test]
fn a_system_file_without_the_schema_field_is_a_finding() {
    let sandbox = Sandbox::new();
    sandbox.write_system("install.toml", "schema = 1\n");
    sandbox.write_system("modules.toml", "enabled = []\n");
    sandbox.write_system("greeter.toml", "schema = \"one\"\n");
    sandbox.write_system("persist.toml", "schema = [\n");
    sandbox.write_system("notes.txt", "not a configuration file\n");
    let issues = sandbox.config().validate();
    let files: Vec<&str> = issues.iter().map(|issue| issue.file.as_str()).collect();
    assert_eq!(files, ["greeter.toml", "modules.toml", "persist.toml"]);
    for issue in &issues {
        assert_eq!(issue.layer, Layer::System);
    }
    assert_eq!(issues[1].key.as_deref(), Some("schema"));
}

#[test]
fn the_error_for_a_refused_commit_carries_the_findings() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"sideways\"\n");
    let issues = sandbox.config().validate();
    let refusal = rachi_config::invalid(&issues);
    assert_eq!(refusal.id(), "config.invalid");
    assert_eq!(refusal.code().as_u8(), 4);
    assert_eq!(refusal.details()["issues"][0]["file"], "snapshots.toml");
}

#[test]
fn no_output_names_the_directory_of_the_user() {
    let sandbox = Sandbox::new();
    sandbox.write_user("[snapboot]\nhome = \"sideways\"\n");
    let directory = sandbox.directory.path().to_string_lossy().into_owned();
    let issues = serde_json::to_string(&sandbox.config().validate()).unwrap();
    assert!(!issues.contains(&directory), "{issues}");
    sandbox.write_user("[snapboot\n");
    let refusal = sandbox.config().get(HOME_KEY).unwrap_err();
    let envelope = serde_json::to_string(&refusal.envelope()).unwrap();
    assert!(!envelope.contains(&directory), "{envelope}");
}

#[test]
fn config_file_schemas() {
    insta::assert_json_snapshot!(rachi_config::file_schemas());
}

#[derive(Clone, Debug)]
enum Step {
    Set(&'static str),
    ResetKey,
    ResetAll,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        prop_oneof![Just("rw"), Just("overlay")].prop_map(Step::Set),
        Just(Step::ResetKey),
        Just(Step::ResetAll),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn set_then_get_returns_the_value_and_reset_returns_the_default(
        steps in proptest::collection::vec(step(), 1..12),
    ) {
        let sandbox = Sandbox::new();
        let config = sandbox.config();
        for step in steps {
            let expected = match step {
                Step::Set(value) => {
                    config.set(HOME_KEY, value, false).unwrap();
                    value
                }
                Step::ResetKey => {
                    config.reset(Some(HOME_KEY), false).unwrap();
                    "rw"
                }
                Step::ResetAll => {
                    config.reset(None, false).unwrap();
                    "rw"
                }
            };
            prop_assert_eq!(config.get(HOME_KEY).unwrap().value, Value::from(expected));
            prop_assert_eq!(config.diff().unwrap().is_empty(), expected == "rw");
            prop_assert_eq!(config.validate(), []);
        }
    }

    #[test]
    fn diff_after_reset_is_empty(
        values in proptest::collection::vec(prop_oneof![Just("rw"), Just("overlay")], 0..6),
        whole in any::<bool>(),
    ) {
        let sandbox = Sandbox::new();
        let config = sandbox.config();
        for value in values {
            config.set(HOME_KEY, value, false).unwrap();
        }
        config.reset(if whole { None } else { Some("snapshots") }, false).unwrap();
        prop_assert_eq!(config.diff().unwrap(), []);
        prop_assert_eq!(sandbox.files(), Vec::<PathBuf>::new());
    }
}

const ANNOTATED: &str = r#"# Notes of the user, kept by hand.
later_key = 1

[snapboot]
# The laptop is shared.
home = "overlay" # until the summer

[another]
first = true
"#;

#[test]
fn set_keeps_the_comments_and_the_order_of_the_file() {
    let sandbox = Sandbox::new();
    sandbox.write_user(ANNOTATED);
    sandbox.config().set(HOME_KEY, "rw", false).unwrap();
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        ANNOTATED.replace("\"overlay\"", "\"rw\"")
    );
}

#[test]
fn set_adds_a_missing_key_after_what_is_there() {
    let sandbox = Sandbox::new();
    sandbox.write_user("# Only a note so far.\nlater_key = 1\n");
    sandbox.config().set(HOME_KEY, "overlay", false).unwrap();
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "# Only a note so far.\nlater_key = 1\n\n[snapboot]\nhome = \"overlay\"\n"
    );
}

#[test]
fn reset_of_a_key_keeps_the_rest_of_the_file_as_it_was() {
    let sandbox = Sandbox::new();
    sandbox.write_user(ANNOTATED);
    sandbox.config().reset(Some(HOME_KEY), false).unwrap();
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "# Notes of the user, kept by hand.\nlater_key = 1\n\n[another]\nfirst = true\n"
    );
    assert_eq!(
        sandbox.config().get(HOME_KEY).unwrap().layer,
        Layer::Default
    );
}

#[test]
fn reset_drops_a_table_it_emptied_unless_a_comment_stands_over_it() {
    let sandbox = Sandbox::new();
    sandbox.write_user("later_key = 1\n\n[snapboot]\nhome = \"overlay\"\n");
    sandbox.config().reset(Some(HOME_KEY), false).unwrap();
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "later_key = 1\n"
    );

    sandbox.write_user("# Why this table is here.\n[snapboot]\nhome = \"overlay\"\n");
    sandbox.config().reset(Some(HOME_KEY), false).unwrap();
    assert_eq!(
        fs::read_to_string(sandbox.user_file()).unwrap(),
        "# Why this table is here.\n[snapboot]\n"
    );
}
