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
    Scenario, USER, ask, boot, firmware, firmware_flag, installed_machine, on_firmware, power_off,
    required_path, restore_installed, shell,
};

const RACHI: &str = "/usr/local/bin/rachi";
const CONTRACT: &str = "/usr/local/bin/rachi-snap-contract";
const ROOT_DEVICE: &str = "/dev/mapper/rachi-root";
const IMAGES: &str = "/efi/EFI/Linux";
const IMAGE: &str = "rachios.efi";
/// A machine that starts through BIOS: where its boot partition is mounted
/// and what lies there, by the names on it.
const BOOT: &str = "/boot";
const MENU: &str = "limine/limine.conf";
const SPARE_MENU: &str = "limine.conf";
const KERNEL: &str = "vmlinuz-linux";
const INITRAMFS: &str = "initramfs-linux.img";
/// The infix of every file a rollback puts beside the one it replaces.
const SIDE: &str = ".rollback-";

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

/// The installation the scenarios share: one for each firmware, so that a
/// kept machine of one is never taken for the other's.
fn machine_name() -> &'static str {
    if on_bios() { "core-bios" } else { "core" }
}

/// Whether the run is on a machine that starts through BIOS: the kernel
/// and the initramfs are then two files the boot loader's menu names.
fn on_bios() -> bool {
    firmware() == FirmwareKind::Bios
}

/// The installed system, started, with `rachi` in it and its start finished.
fn started() -> (Scenario, Agent) {
    let mut scenario = installed_machine(machine_name(), |_| {}, |_, _| {});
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
    let (scenario, mut agent) = started();

    doctor_findings(&mut agent, &[]);
    print_boot_errors(&mut agent);
    if on_bios() {
        let partition = ask(
            &mut agent,
            &format!(
                "cd {BOOT} && ls -la . limine && df -B1 --output=size,used,avail . && \
                 cat /usr/lib/modules/*/pkgbase && ls /usr/lib/modules"
            ),
        );
        println!("== the boot partition\n{partition}");
        assert_boot_settled(&mut agent);
    }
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
    let (scenario, mut agent) = started();
    let (sum, started_file) = if on_bios() {
        (
            format!("cd {BOOT} && sha256sum {KERNEL} {INITRAMFS} {MENU} {SPARE_MENU}"),
            format!("{BOOT}/{KERNEL}"),
        )
    } else {
        (
            format!("sha256sum {IMAGES}/{IMAGE}"),
            format!("{IMAGES}/{IMAGE}"),
        )
    };
    let image = ask(&mut agent, &sum);
    ask(
        &mut agent,
        &format!("printf stray > {started_file}{SIDE}0123abcd; sync"),
    );

    let stray = "rollback.stray_image";
    let found = doctor_findings(&mut agent, &[stray]);
    assert!(found.iter().any(|id| id == stray), "not found: {found:?}");
    let repaired = rachi(&mut agent, &["doctor", "--fix", "--json"]);
    assert!(matches!(repaired.code, Some(0 | 4)), "{repaired}");
    let fixed = &repaired.document()["fixed"];
    assert_eq!(fixed[0]["id"], stray, "{repaired}");
    assert_boot_settled(&mut agent);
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

/// The files on the boot partition of a BIOS machine that a settled system
/// does not have: what a rollback puts beside the usual files, and the
/// temporary file of a write that never got its name.
fn pair_side_files(agent: &mut Agent) -> Vec<String> {
    let listed = ask(
        agent,
        &format!("cd {BOOT} && find . -type f \\( -name '*{SIDE}*' -o -name '.*.tmp.*' \\) | sort"),
    );
    listed.lines().map(str::to_owned).collect()
}

/// What an option of the boot loader's menu is set to.
fn menu_option<'menu>(menu: &'menu str, option: &str) -> &'menu str {
    menu.lines()
        .find_map(|line| line.trim().strip_prefix(option)?.strip_prefix(':'))
        .unwrap_or_else(|| panic!("no {option} in the menu:\n{menu}"))
        .trim()
}

/// The boot partition holds what the running root is started with and
/// nothing else of a rollback. On UEFI that is the one image. On BIOS: no
/// side file, the menu and its spare copy are the same text and name the
/// usual kernel and initramfs without a checksum, the command line of the
/// menu is the one the system was started with, and the kernel on the
/// partition is the one whose modules the root holds.
fn assert_boot_settled(agent: &mut Agent) {
    let running = ask(agent, "uname -r");
    assert_boot_settled_on(agent, &running);
}

/// The same when the next start is of the kernel `release` and another one
/// may run: a rollback settled after a cut is complete on the disk while
/// the machine still runs the kernel the cut started.
fn assert_boot_settled_on(agent: &mut Agent, release: &str) {
    if !on_bios() {
        assert_eq!(kernel_images(agent), [IMAGE], "a second image is left");
        return;
    }
    let side = pair_side_files(agent);
    let listing = ask(agent, &format!("ls -la {BOOT} {BOOT}/limine"));
    assert!(
        side.is_empty(),
        "left on the boot partition: {side:?}\n{listing}"
    );
    ask(agent, &format!("cd {BOOT} && cmp {MENU} {SPARE_MENU}"));
    let menu = ask(agent, &format!("cat {BOOT}/{MENU}"));
    assert_eq!(menu_option(&menu, "path"), format!("boot():/{KERNEL}"));
    assert_eq!(
        menu_option(&menu, "module_path"),
        format!("boot():/{INITRAMFS}")
    );
    assert_eq!(
        ask(agent, "cat /proc/cmdline"),
        menu_option(&menu, "cmdline")
    );
    ask(
        agent,
        &format!(
            "cmp {BOOT}/{KERNEL} /usr/lib/modules/{release}/vmlinuz && test -s {BOOT}/{INITRAMFS}"
        ),
    );
}

/// A file of the root that the builder puts into every initramfs.
const INITRAMFS_MARK: &str = "etc/modprobe.d/m4-mark.conf";
/// Writes [`INITRAMFS_MARK`] and builds the initramfs with it.
const MARK_INITRAMFS: &str = "set -e; printf '# m4\\n' > /etc/modprobe.d/m4-mark.conf; \
    mkinitcpio -P 2>&1 | tail -n 3; sync";

/// Whether the initramfs on the boot partition holds [`INITRAMFS_MARK`].
fn initramfs_is_marked(agent: &mut Agent) -> bool {
    let listed = ask(agent, &format!("lsinitcpio {BOOT}/{INITRAMFS}"));
    assert!(listed.lines().count() > 20, "not an initramfs:\n{listed}");
    listed.lines().any(|line| line == INITRAMFS_MARK)
}

/// Nothing of a rollback is left half-way: no second root, no second
/// image, nothing mounted for it.
fn assert_nothing_half_way(agent: &mut Agent) {
    let running = ask(agent, "uname -r");
    assert_nothing_half_way_on(agent, &running);
}

/// The same when the next start is of the kernel `release`.
fn assert_nothing_half_way_on(agent: &mut Agent, release: &str) {
    let top = top_level(agent);
    assert!(top.iter().any(|name| name == "@"), "no @ among {top:?}");
    assert!(!top.iter().any(|name| name == "@.next"), "@.next is left");
    assert_boot_settled_on(agent, release);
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
    let (mut scenario, mut agent) = started();
    ask(&mut agent, BEFORE);
    let Opened { id, pre } = begin(&mut agent);
    ask(&mut agent, CHANGES);
    if on_bios() {
        // The transaction leaves its mark in the initramfs, as an update
        // of a package would: the usual pair is the changed root's.
        let (code, printed) = shell(&mut agent, MARK_INITRAMFS, RACHI_LIMIT);
        assert_eq!(code, Some(0), "the initramfs was not built:\n{printed}");
        assert!(initramfs_is_marked(&mut agent), "no mark in the initramfs");
    }

    let taken = rachi(&mut agent, &["tx", "rollback", "--json"]).data();
    assert_eq!(taken["id"], id.as_str());
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    if on_bios() {
        // The pair of the new root has the usual names before the restart,
        // and its initramfs is the one the rollback built from the snapshot.
        assert_boot_settled(&mut agent);
        assert!(!initramfs_is_marked(&mut agent), "the old initramfs stayed");
    }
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
    if on_bios() {
        assert!(
            !initramfs_is_marked(&mut agent),
            "the old initramfs started"
        );
        ask(&mut agent, &format!("test ! -e /{INITRAMFS_MARK}"));
    }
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

const OTHER_KERNEL: &str = "/var/tmp/other-linux.pkg.tar.zst";

/// The modules directories of the root, by kernel version.
fn kernels_with_modules(agent: &mut Agent) -> Vec<String> {
    let listed = ask(agent, "ls /usr/lib/modules");
    listed.lines().map(str::to_owned).collect()
}

/// Installs the package `VMTEST_OTHER_KERNEL` names, as an update of the
/// kernel: the package manager's hook writes the pair on the boot partition.
fn install_other_kernel(agent: &mut Agent) {
    let package =
        std::fs::read(required_path("VMTEST_OTHER_KERNEL")).expect("the package is readable");
    agent
        .write_file(OTHER_KERNEL, &package, 0o644)
        .expect("the other kernel is put into the installed system");
    let (code, printed) = shell(
        agent,
        &format!("pacman -U --noconfirm {OTHER_KERNEL} 2>&1 | tail -n 12; sync"),
        RACHI_LIMIT,
    );
    println!("{printed}");
    assert_eq!(code, Some(0), "the other kernel was not installed");
}

/// What the root holds of a rollback's bridge once the new root runs its
/// own kernel: the modules of the replaced kernel, told by doctor as
/// `rollback.spare_modules` and removed by `doctor --fix`.
fn assert_doctor_removes_the_bridge(agent: &mut Agent, own: &str, bridge: &str) {
    let carried = kernels_with_modules(agent);
    println!("modules after the rollback: {carried:?}");
    assert!(carried.iter().any(|version| version == own), "{carried:?}");
    assert!(
        carried.iter().any(|version| version == bridge),
        "{carried:?}"
    );
    let found = doctor_findings(agent, &[]);
    assert!(
        found.iter().any(|id| id == "rollback.spare_modules"),
        "{found:?}"
    );
    let repaired = rachi(agent, &["doctor", "--fix", "--json"]);
    assert_eq!(repaired.code, Some(0), "{repaired}");
    println!("doctor --fix: {}", repaired.document());
    assert_eq!(kernels_with_modules(agent), [own]);
    let found = doctor_findings(agent, &[]);
    assert!(
        !found.iter().any(|id| id == "rollback.spare_modules"),
        "{found:?}"
    );
}

/// What a rollback depends on of the kernel that runs once its modules
/// directory is gone from the root: printed for the log of the run.
fn print_what_the_running_kernel_still_has(agent: &mut Agent) {
    let facts = ask(
        agent,
        "echo \"runs $(uname -r), modules of: $(ls /usr/lib/modules | tr '\\n' ' ')\"; \
         findmnt -rn -o TARGET,FSTYPE,OPTIONS /boot /efi 2>/dev/null; \
         echo \"loaded: $(lsmod | grep -cv '^Module') modules, vfat: $(lsmod | grep -c '^vfat')\"; \
         grep -c vfat /proc/filesystems; \
         modprobe -n loop 2>&1 | head -n 1; true",
    );
    println!("== before the rollback\n{facts}");
}

/// A rollback across a change of the kernel. `VMTEST_OTHER_KERNEL` is a
/// package `linux` of another version than the image's.
///
/// First the case a rollback is for: a transaction installs the other
/// kernel and is taken back at once, with no restart between. The kernel
/// that runs has no modules in the root any more and is not the one on
/// the boot partition; the rollback works all the same, and the restart
/// brings the snapshot's kernel with its own modules. The modules of the
/// other kernel were carried over for one start; doctor names them and
/// `doctor --fix` removes them.
///
/// Then the same with a restart between: the transaction is committed,
/// the system restarts with the other kernel, and the transaction is
/// taken back by its id.
#[test]
#[ignore = "needs a test image, QEMU, rachi and a second kernel package: VMTEST_OTHER_KERNEL"]
fn tx_rollback_other_kernel() {
    if env::var_os("VMTEST_OTHER_KERNEL").is_none() {
        println!("left out: VMTEST_OTHER_KERNEL names no second kernel package");
        return;
    }
    let began = Instant::now();
    let (mut scenario, mut agent) = started();
    let first = ask(&mut agent, "uname -r");
    assert_eq!(kernels_with_modules(&mut agent), [first.as_str()]);

    ask(&mut agent, BEFORE);
    begin(&mut agent);
    ask(&mut agent, CHANGES);
    install_other_kernel(&mut agent);
    let installed = kernels_with_modules(&mut agent);
    println!("modules after the update: {installed:?}");
    let [second] = installed.as_slice() else {
        panic!("the package manager kept {first}: {installed:?}");
    };
    let second = second.clone();
    assert_ne!(second, first);
    print_what_the_running_kernel_still_has(&mut agent);

    let reply = rachi(&mut agent, &["tx", "rollback", "--json"]);
    println!("{reply}");
    let taken = reply.data();
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    if on_bios() {
        assert_eq!(pair_side_files(&mut agent), Vec::<String>::new());
        ask(&mut agent, &format!("cd {BOOT} && cmp {MENU} {SPARE_MENU}"));
    }

    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(
        ask(&mut agent, "uname -r"),
        first,
        "not the snapshot's kernel"
    );
    assert_eq!(running_root(&mut agent), "/@");
    assert_old_content(&mut agent);
    assert_nothing_half_way(&mut agent);
    assert_boot_settled(&mut agent);
    ask(
        &mut agent,
        "modprobe -v zram && lsmod | grep -q '^zram' && modprobe -r zram",
    );
    assert_no_failed_units(&mut agent);
    assert_doctor_removes_the_bridge(&mut agent, &first, &second);

    // With a restart between the update and the rollback.
    let Opened { id, .. } = begin(&mut agent);
    ask(&mut agent, CHANGES);
    install_other_kernel(&mut agent);
    rachi(&mut agent, &["tx", "commit", "--json"]).data();
    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(ask(&mut agent, "uname -r"), second);
    println!("the system started {second} after {first}");
    assert_eq!(kernels_with_modules(&mut agent), [second.as_str()]);
    assert_boot_settled(&mut agent);
    assert_no_failed_units(&mut agent);

    let taken = rachi(&mut agent, &["tx", "rollback", &id, "--json"]).data();
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");
    if on_bios() {
        assert_eq!(pair_side_files(&mut agent), Vec::<String>::new());
        ask(&mut agent, &format!("cd {BOOT} && cmp {MENU} {SPARE_MENU}"));
    }

    power_off(&mut scenario, agent);
    let mut agent = ready(&mut scenario);
    assert_eq!(
        ask(&mut agent, "uname -r"),
        first,
        "not the snapshot's kernel"
    );
    assert_eq!(running_root(&mut agent), "/@");
    assert_old_content(&mut agent);
    assert_nothing_half_way(&mut agent);
    // The modules of the kernel that runs are the root's own, and the boot
    // partition is mounted with one of them.
    let mounted = if on_bios() { BOOT } else { "/efi" };
    ask(
        &mut agent,
        &format!("findmnt -n {mounted} && modprobe -v zram && lsmod | grep -q '^zram'"),
    );
    assert_no_failed_units(&mut agent);
    let carried = kernels_with_modules(&mut agent);
    println!("modules after the second rollback: {carried:?}");
    assert!(carried.contains(&first) && carried.contains(&second));
    // The next transaction removes the bridge as well.
    assert_commit_leaves_a_pair(&mut agent);
    assert_eq!(
        kernels_with_modules(&mut agent),
        [first.as_str()],
        "the modules that bridged one start are still there"
    );
    assert_boot_settled(&mut agent);
    finish("tx_rollback_other_kernel", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn fs_contract_btrfs() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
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
    /// one that starts. On BIOS: the initramfs is built, its kernel and
    /// their menu are not written yet.
    ImageBuilt,
    /// BIOS: the new kernel, its initramfs and the menu that names them
    /// with their checksums lie beside the usual files.
    SideWritten,
    /// The copy and the root have changed names: the point of no return.
    Exchanged,
    /// The same point, with a kernel the transaction installed and no
    /// restart since: the kernel on the boot partition is not the one that
    /// runs, and it is the one the new root is started with after the cut.
    /// Only with `VMTEST_OTHER_KERNEL`.
    ExchangedKernelNotStarted,
    /// The new image has the name the firmware starts; the replaced root
    /// has not got its backup name yet.
    ImageRenamed,
    /// BIOS: the side menu has the name the boot loader reads, so the
    /// machine starts the side pair; the usual files are still the old ones.
    MenuRenamed,
    /// BIOS: the new kernel has its usual name and the initramfs has not.
    /// Reached only where the kernel of the snapshot is another file than
    /// the one on the partition: an equal file is not written again.
    KernelCopied,
    /// BIOS: the pair has its usual names and the side files are gone; the
    /// replaced root has not got its backup name yet.
    Finished,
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

/// A file that matches `pattern` was there and is gone.
fn seen_gone(pattern: &str) -> String {
    format!("set -- {pattern}\n    if [[ -e $1 ]]; then built=1; return 1; fi\n    [[ -n $built ]]")
}

/// What the boot partition of a BIOS machine shows of a rollback, in
/// words: the side files, whether the menu names them, whether a write of
/// a usual file is under way.
fn pair_picture(agent: &mut Agent) -> String {
    ask(
        agent,
        &format!(
            "cd {BOOT}; \
             for name in {MENU} {KERNEL} {INITRAMFS}; do \
                 for side in $name{SIDE}*; do [ -e \"$side\" ] && printf 'side:%s ' $name; done; \
             done; \
             if grep -q -e '{SIDE}' {MENU}; then printf 'menu:side '; fi; \
             if [ -e {MENU} ] && cmp -s {MENU} {SPARE_MENU}; then printf 'menus:same '; fi; \
             cmp -s {KERNEL} {KERNEL}{SIDE}* && printf 'kernel:copied '; \
             cmp -s {INITRAMFS} {INITRAMFS}{SIDE}* && printf 'initramfs:copied '; true"
        ),
    )
}

/// The second image was there and is gone: it was given the first one's name.
const SEEN_IMAGE_RENAMED: &str = r#"set -- /efi/EFI/Linux/*.rollback-*
    if [[ -e $1 ]]; then built=1; return 1; fi
    [[ -n $built ]]"#;

impl CutPoint {
    /// The points a rollback passes on the firmware of this run.
    fn all() -> &'static [CutPoint] {
        const WITH_A_PAIR: [CutPoint; 8] = [
            CutPoint::CopyMade,
            CutPoint::ImageBuilt,
            CutPoint::SideWritten,
            CutPoint::Exchanged,
            CutPoint::MenuRenamed,
            CutPoint::Finished,
            CutPoint::KernelCopied,
            CutPoint::ExchangedKernelNotStarted,
        ];
        const WITH_AN_IMAGE: [CutPoint; 5] = [
            CutPoint::CopyMade,
            CutPoint::ImageBuilt,
            CutPoint::Exchanged,
            CutPoint::ImageRenamed,
            CutPoint::ExchangedKernelNotStarted,
        ];
        let other_kernel = env::var_os("VMTEST_OTHER_KERNEL").is_some();
        match (on_bios(), other_kernel) {
            (true, true) => &WITH_A_PAIR,
            (true, false) => &WITH_A_PAIR[..6],
            (false, true) => &WITH_AN_IMAGE,
            (false, false) => &WITH_AN_IMAGE[..4],
        }
    }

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
            CutPoint::Exchanged | CutPoint::ExchangedKernelNotStarted => {
                ("watch", WATCHER.replace("@seen@", SEEN_EXCHANGED))
            }
            CutPoint::ImageRenamed => ("watch", WATCHER.replace("@seen@", SEEN_IMAGE_RENAMED)),
            CutPoint::SideWritten => {
                let seen = format!("set -- {BOOT}/{MENU}{SIDE}*\n    [[ -e $1 ]]");
                ("watch", WATCHER.replace("@seen@", &seen))
            }
            CutPoint::MenuRenamed => {
                let seen = seen_gone(&format!("{BOOT}/{MENU}{SIDE}*"));
                ("watch", WATCHER.replace("@seen@", &seen))
            }
            // The temporary file of the write of the usual kernel.
            CutPoint::KernelCopied => {
                let seen = seen_gone(&format!("{BOOT}/.{KERNEL}.tmp.*"));
                ("watch", WATCHER.replace("@seen@", &seen))
            }
            CutPoint::Finished => {
                let seen = seen_gone(&format!("{BOOT}/{KERNEL}{SIDE}*"));
                ("watch", WATCHER.replace("@seen@", &seen))
            }
        }
    }

    fn exchanged(self) -> bool {
        !matches!(
            self,
            CutPoint::CopyMade | CutPoint::ImageBuilt | CutPoint::SideWritten
        )
    }

    /// Whether the rollback is stopped by a signal, at a moment of its own
    /// choosing: what it wrote last may not be on the disk yet.
    fn stopped_by_signal(self) -> bool {
        self.trap().0 == "watch"
    }

    /// What the boot partition of a BIOS machine must show at this point
    /// (see [`pair_picture`]).
    fn pair_picture(self) -> &'static str {
        match self {
            CutPoint::CopyMade => "menus:same",
            CutPoint::ImageBuilt => "side:initramfs-linux.img menus:same",
            CutPoint::SideWritten | CutPoint::Exchanged | CutPoint::ExchangedKernelNotStarted => {
                "side:limine/limine.conf side:vmlinuz-linux side:initramfs-linux.img menus:same"
            }
            CutPoint::MenuRenamed | CutPoint::KernelCopied => {
                "side:vmlinuz-linux side:initramfs-linux.img menu:side"
            }
            CutPoint::Finished => "menus:same",
            CutPoint::ImageRenamed => unreachable!("a point of a machine that starts an image"),
        }
    }

    /// What the disk must show when the rollback stands at this point: the
    /// name of the running root, whether the copy is beside it, whether a
    /// second image is there.
    fn picture(self) -> (&'static str, bool, bool) {
        match self {
            CutPoint::CopyMade => ("/@", true, false),
            CutPoint::ImageBuilt => ("/@", true, true),
            CutPoint::SideWritten => ("/@", true, true),
            CutPoint::Exchanged
            | CutPoint::ExchangedKernelNotStarted
            | CutPoint::MenuRenamed
            | CutPoint::KernelCopied => ("/@.next", true, true),
            CutPoint::ImageRenamed | CutPoint::Finished => ("/@.next", true, false),
        }
    }
}

/// Starts `rachi tx rollback` with the trap of `point` set and returns
/// once the rollback stands there.
fn roll_back_up_to(agent: &mut Agent, point: CutPoint, transaction: Option<&str>) {
    let transaction = transaction.unwrap_or_default();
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
                 exec {RACHI} tx rollback {transaction} --json > out 2>&1' \
                 > /dev/null 2>&1 < /dev/null & \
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
    if point == CutPoint::KernelCopied {
        // The transaction brings another kernel and is kept; taken back
        // after a restart, its snapshot holds a kernel the partition lacks.
        install_other_kernel(&mut agent);
        rachi(&mut agent, &["tx", "commit", "--json"]).data();
        power_off(scenario, agent);
        agent = ready(scenario);
        roll_back_up_to(&mut agent, point, Some(&id));
    } else if point == CutPoint::ExchangedKernelNotStarted {
        install_other_kernel(&mut agent);
        roll_back_up_to(&mut agent, point, None);
    } else {
        roll_back_up_to(&mut agent, point, None);
    }
    let (ran, on_partition) = (
        ask(&mut agent, "uname -r"),
        kernels_with_modules(&mut agent),
    );
    if point.stopped_by_signal() {
        // The signal may have stopped `rachi` before its own sync of the
        // step: then a cut would find the disk one step back, by chance.
        ask(&mut agent, "sync");
    }
    let top = top_level(&mut agent);
    let images = if on_bios() {
        let pair = pair_picture(&mut agent);
        println!("{point:?}: the boot partition shows: {pair}");
        // Whether a usual file already equals its side file tells the
        // point only where the two differ to begin with.
        let (copied, files): (Vec<&str>, Vec<&str>) = pair
            .split_whitespace()
            .partition(|word| word.ends_with(":copied"));
        assert_eq!(
            files.join(" "),
            point.pair_picture(),
            "not stopped at {point:?}"
        );
        if point == CutPoint::KernelCopied {
            assert_eq!(copied, ["kernel:copied"], "not stopped at {point:?}");
        }
        let mut side = pair_side_files(&mut agent);
        // The usual files count as the one image of the other firmware.
        side.push(KERNEL.to_owned());
        side
    } else {
        kernel_images(&mut agent)
    };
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
    if point == CutPoint::ExchangedKernelNotStarted {
        // The boot loader was not switched: the new root is started with
        // the kernel the transaction installed, and finds its modules.
        let started = ask(&mut agent, "uname -r");
        println!("{point:?}: {ran} ran, the cut started {started}");
        assert_ne!(started, ran, "the kernel on the partition was not started");
        assert_eq!(on_partition, [started.as_str()]);
        ask(
            &mut agent,
            "test -d /usr/lib/modules/$(uname -r) && modprobe -v zram \
             && lsmod | grep -q '^zram' && modprobe -r zram",
        );
    }
    assert_no_failed_units(&mut agent);
    let interrupted = ["rollback.interrupted", "tx.open_stale"];
    let found = doctor_findings(&mut agent, &interrupted);
    println!("{point:?}: after the cut doctor finds {found:?}");
    let repaired = rachi(&mut agent, &["doctor", "--fix", "--json"]);
    assert!(matches!(repaired.code, Some(0 | 4)), "{repaired}");
    println!("{point:?}: doctor --fix: {}", repaired.document());
    if point == CutPoint::ExchangedKernelNotStarted {
        // Settled, and the snapshot's kernel waits for the next start.
        assert_nothing_half_way_on(&mut agent, &ran);
    } else {
        assert_nothing_half_way(&mut agent);
    }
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
        if point == CutPoint::ExchangedKernelNotStarted {
            // The restart after the repair brings the snapshot's kernel;
            // the bridge is spare from then on.
            power_off(scenario, agent);
            agent = ready(scenario);
            assert_eq!(ask(&mut agent, "uname -r"), ran);
            assert_boot_settled(&mut agent);
            assert_no_failed_units(&mut agent);
            assert_doctor_removes_the_bridge(&mut agent, &ran, &on_partition[0]);
        }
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
    let mut scenario = installed_machine(machine_name(), |_| {}, |_, _| {});
    // VMTEST_CUT_POINTS=Exchanged,ImageRenamed runs some of the points.
    // KernelCopied is among them only with VMTEST_OTHER_KERNEL.
    let chosen = env::var("VMTEST_CUT_POINTS").ok();
    for &point in CutPoint::all() {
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

/// Changes one byte in the middle of the side initramfs.
const DAMAGE_SIDE_INITRAMFS: &str = r#"set -e
file="$(echo @boot@/@initramfs@@side@*)"
middle=$(( $(stat -c %s "$file") / 2 ))
byte=$(od -An -tu1 -j "$middle" -N 1 "$file")
printf "\\$(printf %03o $(( byte ^ 255 )))" | dd of="$file" bs=1 seek="$middle" conv=notrunc status=none
sync
echo "byte $middle of $file changed"
"#;

/// Between the rename of the menu and the end of the rollback the boot
/// loader starts the side pair, and the menu names each file with its
/// checksum. A side file that is not what was written, as after a fault of
/// the disk in that window, is not started: the boot loader stops with a
/// message and the kernel never runs. With the files as written the same
/// cut starts (`tx_rollback_power_cut` at `MenuRenamed`), so the checksum
/// `b2sum` gives is the one the boot loader computes.
#[test]
#[ignore = "needs a test image, QEMU and rachi, on BIOS: scripts/vmtest-core.sh runs it"]
fn bios_loader_refuses_a_damaged_side_file() {
    if !on_bios() {
        println!("left out: the run is not on BIOS (VMTEST_FIRMWARE)");
        return;
    }
    let began = Instant::now();
    let mut scenario = installed_machine(machine_name(), |_| {}, |_, _| {});
    let mut agent = ready(&mut scenario);
    ask(&mut agent, BEFORE);
    begin(&mut agent);
    ask(&mut agent, CHANGES);
    roll_back_up_to(&mut agent, CutPoint::MenuRenamed, None);
    ask(&mut agent, "sync");
    let damage = DAMAGE_SIDE_INITRAMFS
        .replace("@boot@", BOOT)
        .replace("@initramfs@", INITRAMFS)
        .replace("@side@", SIDE);
    println!("{}", ask(&mut agent, &damage));
    println!("{}", ask(&mut agent, &format!("cat {BOOT}/{MENU}")));
    drop(agent);
    scenario.vm.cut_power().expect("the power is cut");

    scenario.vm.start().expect("the machine starts");
    // The menu waits three seconds; a kernel would have asked for the
    // passphrase long before this.
    std::thread::sleep(Duration::from_secs(40));
    if let Some(directory) = env::var_os("VMTEST_SCREENSHOT_DIR") {
        let picture = std::path::Path::new(&directory).join("bios-damaged-side-file.png");
        scenario.vm.screenshot(&picture).expect("a picture");
    }
    let console = scenario.vm.console();
    println!("== the console after 40 s\n{console}");
    assert!(
        !console.contains("Linux version") && !console.contains(common::PROMPT_TEXT),
        "a kernel started from a file with a wrong checksum"
    );
    scenario.vm.power_off().expect("the machine is stopped");
    println!(
        "timing: bios_loader_refuses_a_damaged_side_file took {} s",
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
    if on_bios() {
        println!("left out: the run is on BIOS, which has no Secure Boot");
        return;
    }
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
