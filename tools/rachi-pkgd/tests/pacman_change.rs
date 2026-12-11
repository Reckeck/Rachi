//! The changing commands over the recordings of experiment E2 and a fake host.

use std::cell::Cell;
use std::rc::Rc;

use rachi_agent::AgentError;
use rachi_host::{FakeHost, Host, Output, Watch};
use rachi_pkg_core::types::Progress;
use rachi_pkgd::pacman::change::{self, ProgressParser, ProgressWatch, Verdict};

mod common;
use common::{recorded, typed};

const LIST: &str = "env LC_ALL=C pacman -Q";
const EXPLICIT: &str = "env LC_ALL=C pacman -Qqe";
const CHECK: &str = "env LC_ALL=C pacman -Dk";
const CLEAN: &str = "No database errors have been found!\n";

fn envelope(error: &AgentError) -> serde_json::Value {
    serde_json::to_value(error.envelope()).expect("an envelope is JSON")
}

struct Silent {
    stop: bool,
}

impl Watch for Silent {
    fn line(&mut self, _line: &str) {}

    fn cancelled(&self) -> bool {
        self.stop
    }
}

fn host_with(change: &str, output: Output) -> FakeHost {
    let host = FakeHost::new();
    host.reply(LIST, Output::ok("a 1.0-1\n"));
    host.reply(EXPLICIT, Output::ok("a\n"));
    host.reply(CHECK, Output::ok(CLEAN));
    host.reply(change, output);
    host
}

#[test]
fn the_four_operations_run_through_follow() {
    let mut host = host_with("env LC_ALL=C pacman -S", recorded("S-b", 0));
    host.reply("env LC_ALL=C pacman -R", recorded("Rs-b", 0));
    host.reply("env LC_ALL=C pacman -U", recorded("U-f", 0));
    let mut watch = Silent { stop: false };
    change::install(&mut host, &["b", "c"], &mut watch).unwrap();
    change::remove(&mut host, &["b"], &mut watch).unwrap();
    change::update(&mut host, &mut watch).unwrap();
    change::install_files(&mut host, &["/w/pkgs/f-1.0-1-any.pkg.tar.zst"], &mut watch).unwrap();
    insta::assert_debug_snapshot!(host.transcript());
}

#[test]
fn a_name_that_looks_like_an_option_is_refused_before_anything_runs() {
    let mut host = FakeHost::new();
    let mut watch = Silent { stop: false };
    for names in [&["-Rns"][..], &["a", "--root=/x"], &[], &[""]] {
        let error = change::install(&mut host, names, &mut watch)
            .unwrap_err()
            .error;
        assert_eq!(error.id(), "input.invalid");
        assert_eq!(error.code() as i32, 2);
        assert!(change::remove(&mut host, names, &mut watch).is_err());
    }
    for paths in [
        &["relative.pkg.tar.zst"][..],
        &["/x/not-a-package.txt"],
        &["-U/x.pkg.tar.zst"],
        &[],
    ] {
        assert!(change::install_files_command(paths).is_err(), "{paths:?}");
    }
    assert!(host.transcript().is_empty());
}

#[test]
fn a_cancelled_change_is_no_success_though_pacman_exits_with_zero() {
    let mut host = host_with("env LC_ALL=C pacman -S", recorded("S-b", 0));
    let mut watch = Silent { stop: true };
    let error = change::install(&mut host, &["b"], &mut watch)
        .unwrap_err()
        .error;
    assert!(
        host.transcript()
            .contains(&format!("interrupt: {}", transcript_command(&host)))
    );
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["reason"], "cancelled");
    assert_eq!(error.details()["changed"], false);

    let lists = ["a 1.0-1\n", "a 1.0-1\nb 1.0-1\n"];
    let mut host = host_that_changes(lists, Output::ok(CLEAN), recorded("S-b", 0));
    let error = change::install(&mut host, &["b", "c"], &mut watch)
        .unwrap_err()
        .error;
    assert_eq!(error.details()["changed"], true, "one package was finished");
}

fn transcript_command(host: &FakeHost) -> String {
    host.transcript()[0].trim_start_matches("run: ").to_owned()
}

#[test]
fn every_recorded_failure_is_told_apart() {
    let cases = [
        ("file_conflict", recorded("S-file-conflict", 1)),
        ("locked", recorded("lock-S", 1)),
        ("stale_database", recorded("stale-db-S", 1)),
        ("disk_full_checkspace", recorded("full-S-checkspace", 1)),
        ("disk_full_download", recorded("full-download", 1)),
        ("disk_full_extract", recorded("full-S-small", 1)),
        ("hook_refused", recorded("hook-abort-S", 1)),
        ("hook_missing", recorded("hook-exec-missing", 1)),
        ("not_root", recorded("S-as-user", 1)),
        ("missing_dependency", recorded("S-missing-dep", 1)),
        ("unknown_target", recorded("S-unknown", 1)),
        ("required_by_another", recorded("R-required", 1)),
        ("missing_file", recorded("U-missing-file", 1)),
        (
            "signature",
            typed(
                1,
                "",
                "error: a: signature from \"X\" is unknown trust\nerror: failed to commit transaction (invalid or corrupted package (PGP signature))\n",
            ),
        ),
        (
            "no_network",
            typed(
                1,
                "",
                "error: failed retrieving file 'a.pkg.tar.zst' from mirror.invalid : Could not resolve host: mirror.invalid\n",
            ),
        ),
        (
            "not_found_on_the_mirror",
            typed(
                1,
                "",
                "error: failed retrieving file 'big-1.0-1-any.pkg.tar.zst' from mirror : The requested URL returned error: 404\n",
            ),
        ),
        ("nothing_said", typed(1, "", "")),
    ];
    let seen: Vec<_> = cases
        .iter()
        .map(|(name, output)| {
            let classified = change::classify(output);
            (
                *name,
                format!("{:?}", classified.kind),
                envelope(&classified.error),
            )
        })
        .collect();
    insta::assert_json_snapshot!(seen);
}

fn progress_of(name: &str, total: Option<u64>) -> Vec<Progress> {
    let mut parser = ProgressParser::new(total);
    recorded(name, 0)
        .stdout_text()
        .lines()
        .filter_map(|line| parser.feed(line))
        .collect()
}

#[test]
fn progress_of_an_install() {
    insta::assert_debug_snapshot!(progress_of("S-b", None));
}

#[test]
fn progress_of_a_removal_and_of_files() {
    insta::assert_debug_snapshot!((progress_of("Rs-b", None), progress_of("U-f", None)));
}

#[test]
fn progress_of_an_upgrade_that_downloads() {
    insta::assert_debug_snapshot!(progress_of("Syu", None));
}

#[test]
fn progress_counts_through_terminal_escapes_and_a_planned_total() {
    insta::assert_debug_snapshot!(progress_of("kill9-Syu-many", Some(3)));
    let mut parser = ProgressParser::new(None);
    let step = parser.feed("\u{1b}[?25h(2/5) upgrading many...").unwrap();
    assert_eq!((step.done, step.total), (Some(1), None));
}

#[test]
fn the_watch_hands_steps_to_the_sink_and_asks_for_the_stop() {
    let mut steps = Vec::new();
    let mut sink = |step: Progress| steps.push(step);
    let stop = || true;
    let mut watch = ProgressWatch::new(None, &mut sink, &stop);
    watch.line("installing a...");
    watch.line("some text");
    assert!(watch.cancelled());
    assert_eq!(steps.len(), 1);
}

#[test]
fn checkspace_has_to_be_on_in_options() {
    let on = "[options]\nHoldPkg = pacman\nCheckSpace # comment\n[core]\nInclude = x\n";
    let commented = "[options]\n#CheckSpace\n";
    let wrong_section = "[options]\n[core]\nCheckSpace\n";
    assert!(change::settings_refusal(on).is_none());
    let refusal = change::settings_refusal(commented).unwrap();
    insta::assert_json_snapshot!(envelope(&refusal));
    assert!(change::settings_refusal(wrong_section).is_some());
    assert!(change::settings_refusal("").is_some());
}

/// A host whose `-Q` answers one list, and then the other after the change.
fn host_that_changes(lists: [&'static str; 2], after: Output, status: Output) -> FakeHost {
    let host = FakeHost::new();
    let queries = Rc::new(Cell::new(0));
    host.handle(Box::new(move |_, argv, _| {
        let line = argv.join(" ");
        if line == LIST {
            queries.set(queries.get() + 1);
            return Some(Output::ok(lists[usize::from(queries.get() > 1)]));
        }
        if line == EXPLICIT {
            return Some(Output::ok("a\nb\nc\nbig\n"));
        }
        if line == CHECK {
            return Some(if queries.get() > 1 {
                after.clone()
            } else {
                Output::ok(CLEAN)
            });
        }
        line.starts_with("env LC_ALL=C pacman -S")
            .then(|| status.clone())
    }));
    host
}

#[test]
fn a_failure_that_changed_nothing_says_so() {
    let mut host = host_that_changes(
        ["a 1.0-1\n"; 2],
        Output::ok(CLEAN),
        recorded("S-unknown", 1),
    );
    let error = change::install(&mut host, &["zzzz"], &mut Silent { stop: false })
        .unwrap_err()
        .error;
    assert_eq!(error.id(), "pkg.not_found");

    let mut host = host_that_changes(
        ["a 1.0-1\n"; 2],
        Output::ok(CLEAN),
        recorded("S-file-conflict", 1),
    );
    let error = change::install(&mut host, &["c"], &mut Silent { stop: false })
        .unwrap_err()
        .error;
    assert_eq!(error.details()["changed"], false);
}

#[test]
fn a_failure_that_left_something_behind_says_what() {
    let mut host = host_that_changes(
        ["a 1.0-1\n", "a 1.0-1\nbig 1.0-1\n"],
        Output::ok(CLEAN),
        recorded("full-S-small", 1),
    );
    let error = change::install(&mut host, &["big"], &mut Silent { stop: false })
        .unwrap_err()
        .error;
    insta::assert_json_snapshot!(envelope(&error));

    let damaged = "error: 'big-1.0-1': file list is missing\n";
    let mut host = host_that_changes(
        ["a 1.0-1\n"; 2],
        typed(1, "", damaged),
        recorded("full-S-small", 1),
    );
    let error = change::install(&mut host, &["big"], &mut Silent { stop: false })
        .unwrap_err()
        .error;
    assert_eq!(error.details()["changed"], true);
}

#[test]
fn the_verdict_compares_lists_and_problems() {
    let mut host = FakeHost::new();
    host.reply(LIST, Output::ok("a 1.0-1\nb 1.0-1\n"));
    host.reply(EXPLICIT, Output::ok("a\n"));
    host.reply(CHECK, Output::ok(CLEAN));
    let before = change::observe(&mut host).unwrap();
    assert_eq!(change::verdict(&before, &before), Verdict::NothingChanged);

    host.reply(LIST, Output::ok("a 2.0-1\nc 1.0-1\n"));
    host.reply(EXPLICIT, Output::ok("a\n"));
    let after = change::observe(&mut host).unwrap();
    insta::assert_debug_snapshot!(change::verdict(&before, &after));
}

#[test]
fn a_problem_that_was_there_before_is_not_the_work_of_the_change() {
    let missing = |names: &[&str]| {
        let lines: String = names
            .iter()
            .map(|name| format!("error: missing '{name}' dependency for 'a'\n"))
            .collect();
        typed(1, "", &lines)
    };
    let observed = |problems: Output| {
        let mut host = FakeHost::new();
        host.reply(LIST, Output::ok("a 1.0-1\n"));
        host.reply(EXPLICIT, Output::ok("a\n"));
        host.reply(CHECK, problems);
        change::observe(&mut host).unwrap()
    };
    let before = observed(missing(&["old"]));
    assert_eq!(change::verdict(&before, &before), Verdict::NothingChanged);
    let after = observed(missing(&["old", "new"]));
    let Verdict::Changed { what } = change::verdict(&before, &after) else {
        panic!("a new problem is a change");
    };
    assert!(what.contains("'new'") && !what.contains("'old'"), "{what}");
}

#[test]
fn a_host_that_cannot_start_the_command_is_a_failure_that_changed_nothing() {
    let mut host = FakeHost::new();
    host.reply(LIST, Output::ok(""));
    host.reply(EXPLICIT, Output::ok("a\n"));
    host.reply(CHECK, Output::ok(CLEAN));
    host.fail_on("run: env LC_ALL=C pacman -S");
    let error = change::install(&mut host, &["a"], &mut Silent { stop: false })
        .unwrap_err()
        .error;
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
    let _ = host.follow(&["x"], &mut Silent { stop: false });
}
