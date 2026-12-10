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

use std::time::{Duration, Instant};

use rachi_vmtest::{Agent, ExecRequest};
use serde_json::Value;

use common::{Scenario, ask, boot, installed_machine, power_off, required_path, shell};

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

/// Runs `rachi` as root with a home directory, as `sudo rachi` has one;
/// the guest agent is a service and has none.
fn rachi(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let mut argv = vec![RACHI];
    argv.extend(arguments);
    let mut request = ExecRequest::new(&argv);
    request.env.push(("HOME".to_owned(), "/root".to_owned()));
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
    finish("doctor_clean", began, scenario, agent);
}

fn begin(agent: &mut Agent) -> String {
    let begun = rachi(agent, &["tx", "begin", "--who", "agent", "--json"]).data();
    begun["transaction"]["id"]
        .as_str()
        .expect("an opened transaction has an id")
        .to_owned()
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
fn assert_commit_leaves_a_pair(agent: &mut Agent) {
    let id = begin(agent);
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
    assert_eq!(transaction_state(agent, &id), "committed");
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn tx_rollback_root() {
    let began = Instant::now();
    let (mut scenario, mut agent) = started("core");
    ask(&mut agent, BEFORE);
    let id = begin(&mut agent);
    ask(&mut agent, CHANGES);

    let taken = rachi(&mut agent, &["tx", "rollback", "--json"]).data();
    assert_eq!(taken["id"], id.as_str());
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    // Until the reboot the system runs on the root that was replaced.
    let refused = rachi(&mut agent, &["tx", "begin", "--json"]).refused(1);
    assert_eq!(refused["id"], "system.reboot_pending", "{refused}");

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

    assert_commit_leaves_a_pair(&mut agent);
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
