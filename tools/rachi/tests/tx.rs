//! `rachi tx` through the binary, on snapshots in memory under a temporary
//! root.

mod common;

use std::process::{Command, Stdio};

use common::{ROOT_UID, Sandbox, USER_UID, catalog};
use rachi_agent::ExitCode;
use rachi_agent::testing::{assert_json_error, assert_json_ok};
use serde_json::{Value, json};

fn states(sandbox: &Sandbox) -> Vec<(String, String)> {
    let listed = assert_json_ok(&sandbox.rachi_as(USER_UID, &["tx", "list"]), ExitCode::Ok);
    listed["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| {
            (
                record["id"].as_str().unwrap().to_owned(),
                record["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn begin(sandbox: &Sandbox) -> String {
    let begun = assert_json_ok(&sandbox.rachi(&["tx", "begin"]), ExitCode::Ok);
    begun["transaction"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_full_circle_commits_one_transaction_and_rolls_back_another() {
    let sandbox = Sandbox::new();
    assert_eq!(states(&sandbox), []);

    let begun = assert_json_ok(
        &sandbox.rachi(&[
            "tx",
            "begin",
            "--who",
            "agent",
            "--description",
            "try a setting",
        ]),
        ExitCode::Ok,
    );
    assert_eq!(begun["dry_run"], false);
    assert_eq!(begun["configs"], json!(["root"]));
    assert_eq!(begun["transaction"]["who"], "agent");
    assert_eq!(begun["transaction"]["description"], "try a setting");
    let first = begun["transaction"]["id"].as_str().unwrap().to_owned();
    assert!(sandbox.state_file().exists());
    assert_eq!(states(&sandbox), [(first.clone(), "open".to_owned())]);

    let committed = assert_json_ok(&sandbox.rachi(&["tx", "commit"]), ExitCode::Ok);
    assert_eq!(committed["dry_run"], false);
    assert_eq!(committed["id"], first.as_str());
    assert_eq!(committed["snapshots"][0]["config"], "root");
    assert_eq!(committed["snapshots"][0]["pre"], "root/1");
    assert_eq!(committed["snapshots"][0]["post"], "root/2");
    assert!(!sandbox.state_file().exists());
    assert_eq!(states(&sandbox), [(first.clone(), "committed".to_owned())]);

    let second = begin(&sandbox);
    let rolled_back = assert_json_ok(&sandbox.rachi(&["tx", "rollback"]), ExitCode::Ok);
    assert_eq!(rolled_back["dry_run"], false);
    assert_eq!(rolled_back["id"], second.as_str());
    assert_eq!(rolled_back["outcome"], "applied");
    assert!(!sandbox.state_file().exists());
    assert_eq!(
        states(&sandbox),
        [
            (first.clone(), "committed".to_owned()),
            (second, "rolled_back".to_owned())
        ]
    );

    let again = assert_json_ok(&sandbox.rachi(&["tx", "rollback", &first]), ExitCode::Ok);
    assert_eq!(again["id"], first.as_str());
    assert_eq!(again["outcome"], "applied");
}

#[test]
fn without_root_every_change_is_code_3_and_the_list_is_still_read() {
    let sandbox = Sandbox::new();
    begin(&sandbox);
    for arguments in [
        &["tx", "begin"][..],
        &["tx", "commit"],
        &["tx", "rollback"],
        &["tx", "begin", "--dry-run"],
        &["tx", "commit", "--dry-run"],
        &["tx", "rollback", "--dry-run"],
    ] {
        let refusal = assert_json_error(
            &sandbox.rachi_as(USER_UID, arguments),
            &catalog(),
            "auth.required",
        );
        assert_eq!(refusal.error.code.as_u8(), 3, "{arguments:?}");
    }
    assert_eq!(states(&sandbox).len(), 1);
}

#[test]
fn a_second_begin_is_tx_busy_and_names_the_open_transaction() {
    let sandbox = Sandbox::new();
    let open = begin(&sandbox);
    let before = sandbox.files();
    let refusal = assert_json_error(&sandbox.rachi(&["tx", "begin"]), &catalog(), "tx.busy");
    assert_eq!(refusal.error.code.as_u8(), 1);
    assert_eq!(refusal.error.details["id"], open.as_str());
    assert_eq!(refusal.error.details["who"], "user");
    assert_eq!(sandbox.files(), before);
}

#[test]
fn of_many_begins_at_once_exactly_one_opens_a_transaction() {
    let sandbox = Sandbox::new();
    let children: Vec<_> = (0..8)
        .map(|_| {
            sandbox
                .command(ROOT_UID, &["tx", "begin", "--json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("rachi starts")
        })
        .collect();
    let mut opened = Vec::new();
    for child in children {
        let output = child.wait_with_output().unwrap();
        if output.status.success() {
            let begun = assert_json_ok(&output, ExitCode::Ok);
            opened.push(begun["transaction"]["id"].as_str().unwrap().to_owned());
        } else {
            let refusal: Value = serde_json::from_slice(&output.stdout).unwrap();
            let id = refusal["error"]["id"].as_str().unwrap().to_owned();
            assert!(id == "system.busy" || id == "tx.busy", "{id}");
            assert_eq!(output.status.code(), Some(1));
        }
    }
    assert_eq!(opened.len(), 1);
    assert_eq!(states(&sandbox), [(opened[0].clone(), "open".to_owned())]);
    let state: Value =
        serde_json::from_slice(&std::fs::read(sandbox.state_file()).unwrap()).unwrap();
    assert_eq!(state["id"], opened[0].as_str());
}

#[test]
fn dry_run_says_what_would_happen_writes_nothing_and_takes_no_snapshot() {
    let sandbox = Sandbox::new();
    let before = sandbox.files();
    let planned = assert_json_ok(&sandbox.rachi(&["tx", "begin", "--dry-run"]), ExitCode::Ok);
    assert_eq!(planned["dry_run"], true);
    assert_eq!(planned["transaction"], Value::Null);
    assert_eq!(planned["configs"], json!(["root"]));
    assert_eq!(sandbox.files(), before);

    let open = begin(&sandbox);
    let before = sandbox.files();
    let commit = assert_json_ok(&sandbox.rachi(&["tx", "commit", "--dry-run"]), ExitCode::Ok);
    assert_eq!(commit["dry_run"], true);
    assert_eq!(commit["id"], open.as_str());
    assert_eq!(commit["snapshots"], json!([]));
    let rollback = assert_json_ok(
        &sandbox.rachi(&["tx", "rollback", "--dry-run"]),
        ExitCode::Ok,
    );
    assert_eq!(rollback["dry_run"], true);
    assert_eq!(rollback["id"], open.as_str());
    assert_eq!(rollback["outcome"], Value::Null);
    assert_json_error(
        &sandbox.rachi(&["tx", "begin", "--dry-run"]),
        &catalog(),
        "tx.busy",
    );
    assert_eq!(sandbox.files(), before);
    assert_eq!(states(&sandbox), [(open, "open".to_owned())]);
}

#[test]
fn home_is_code_6_with_the_missing_configuration_where_it_is_not_snapshotted() {
    let sandbox = Sandbox::new();
    for arguments in [
        &["tx", "begin", "--home"][..],
        &["tx", "begin", "--home", "--dry-run"],
    ] {
        let refusal =
            assert_json_error(&sandbox.rachi(arguments), &catalog(), "module.unsupported");
        assert_eq!(refusal.error.code.as_u8(), 6);
        assert_eq!(refusal.error.details["module"], "fs.mem");
        assert_eq!(refusal.error.details["config"], "home");
    }
    assert_eq!(states(&sandbox), []);
}

#[test]
fn a_configuration_that_is_not_valid_refuses_the_commit_with_code_4() {
    let sandbox = Sandbox::new();
    let open = begin(&sandbox);
    sandbox.write_user_config("[snapboot]\nhome = \"sometimes\"\n");
    for arguments in [&["tx", "commit"][..], &["tx", "commit", "--dry-run"]] {
        let refusal = assert_json_error(&sandbox.rachi(arguments), &catalog(), "config.invalid");
        assert_eq!(refusal.error.code.as_u8(), 4);
    }
    assert_eq!(states(&sandbox), [(open.clone(), "open".to_owned())]);

    sandbox.write_user_config("[snapboot]\nhome = \"overlay\"\n");
    assert_json_ok(&sandbox.rachi(&["tx", "commit"]), ExitCode::Ok);
    assert_eq!(states(&sandbox), [(open, "committed".to_owned())]);
}

#[test]
fn nothing_open_and_an_unknown_id_are_told_apart() {
    let sandbox = Sandbox::new();
    let none = assert_json_error(&sandbox.rachi(&["tx", "commit"]), &catalog(), "tx.none");
    assert_eq!(none.error.code.as_u8(), 1);
    assert_json_error(&sandbox.rachi(&["tx", "rollback"]), &catalog(), "tx.none");
    let unknown = assert_json_error(
        &sandbox.rachi(&["tx", "rollback", "20260101-000000-0001"]),
        &catalog(),
        "tx.unknown",
    );
    assert_eq!(unknown.error.code.as_u8(), 2);
    let malformed = assert_json_error(
        &sandbox.rachi(&["tx", "rollback", "not an id"]),
        &catalog(),
        "input.invalid",
    );
    assert_eq!(malformed.error.code.as_u8(), 2);
}

#[test]
fn a_transaction_left_open_by_another_boot_refuses_begin_and_takes_commit() {
    let sandbox = Sandbox::new();
    let open = begin(&sandbox);
    sandbox.reboot();
    let refusal = assert_json_error(&sandbox.rachi(&["tx", "begin"]), &catalog(), "tx.open");
    assert_eq!(refusal.error.details["id"], open.as_str());
    assert_json_ok(&sandbox.rachi(&["tx", "commit"]), ExitCode::Ok);
}

#[test]
fn a_temporary_root_without_snapshots_in_memory_is_refused_before_anything_runs() {
    let sandbox = Sandbox::new();
    let before = sandbox.files();
    for arguments in [&["tx", "begin"][..], &["tx", "list"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_rachi"))
            .args(arguments)
            .arg("--json")
            .arg("--root")
            .arg(sandbox.root())
            .output()
            .unwrap();
        let refusal = assert_json_error(&output, &catalog(), "input.invalid");
        assert_eq!(refusal.error.code.as_u8(), 2);
    }
    assert_eq!(sandbox.files(), before);
}

#[test]
fn the_list_does_not_depend_on_the_locale() {
    let sandbox = Sandbox::new();
    begin(&sandbox);
    let plain = sandbox.rachi(&["tx", "list"]);
    let russian = sandbox
        .command(ROOT_UID, &["tx", "list", "--json"])
        .env("LANG", "ru_RU.UTF-8")
        .env("LC_ALL", "ru_RU.UTF-8")
        .env("LANGUAGE", "ru")
        .output()
        .unwrap();
    assert_eq!(plain.stdout, russian.stdout);
    assert_eq!(plain.status, russian.status);
}

#[test]
fn schema_tx_snapshot() {
    let sandbox = Sandbox::new();
    let schema = assert_json_ok(&sandbox.rachi(&["schema", "tx"]), ExitCode::Ok);
    insta::assert_json_snapshot!("schema_tx", schema);
}

#[test]
fn without_json_the_answer_is_text_and_an_error_goes_to_stderr_with_the_same_code() {
    let sandbox = Sandbox::new();
    let refused = sandbox.rachi_plain(&["tx", "commit"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("[tx.none]"));

    let begun = sandbox.rachi_plain(&["tx", "begin"]);
    assert_eq!(begun.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&begun.stdout).starts_with("opened transaction "));
    let rolled_back = sandbox.rachi_plain(&["tx", "rollback"]);
    assert!(String::from_utf8_lossy(&rolled_back.stdout).starts_with("rolled back transaction "));
}

#[test]
fn a_committed_transaction_that_a_later_rollback_took_out_is_listed_as_rolled_back() {
    let sandbox = Sandbox::new();
    let first = begin(&sandbox);
    assert_json_ok(&sandbox.rachi(&["tx", "commit"]), ExitCode::Ok);
    let second = begin(&sandbox);
    assert_json_ok(&sandbox.rachi(&["tx", "commit"]), ExitCode::Ok);

    assert_json_ok(&sandbox.rachi(&["tx", "rollback", &first]), ExitCode::Ok);
    assert_eq!(
        states(&sandbox),
        [
            (first, "rolled_back".to_owned()),
            (second, "rolled_back".to_owned())
        ]
    );
    let text = sandbox.rachi_plain(&["tx", "list"]);
    assert!(!String::from_utf8_lossy(&text.stdout).contains("committed"));
}
