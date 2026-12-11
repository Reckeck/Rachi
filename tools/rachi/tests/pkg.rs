//! `rachi pkg` against the daemon's own service on a socket, with a backend
//! in memory.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::catalog;
use common::daemon::World;
use rachi_agent::testing::assert_json_error;

#[test]
fn what_a_person_reads() {
    let world = World::new();
    let mut said = Vec::new();
    for arguments in [
        &["search", "editor"][..],
        &["search", "nobody"],
        &["info", "editor"],
        &["install", "editor", "--dry-run"],
        &["install", "editor"],
        &["list"],
        &["diff"],
        &["install", "editor"],
        &["remove", "editor"],
        &["list"],
        &["sync"],
    ] {
        said.push(format!(
            "$ rachi pkg {}\n{}",
            arguments.join(" "),
            world.plain(arguments)
        ));
    }
    insta::assert_snapshot!(said.join("\n"));
}

#[test]
fn an_installation_is_in_the_manifest_and_a_removal_out_of_it() {
    let world = World::new();
    assert_eq!(
        world.change(&["install", "editor", "viewer"])["changed"],
        true
    );
    assert!(world.manifest().contains("editor"));
    assert_eq!(world.change(&["install", "editor"])["changed"], false);
    assert_eq!(world.change(&["remove", "editor"])["changed"], true);
    assert!(!world.manifest().contains("editor"));
    assert!(world.manifest().contains("viewer"));
}

#[test]
fn a_tool_is_written_with_its_version() {
    let world = World::new();
    world.change(&["install", "node", "--via", "mise", "--version", "22"]);
    let manifest = world.manifest();
    assert!(manifest.contains("[mise]"), "{manifest}");
    assert!(manifest.contains("node = \"22\""), "{manifest}");
}

#[test]
fn a_second_sync_has_nothing_to_do() {
    let world = World::new();
    world.write_manifest(
        "[pacman]\npackages = [\"viewer\"]\n\n[flatpak]\npackages = [\"org.example.App\"]\n",
    );
    let first = world.change(&["sync"]);
    assert_eq!(first["changed"], true);
    assert_eq!(first["warnings"][0]["kind"], "skipped");
    let second = world.change(&["sync"]);
    assert_eq!(second["changed"], false);
    assert_eq!(second["done"], serde_json::json!([]));
}

#[test]
fn only_prune_removes_what_left_the_manifest() {
    let world = World::new();
    world.change(&["install", "editor"]);
    world.write_manifest("");
    assert_eq!(world.change(&["sync"])["changed"], false);
    let planned = world.change(&["sync", "--prune", "--dry-run"]);
    assert_eq!(planned["changed"], false);
    assert_eq!(planned["done"][0]["verb"], "remove");
    assert_eq!(world.change(&["sync", "--prune"])["changed"], true);
    let left = world.change(&["list"]);
    assert_eq!(left["items"], serde_json::json!([]));
}

#[test]
fn a_source_that_is_off_is_code_6_and_an_unknown_one_code_2() {
    let world = World::new();
    let off = world.rachi(&["install", "editor", "--via", "flatpak"]);
    assert_eq!(off.status.code(), Some(6));
    let refusal = assert_json_error(&off, &catalog(), "module.unsupported");
    assert_eq!(refusal.error.details["module"], "pkg.flatpak");
    let unknown = world.rachi(&["list", "--via", "nobody"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert_json_error(&unknown, &catalog(), "input.invalid");
}

#[test]
fn a_package_nobody_has_is_code_2() {
    let world = World::new();
    let output = world.rachi(&["install", "nothing-like-it"]);
    assert_eq!(output.status.code(), Some(2));
    assert_json_error(&output, &catalog(), "pkg.not_found");
}

#[test]
fn ctrl_c_asks_the_operation_to_stop_and_waits_for_its_answer() {
    let world = World::new();
    world.pacman.slow_down(Duration::from_secs(2));
    let running = world
        .command(&["install", "editor", "viewer", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while !world.daemon.is_changing() {
        assert!(Instant::now() < until, "the operation never began");
        thread::sleep(Duration::from_millis(10));
    }
    let interrupted = Command::new("kill")
        .args(["-INT", &running.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());
    let begun = Instant::now();
    let output = running.wait_with_output().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("cancelled"), "{text}");
    assert!(world.manifest().is_empty());
}

#[test]
fn another_root_is_refused() {
    let world = World::new();
    let output = world.rachi(&["list", "--root", "/nowhere"]);
    assert_eq!(output.status.code(), Some(2));
    assert_json_error(&output, &catalog(), "input.invalid");
}

#[test]
fn without_a_daemon_one_is_started_and_its_silence_is_an_error() {
    let directory = tempfile::tempdir().unwrap();
    let rachi = directory.path().join("rachi");
    std::fs::copy(env!("CARGO_BIN_EXE_rachi"), &rachi).unwrap();
    let ask = || {
        Command::new(&rachi)
            .args(["pkg", "list", "--json"])
            .env_remove("XDG_RUNTIME_DIR")
            .env("HOME", directory.path())
            .env("TMPDIR", directory.path())
            .output()
            .unwrap()
    };
    let absent = assert_json_error(&ask(), &catalog(), "internal.error");
    assert!(
        absent
            .error
            .message
            .contains("rachi-pkgd cannot be started")
    );

    let daemon = directory.path().join("rachi-pkgd");
    std::fs::write(&daemon, "#!/bin/sh\necho \"$@\" > \"$HOME/asked\"\n").unwrap();
    std::fs::set_permissions(&daemon, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_json_error(&ask(), &catalog(), "internal.error");
    assert_eq!(
        std::fs::read_to_string(directory.path().join("asked")).unwrap(),
        "--socket-on-stdin --exit-when-idle 1\n"
    );
}
