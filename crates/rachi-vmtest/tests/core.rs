//! `rachi` on an installed system: what it says of a fresh installation,
//! and a transaction taken back with the root.
//!
//! Needs a test image, QEMU, OVMF and `rachi` built from the working copy
//! (`VMTEST_RACHI`), so the scenarios are ignored by default;
//! `scripts/vmtest-core.sh` runs them. The system is installed once for a
//! run and each scenario starts from the saved state of that installation
//! (`VMTEST_INSTALLED`). `rachi` is no package yet: a scenario puts the
//! binary into the started system itself, as the guest agent is put there.

mod common;

use std::env;
use std::time::{Duration, Instant};

use rachi_vmtest::{Agent, ExecRequest, FirmwareKind};
use serde_json::Value;

use common::{
    Scenario, USER, ask, boot, firmware_flag, installed_machine, on_firmware, power_off,
    required_path, restore_installed, shell,
};

const RACHI: &str = "/usr/local/bin/rachi";
const CONTRACT: &str = "/usr/local/bin/rachi-snap-contract";
const ROOT_DEVICE: &str = "/dev/mapper/rachi-root";
const IMAGES: &str = "/efi/EFI/Linux";
const IMAGE: &str = "rachios.efi";

/// The state a transaction starts from.
const BEFORE: &str = "set -e; printf A > /etc/m4-modified; printf kept > /etc/m4-deleted; sync";
/// What a transaction does: in the root a file is made, one changed, one
/// deleted; two files are written outside the root.
const CHANGES: &str = "set -e; printf B > /etc/m4-modified; printf new > /etc/m4-created; \
    rm /etc/m4-deleted; printf home > /home/rachi/m4-home; printf log > /var/log/m4-log; sync";
/// A rollback builds a kernel image on the way.
const RACHI_LIMIT: Duration = Duration::from_secs(900);

/// What one call of `rachi` gave.
struct Reply {
    command: String,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Reply {
    /// The one JSON object `--json` promises on stdout, data or error.
    fn document(&self) -> Value {
        let parsed: Value = serde_json::from_str(self.stdout.trim()).unwrap_or_else(|cause| {
            panic!(
                "`{}` did not print one JSON document ({cause}): {self}",
                self.command
            )
        });
        assert!(parsed.is_object(), "not an object: {self}");
        parsed
    }

    /// The data of a call that must have succeeded.
    fn data(&self) -> Value {
        assert_eq!(self.code, Some(0), "{self}");
        self.document()
    }

    /// The error id of a call that must have been refused with `code`.
    fn refused(&self, code: i32) -> Value {
        assert_eq!(self.code, Some(code), "{self}");
        self.document()["error"].clone()
    }
}

impl std::fmt::Display for Reply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "`{}` exited with {:?}\nstdout: {}\nstderr: {}",
            self.command,
            self.code,
            self.stdout.trim(),
            self.stderr.trim()
        )
    }
}

/// Runs `rachi` as root, as the guest agent runs everything: a service,
/// without a home directory in its environment.
fn rachi(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let mut argv = vec![RACHI];
    argv.extend(arguments);
    run(agent, &argv)
}

/// Runs `rachi` as the user the installer made.
fn rachi_as_user(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let mut argv = vec!["runuser", "-u", USER, "--", RACHI];
    argv.extend(arguments);
    run(agent, &argv)
}

fn run(agent: &mut Agent, argv: &[&str]) -> Reply {
    let mut request = ExecRequest::new(argv);
    request.timeout = RACHI_LIMIT;
    let output = agent.exec_with(request).expect("the agent runs rachi");
    Reply {
        command: argv.join(" "),
        code: output.exit_code,
        stdout: output.stdout_text(),
        stderr: output.stderr_text(),
    }
}

/// The started system gets `rachi` from the working copy.
fn plant_rachi(agent: &mut Agent) {
    let binary =
        std::fs::read(required_path("VMTEST_RACHI")).expect("the rachi binary is readable");
    agent
        .write_file(RACHI, &binary, 0o755)
        .expect("rachi is put into the installed system");
    ask(agent, &format!("{RACHI} --version"));
}

/// The installed system, started, with `rachi` in it and its start finished.
fn started(name: &str) -> (Scenario, Agent) {
    let mut scenario = installed_machine(name, |_| {}, |_, _| {});
    let agent = ready(&mut scenario);
    (scenario, agent)
}

fn ready(scenario: &mut Scenario) -> Agent {
    let mut agent = boot(scenario);
    plant_rachi(&mut agent);
    let state = ask(
        &mut agent,
        "timeout 240 systemctl is-system-running --wait; true",
    );
    println!("the system is {state}");
    agent
}

fn assert_no_failed_units(agent: &mut Agent) {
    let failed = ask(agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");
}

/// The findings of `rachi doctor`; none may be critical but the named ones.
fn doctor_findings(agent: &mut Agent, expected_critical: &[&str]) -> Vec<String> {
    let reply = rachi(agent, &["doctor", "--json"]);
    assert!(matches!(reply.code, Some(0 | 4)), "{reply}");
    let report = reply.document();
    let findings = report["findings"].as_array().expect("a list of findings");
    for finding in findings {
        let id = finding["id"].as_str().expect("a finding has an id");
        assert!(
            finding["severity"] != "critical" || expected_critical.contains(&id),
            "a critical finding: {finding}"
        );
    }
    println!("doctor: {}", report["findings"]);
    findings
        .iter()
        .map(|finding| finding["id"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// What this boot logged as an error, each message with the lines around
/// it: doctor counts them, and the log of a run must show what it counted.
fn print_boot_errors(agent: &mut Agent) {
    let errors = ask(
        agent,
        "journalctl --boot --priority=err --no-pager -o short-monotonic",
    );
    println!("== errors of this boot\n{errors}");
    let around = ask(
        agent,
        "journalctl --boot --priority=err --no-pager -o cat > /tmp/boot-errors; \
         journalctl --boot --no-pager -o short-monotonic \
             | grep --fixed-strings --context=6 --file=/tmp/boot-errors; true",
    );
    println!("== and what was logged around them\n{around}");
}

fn finish(name: &str, started: Instant, mut scenario: Scenario, agent: Agent) {
    power_off(&mut scenario, agent);
    println!("timing: {name} took {} s", started.elapsed().as_secs());
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn doctor_clean() {
    let began = Instant::now();
    let (scenario, mut agent) = started("core");

    doctor_findings(&mut agent, &[]);
    print_boot_errors(&mut agent);
    let state = rachi(&mut agent, &["state", "--json"]).data();
    println!("state: {state}");
    assert_eq!(state["root"]["subvolume"], "@", "the root is not @");
    assert_eq!(state["root"]["snapshot_boot"], false);
    assert_eq!(state["root"]["reboot_pending"], false);
    assert_eq!(state["install"]["mode"], "disk");
    assert_eq!(state["install"]["encrypted"], true);
    assert_eq!(
        state["units"]["failed"],
        Value::Array(Vec::new()),
        "rachi state names failed units"
    );
    assert_no_failed_units(&mut agent);

    // A normal user is told what could not be looked at, and nothing
    // false about what was not seen.
    let reply = rachi_as_user(&mut agent, &["doctor", "--json"]);
    println!("as {USER}: {reply}");
    assert!(matches!(reply.code, Some(0 | 4)), "{reply}");
    let report = reply.document();
    let findings = report["findings"].as_array().expect("a list of findings");
    for finding in findings {
        assert!(
            finding["severity"] != "critical",
            "a critical finding for a normal user on a fresh system: {finding}"
        );
        let evidence = finding["evidence"].as_str().unwrap_or_default();
        assert!(
            !evidence.contains("internal.error"),
            "a refusal for want of rights is told as a defect: {finding}"
        );
    }
    finish("doctor_clean", began, scenario, agent);
}

/// A kernel image a rollback left on the boot partition, as after a builder
/// that outlived its rollback: doctor names it and removes it, and the
/// image the machine starts is not touched.
#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn doctor_fix_stray_image() {
    let began = Instant::now();
    let (scenario, mut agent) = started("core");
    let sum = format!("sha256sum {IMAGES}/{IMAGE}");
    let image = ask(&mut agent, &sum);
    ask(
        &mut agent,
        &format!("printf stray > {IMAGES}/{IMAGE}.rollback-0123abcd; sync"),
    );

    let stray = "rollback.stray_image";
    let found = doctor_findings(&mut agent, &[stray]);
    assert!(found.iter().any(|id| id == stray), "not found: {found:?}");
    let repaired = rachi(&mut agent, &["doctor", "--fix", "--json"]);
    assert!(matches!(repaired.code, Some(0 | 4)), "{repaired}");
    let fixed = &repaired.document()["fixed"];
    assert_eq!(fixed[0]["id"], stray, "{repaired}");
    assert_eq!(kernel_images(&mut agent), [IMAGE]);
    assert_eq!(ask(&mut agent, &sum), image, "the image was touched");
    let left = doctor_findings(&mut agent, &[]);
    assert!(!left.iter().any(|id| id == stray), "still found: {left:?}");
    finish("doctor_fix_stray_image", began, scenario, agent);
}

/// An opened transaction: its id and the snapshot of the root taken for it.
struct Opened {
    id: String,
    pre: String,
}

fn begin(agent: &mut Agent) -> Opened {
    let begun = rachi(agent, &["tx", "begin", "--who", "agent", "--json"]).data();
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let transaction = &begun["transaction"];
    Opened {
        id: text(&transaction["id"]).expect("an opened transaction has an id"),
        pre: text(&transaction["configs"][0]["pre"])
            .unwrap_or_else(|| panic!("no snapshot of the root in {begun}")),
    }
}

/// Doctor does not take the snapshot a rollback has just gone back to for
/// one that no transaction owns.
fn assert_not_called_an_orphan(agent: &mut Agent, snapshot: &str) {
    let report = rachi(agent, &["doctor", "--json"]).document();
    let findings = report["findings"].as_array().expect("a list of findings");
    for finding in findings {
        let evidence = finding["evidence"].as_str().unwrap_or_default();
        let named = evidence
            .split(|character: char| !(character.is_ascii_alphanumeric() || character == '/'))
            .any(|word| word == snapshot);
        assert!(
            finding["id"] != "tx.orphan_snapshot" || !named,
            "{snapshot} was just rolled back to and is called an orphan: {finding}"
        );
    }
}

/// The state `rachi tx list` gives a transaction.
fn transaction_state(agent: &mut Agent, id: &str) -> String {
    let listing = rachi(agent, &["tx", "list", "--json"]).data();
    let transactions = listing["transactions"].as_array().expect("a list");
    let record = transactions
        .iter()
        .find(|record| record["id"] == id)
        .unwrap_or_else(|| panic!("no transaction {id} in {listing}"));
    record["state"].as_str().expect("a state").to_owned()
}

/// The name the running root has on the disk: `/@` on a settled system.
fn running_root(agent: &mut Agent) -> String {
    ask(agent, "findmnt -no FSROOT /")
}

/// The subvolumes at the top level of the disk.
fn top_level(agent: &mut Agent) -> Vec<String> {
    let listed = ask(agent, "btrfs subvolume list /");
    listed
        .lines()
        .filter(|line| line.contains(" top level 5 "))
        .filter_map(|line| line.rsplit_once(" path "))
        .map(|(_, path)| path.to_owned())
        .collect()
}

fn backups(agent: &mut Agent) -> Vec<String> {
    let mut found = top_level(agent);
    found.retain(|name| name.starts_with("@backup-"));
    found
}

fn kernel_images(agent: &mut Agent) -> Vec<String> {
    let listed = ask(agent, &format!("ls {IMAGES}"));
    listed.lines().map(str::to_owned).collect()
}

/// Nothing of a rollback is left half-way: no second root, no second
/// image, nothing mounted for it.
fn assert_nothing_half_way(agent: &mut Agent) {
    let top = top_level(agent);
    assert!(top.iter().any(|name| name == "@"), "no @ among {top:?}");
    assert!(!top.iter().any(|name| name == "@.next"), "@.next is left");
    assert_eq!(kernel_images(agent), [IMAGE], "a second image is left");
    let mounted = ask(agent, "findmnt -rn -o TARGET | grep '^/run/rachi'; true");
    assert!(mounted.is_empty(), "left mounted:\n{mounted}");
}

/// The root shows what was there before the transaction; what the
/// transaction wrote outside the root stays.
fn assert_old_content(agent: &mut Agent) {
    assert_eq!(ask(agent, "cat /etc/m4-modified"), "A");
    assert_eq!(ask(agent, "cat /etc/m4-deleted"), "kept");
    ask(agent, "test ! -e /etc/m4-created");
    assert_eq!(ask(agent, "cat /home/rachi/m4-home"), "home");
    assert_eq!(ask(agent, "cat /var/log/m4-log"), "log");
}

/// The replaced root kept what the transaction did.
fn assert_backup_holds_the_changes(agent: &mut Agent, backup: &str) {
    let kept = ask(
        agent,
        &format!(
            "set -e; mkdir -p /run/m4-top; mount -o subvolid=5,ro {ROOT_DEVICE} /run/m4-top; \
             cat /run/m4-top/{backup}/etc/m4-modified /run/m4-top/{backup}/etc/m4-created; \
             test ! -e /run/m4-top/{backup}/etc/m4-deleted; umount /run/m4-top"
        ),
    );
    assert_eq!(kept, "Bnew", "the backup {backup} is not the replaced root");
}

/// A transaction that is kept leaves a pair of snapshots.
fn assert_commit_leaves_a_pair(agent: &mut Agent) -> Opened {
    let opened = begin(agent);
    let id = &opened.id;
    ask(agent, "printf C > /etc/m4-modified");
    let kept = rachi(agent, &["tx", "commit", "--json"]).data();
    assert_eq!(kept["id"], id.as_str());
    let pair = &kept["snapshots"][0];
    assert_eq!(pair["config"], "root", "{kept}");
    let number = |side: &str| {
        let name = pair[side].as_str().unwrap_or_default();
        name.strip_prefix("root/")
            .unwrap_or_else(|| panic!("no {side} snapshot of the root in {kept}"))
            .to_owned()
    };
    let listed = ask(
        agent,
        "snapper --no-dbus --csvout -c root list --columns number,type,pre-number",
    );
    let line = format!("{},post,{}", number("post"), number("pre"));
    assert!(
        listed.lines().any(|given| given == line),
        "no pair {line} in\n{listed}"
    );
    assert_eq!(transaction_state(agent, id), "committed");
    opened
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn tx_rollback_root() {
    let began = Instant::now();
    let (mut scenario, mut agent) = started("core");
    ask(&mut agent, BEFORE);
    let Opened { id, pre } = begin(&mut agent);
    ask(&mut agent, CHANGES);

    let taken = rachi(&mut agent, &["tx", "rollback", "--json"]).data();
    assert_eq!(taken["id"], id.as_str());
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    // Until the reboot the system runs on the root that was replaced.
    let refused = rachi(&mut agent, &["tx", "begin", "--json"]).refused(1);
    assert_eq!(refused["id"], "system.reboot_pending", "{refused}");
    assert_eq!(transaction_state(&mut agent, &id), "rolled_back");
    assert_not_called_an_orphan(&mut agent, &pre);

    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(running_root(&mut agent), "/@");
    assert_old_content(&mut agent);
    assert_nothing_half_way(&mut agent);
    let kept = backups(&mut agent);
    assert_eq!(kept.len(), 1, "one replaced root is kept: {kept:?}");
    assert_backup_holds_the_changes(&mut agent, &kept[0]);
    assert_eq!(transaction_state(&mut agent, &id), "rolled_back");
    assert_no_failed_units(&mut agent);
    let findings = doctor_findings(&mut agent, &[]);
    assert!(
        findings.iter().any(|finding| finding == "rollback.done"),
        "doctor does not tell of the rollback: {findings:?}"
    );

    // A transaction that was kept is taken back by its id, and is told
    // as taken back from then on.
    let closed = assert_commit_leaves_a_pair(&mut agent);
    ask(&mut agent, "printf D > /etc/m4-modified; sync");
    let taken = rachi(&mut agent, &["tx", "rollback", &closed.id, "--json"]).data();
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    assert_eq!(transaction_state(&mut agent, &closed.id), "rolled_back");
    assert_not_called_an_orphan(&mut agent, &closed.pre);

    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(running_root(&mut agent), "/@");
    assert_old_content(&mut agent);
    assert_nothing_half_way(&mut agent);
    assert_eq!(backups(&mut agent).len(), 2, "both replaced roots are kept");
    for taken_back in [&id, &closed.id] {
        assert_eq!(transaction_state(&mut agent, taken_back), "rolled_back");
    }
    assert_no_failed_units(&mut agent);
    doctor_findings(&mut agent, &[]);
    finish("tx_rollback_root", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn fs_contract_btrfs() {
    let began = Instant::now();
    let (scenario, mut agent) = started("core");
    let binary = std::fs::read(required_path("VMTEST_CONTRACT"))
        .expect("the contract test binary is readable");
    agent
        .write_file(CONTRACT, &binary, 0o755)
        .expect("the contract tests are put into the installed system");
    let snapshots = "snapper --no-dbus -c root list";
    let before = ask(&mut agent, snapshots);

    let (code, printed) = shell(
        &mut agent,
        &format!("RACHI_SNAP_CONTRACT_REAL=1 {CONTRACT} --ignored --nocapture"),
        Duration::from_secs(900),
    );
    println!("{printed}");
    assert_eq!(code, Some(0), "the contract does not hold on real btrfs");
    assert!(
        printed.contains("test result: ok. 1 passed"),
        "the real run was not the one test that ran"
    );
    assert_eq!(
        ask(&mut agent, snapshots),
        before,
        "the contract tests left snapshots behind"
    );
    ask(&mut agent, "test ! -e /var/lib/rachi-contract");
    finish("fs_contract_btrfs", began, scenario, agent);
}

/// Where the power is cut during a rollback: after the named step is done
/// and before the next one starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CutPoint {
    /// The copy of the snapshot is there, without its record.
    CopyMade,
    /// The copy has its record and its kernel image is built beside the
    /// one that starts.
    ImageBuilt,
    /// The copy and the root have changed names: the point of no return.
    Exchanged,
    /// The new image has the name the firmware starts; the replaced root
    /// has not got its backup name yet.
    ImageRenamed,
}

const CUT_DIRECTORY: &str = "/tmp/m4-cut";

/// Stands in the way of one command `rachi` runs: the real one is run, and
/// if it was the awaited call, what it did is brought to the disk and the
/// command never returns. `rachi` waits for it, stopped between two steps.
const STAND_IN: &str = r#"#!/bin/sh
/usr/bin/@command@ "$@" || exit $?
case "$*" in
@call@) sync; : > /tmp/m4-cut/reached; exec sleep infinity ;;
esac
"#;

/// Watches for a state that no command of `rachi` marks, with what the
/// shell has built in: starting a process for each look is slower than the
/// steps that follow. Stops `rachi` the moment the state is seen.
const WATCHER: &str = r#"#!/bin/bash
pid=
until [[ -n $pid ]]; do { read -r pid < /tmp/m4-cut/pid; } 2>/dev/null; done
seen() {
    @seen@
}
until seen; do :; done
kill -STOP "$pid"
: > /tmp/m4-cut/reached
"#;

/// The running root is called `@.next`: the names were exchanged.
const SEEN_EXCHANGED: &str = r#"while read -r _ _ _ root target _; do
        [[ $target == / && $root == /@.next ]] && return 0
    done < /proc/self/mountinfo
    return 1"#;

/// The second image was there and is gone: it was given the first one's name.
const SEEN_IMAGE_RENAMED: &str = r#"set -- /efi/EFI/Linux/*.rollback-*
    if [[ -e $1 ]]; then built=1; return 1; fi
    [[ -n $built ]]"#;

impl CutPoint {
    const ALL: [CutPoint; 4] = [
        CutPoint::CopyMade,
        CutPoint::ImageBuilt,
        CutPoint::Exchanged,
        CutPoint::ImageRenamed,
    ];

    /// The file that stops the rollback at this point, and its content.
    fn trap(self) -> (&'static str, String) {
        let stand_in = |command: &str, call: &str| {
            STAND_IN
                .replace("@command@", command)
                .replace("@call@", call)
        };
        match self {
            CutPoint::CopyMade => ("bin/btrfs", stand_in("btrfs", "\"subvolume snapshot \"*")),
            CutPoint::ImageBuilt => ("bin/chroot", stand_in("chroot", "*\" mkinitcpio \"*")),
            CutPoint::Exchanged => ("watch", WATCHER.replace("@seen@", SEEN_EXCHANGED)),
            CutPoint::ImageRenamed => ("watch", WATCHER.replace("@seen@", SEEN_IMAGE_RENAMED)),
        }
    }

    fn exchanged(self) -> bool {
        matches!(self, CutPoint::Exchanged | CutPoint::ImageRenamed)
    }

    /// What the disk must show when the rollback stands at this point: the
    /// name of the running root, whether the copy is beside it, whether a
    /// second image is there.
    fn picture(self) -> (&'static str, bool, bool) {
        match self {
            CutPoint::CopyMade => ("/@", true, false),
            CutPoint::ImageBuilt => ("/@", true, true),
            CutPoint::Exchanged => ("/@.next", true, true),
            CutPoint::ImageRenamed => ("/@.next", true, false),
        }
    }
}

/// Starts `rachi tx rollback` with the trap of `point` set and returns
/// once the rollback stands there.
fn roll_back_up_to(agent: &mut Agent, point: CutPoint) {
    let (file, content) = point.trap();
    ask(agent, &format!("mkdir -p {CUT_DIRECTORY}/bin"));
    agent
        .write_file(
            &format!("{CUT_DIRECTORY}/{file}"),
            content.as_bytes(),
            0o755,
        )
        .expect("the trap is set");
    ask(
        agent,
        &format!(
            "cd {CUT_DIRECTORY}; \
             setsid sh -c 'echo $$ > pid; export PATH={CUT_DIRECTORY}/bin:$PATH; \
                 exec {RACHI} tx rollback --json > out 2>&1' > /dev/null 2>&1 < /dev/null & \
             if [ -e watch ]; then setsid ./watch > /dev/null 2>&1 < /dev/null & fi; \
             until [ -s pid ]; do sleep 0.1; done"
        ),
    );
    let waiting = Instant::now();
    loop {
        let state = ask(
            agent,
            &format!(
                "cd {CUT_DIRECTORY}; if [ -e reached ]; then echo reached; \
                 elif kill -0 \"$(cat pid)\" 2>/dev/null; then echo running; \
                 else echo gone; cat out; fi"
            ),
        );
        if state == "reached" {
            break;
        }
        assert!(
            state == "running",
            "the rollback ended before {point:?}: {state}"
        );
        assert!(
            waiting.elapsed() < RACHI_LIMIT,
            "the rollback did not come to {point:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One power cut: a transaction, its rollback up to `point`, the plug
/// pulled, and what the system makes of it after the next start.
fn cut_power_at(scenario: &mut Scenario, point: CutPoint) {
    let began = Instant::now();
    let mut agent = ready(scenario);
    ask(&mut agent, BEFORE);
    let id = begin(&mut agent).id;
    ask(&mut agent, CHANGES);

    roll_back_up_to(&mut agent, point);
    if point.exchanged() {
        // The signal may have stopped `rachi` before its own sync of the
        // step: then a cut would find the disk one step back, by chance.
        ask(&mut agent, "sync");
    }
    let top = top_level(&mut agent);
    let images = kernel_images(&mut agent);
    let seen = (
        running_root(&mut agent),
        top.iter().any(|name| name == "@.next"),
        images.len() > 1,
    );
    println!(
        "{point:?}: the root is {}, top level {top:?}, images {images:?}",
        seen.0
    );
    let (root, copy, second_image) = point.picture();
    assert_eq!(
        (seen.0.as_str(), seen.1, seen.2),
        (root, copy, second_image),
        "the rollback was not stopped at {point:?}"
    );
    drop(agent);
    scenario.vm.cut_power().expect("the power is cut");

    let mut agent = ready(scenario);
    assert_eq!(
        running_root(&mut agent),
        "/@",
        "the system did not start from @"
    );
    assert_no_failed_units(&mut agent);
    let interrupted = ["rollback.interrupted", "tx.open_stale"];
    let found = doctor_findings(&mut agent, &interrupted);
    println!("{point:?}: after the cut doctor finds {found:?}");
    let repaired = rachi(&mut agent, &["doctor", "--fix", "--json"]);
    assert!(matches!(repaired.code, Some(0 | 4)), "{repaired}");
    println!("{point:?}: doctor --fix: {}", repaired.document());
    assert_nothing_half_way(&mut agent);
    println!(
        "{point:?}: top level after the repair {:?}",
        top_level(&mut agent)
    );

    if point.exchanged() {
        // Wholly the new root: the rollback was completed.
        doctor_findings(&mut agent, &[]);
        assert_old_content(&mut agent);
        let kept = backups(&mut agent);
        assert_eq!(kept.len(), 1, "one replaced root is kept: {kept:?}");
        assert_backup_holds_the_changes(&mut agent, &kept[0]);
        assert_eq!(transaction_state(&mut agent, &id), "rolled_back");
        assert_commit_leaves_a_pair(&mut agent);
    } else {
        // Wholly the old root: the transaction is still open, with its
        // changes, and taking it back again works as the first time would.
        doctor_findings(&mut agent, &["tx.open_stale"]);
        assert_eq!(
            ask(&mut agent, "cat /etc/m4-modified /etc/m4-created"),
            "Bnew"
        );
        assert_eq!(transaction_state(&mut agent, &id), "open");
        let taken = rachi(&mut agent, &["tx", "rollback", "--json"]).data();
        assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    }
    let mut agent = agent;
    agent
        .poweroff()
        .expect("the system acknowledges the power-off");
    scenario
        .vm
        .wait_off(Duration::from_secs(90))
        .expect("the system powers off");
    println!(
        "timing: power cut at {point:?} took {} s",
        began.elapsed().as_secs()
    );
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn tx_rollback_power_cut() {
    let began = Instant::now();
    let mut scenario = installed_machine("core", |_| {}, |_, _| {});
    // VMTEST_CUT_POINTS=Exchanged,ImageRenamed runs some of the points.
    let chosen = env::var("VMTEST_CUT_POINTS").ok();
    for point in CutPoint::ALL {
        let name = format!("{point:?}");
        if chosen
            .as_deref()
            .is_some_and(|names| !names.split(',').any(|given| given == name))
        {
            continue;
        }
        restore_installed(&mut scenario);
        cut_power_at(&mut scenario, point);
    }
    println!(
        "timing: tx_rollback_power_cut took {} s",
        began.elapsed().as_secs()
    );
}

/// What a refused rollback must leave as it was: the subvolumes, the
/// kernel images byte for byte, the snapshots.
fn disk_picture(agent: &mut Agent) -> String {
    ask(
        agent,
        &format!(
            "btrfs subvolume list / | awk '{{ print $2, $NF }}'; sha256sum {IMAGES}/*; \
             snapper --no-dbus --csvout -c root list --columns number,type,pre-number; \
             findmnt -rn -o TARGET | grep '^/run/rachi'; ls /run/rachi; true"
        ),
    )
}

/// The rollback on a machine whose firmware starts signed images only: the
/// image of the new root is signed with the machine's key before the roots
/// change names, and a snapshot that does not hold that key is refused.
/// What does not hold is collected and told at the end, so that one run
/// shows everything.
#[test]
#[ignore = "needs a test image, QEMU, a Secure Boot build of OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn tx_rollback_secure_boot() {
    let began = Instant::now();
    // The empty variable store of a Secure Boot build means Setup Mode: the
    // installer enrols the machine's keys.
    let mut scenario = installed_machine(
        "core-secureboot",
        |spec| on_firmware(spec, FirmwareKind::UefiSecureBoot),
        |live, report| {
            let step = report
                .lines()
                .find(|line| line.split_whitespace().nth(1) == Some("secureboot"))
                .expect("a line for step secureboot");
            assert!(
                step.starts_with("done"),
                "Secure Boot was not set up: {step}"
            );
            assert_eq!(firmware_flag(live, "SetupMode"), "0");
        },
    );
    let mut agent = ready(&mut scenario);
    assert_eq!(firmware_flag(&mut agent, "SecureBoot"), "1");
    let mut wrong: Vec<String> = Vec::new();

    ask(&mut agent, BEFORE);
    let id = begin(&mut agent).id;
    ask(&mut agent, CHANGES);
    let reply = rachi(&mut agent, &["tx", "rollback", "--json"]);
    println!("{reply}");
    let signatures = "sbctl verify 2>&1; true";
    println!(
        "== before the reboot\n{}\n{}",
        ask(&mut agent, &format!("ls -l {IMAGES}")),
        ask(&mut agent, signatures)
    );
    let taken = reply.data();
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    assert_eq!(kernel_images(&mut agent), [IMAGE]);

    // The firmware starts the image the rollback built, or there is no prompt.
    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(firmware_flag(&mut agent, "SecureBoot"), "1");
    assert_eq!(running_root(&mut agent), "/@");
    assert_old_content(&mut agent);
    assert_nothing_half_way(&mut agent);
    assert_eq!(transaction_state(&mut agent, &id), "rolled_back");
    println!("== after the reboot\n{}", ask(&mut agent, signatures));
    // The image still carries the signed measurements a disk key is bound to.
    let sections = ask(&mut agent, &format!("objdump -h {IMAGES}/{IMAGE}"));
    for section in [".pcrsig", ".pcrpkey", ".cmdline"] {
        if !sections.contains(section) {
            wrong.push(format!("no {section} in the image the rollback built"));
        }
    }
    let known = ask(&mut agent, "sbctl list-files");
    if !known.contains(&format!("{IMAGES}/{IMAGE}")) {
        wrong.push(format!("the image is not in the signing list:\n{known}"));
    }
    if known.contains(".rollback-") {
        wrong.push(format!(
            "the side image stayed in the signing list:\n{known}"
        ));
    }
    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    if !failed.is_empty() {
        wrong.push(format!("failed units:\n{failed}"));
    }
    doctor_findings(&mut agent, &[]);

    // A snapshot taken while the signing keys were away does not hold them.
    let signing_directory = "var/lib/sbctl/keys";
    ask(
        &mut agent,
        &format!("mv /{signing_directory} /{signing_directory}.aside"),
    );
    let keyless = begin(&mut agent).id;
    ask(
        &mut agent,
        &format!("mv /{signing_directory}.aside /{signing_directory}"),
    );
    rachi(&mut agent, &["tx", "commit", "--json"]).data();
    let before = disk_picture(&mut agent);
    let reply = rachi(&mut agent, &["tx", "rollback", &keyless, "--json"]);
    println!("{reply}");
    let refused = reply.refused(1);
    assert_eq!(refused["id"], "rollback.refused", "{refused}");
    assert_eq!(refused["details"]["reason"], "secure_boot", "{refused}");
    assert_eq!(
        disk_picture(&mut agent),
        before,
        "a refused rollback changed something"
    );
    // Nothing is pending either: the system goes on changing.
    let state = rachi(&mut agent, &["state", "--json"]).data();
    assert_eq!(state["root"]["reboot_pending"], false);
    assert_commit_leaves_a_pair(&mut agent);

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    finish("tx_rollback_secure_boot", began, scenario, agent);
}
