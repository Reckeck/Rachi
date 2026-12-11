//! The installer puts a system on an empty disk, and that system boots.
//!
//! Needs a test image (one with the installer, the guest agent and the test
//! answers), QEMU and OVMF, so the scenarios are ignored by default; the `iso`
//! workflow builds the image and runs them. They install for real, each on
//! its own machine: run them one at a time.

mod common;

use std::env;
use std::thread::sleep;
use std::time::{Duration, Instant};

use rachi_vmtest::disk_prompt::{self, Answer, PROMPT};
use rachi_vmtest::{Agent, FirmwareKind};
use serde_json::Value;

use common::{
    INSTALL_LIMIT, INSTALLED_ROOT, QUESTIONS, Scenario, USER, agent_of, ask, console_tail,
    firmware, firmware_flag, in_installed_root, install_command, live_machine, live_machine_of,
    live_machine_on, on_firmware, plant_agent, power_off, reboot_to_prompt, required_path, shell,
    start_to_prompt, unlock,
};

const REFUSAL: &str = "Failed to activate with specified passphrase";

/// Starts the installation and kills it once `@recorded@` packages are
/// recorded in the target and the next one is being unpacked. Succeeds only
/// when what is left is what such a kill leaves: the lock and that many
/// records. The half-unpacked package may have been finished by the time
/// the kill lands; then the package manager died between two packages or
/// in an install script, which is as good an interruption.
const INTERRUPT_UNPACKING: &str = r#"
records=/run/rachi-install/target/var/lib/pacman/local
half_recorded() {
    for entry in "$records"/*/; do
        [ -d "$entry" ] && [ ! -e "$entry/desc" ] && echo "$entry"
    done
}
setsid @install@ >/tmp/first.log 2>&1 &
installer=$!
for attempt in $(seq 9000); do
    if [ "$(ls "$records" 2>/dev/null | wc -l)" -gt @recorded@ ] && [ -n "$(half_recorded)" ]; then
        break
    fi
    kill -0 "$installer" 2>/dev/null || break
    sleep 0.1
done
pkill -KILL -x pacman; pkill -KILL -x rachi-install; pkill -KILL -x pacstrap
sleep 1
half="$(half_recorded)"
count="$(ls "$records" 2>/dev/null | wc -l)"
if [ -e "$records/../db.lck" ] && [ "$count" -gt @recorded@ ]; then
    echo "killed with $count records, ${half:+half-way through }${half:-between two packages}"
else
    echo "lock: $(ls "$records/../db.lck" 2>&1); records: $count; half: $half"
    cat /tmp/first.log
    exit 1
fi
"#;

/// Starts the installation and kills the installer, and the builder it runs,
/// once the step `initramfs` has started and the builder is at work: the
/// initramfs is half built and the boot loader's menu is not written.
const INTERRUPT_INITRAMFS: &str = r#"
step_logged() {
    grep "\"event\":\"$1\"" /var/log/rachi-install.jsonl 2>/dev/null \
        | grep -q '"step":"initramfs"'
}
# The builder is a script: its process has the interpreter's name.
builder='^bash /usr/bin/mkinitcpio'
setsid @install@ >/tmp/first.log 2>&1 &
installer=$!
caught=
for attempt in $(seq 15000); do
    if step_logged started && pgrep -f "$builder" >/dev/null; then
        caught=1
        break
    fi
    kill -0 "$installer" 2>/dev/null || break
    sleep 0.1
done
sleep 1
pkill -KILL -x rachi-install; pkill -KILL -x arch-chroot; pkill -KILL -x unshare
pkill -KILL -f "$builder"
sleep 1
if [ -n "$caught" ] && ! step_logged finished; then
    echo "killed inside the step initramfs"
    ls -l /run/rachi-install/target/boot
else
    echo "the installer was not caught inside the step initramfs"
    cat /tmp/first.log
    exit 1
fi
"#;

/// Where a BIOS machine has its boot partition, and the files on it by the
/// names the loader knows them by: the menu and its spare, which the loader
/// takes when the first is gone, the kernel, its initramfs, the loader's
/// last stage.
const BOOT: &str = "/boot";
const MENU: &str = "limine/limine.conf";
const SPARE_MENU: &str = "limine.conf";
const KERNEL: &str = "vmlinuz-linux";
const INITRAMFS: &str = "initramfs-linux.img";
const LOADER_STAGE: &str = "limine-bios.sys";
const RACHI: &str = "/usr/local/bin/rachi";

/// The table the installer makes for a BIOS machine: the loader's own
/// partition, the boot partition, the root.
fn assert_bios_table(live: &mut Agent, disk: &str) {
    let table = ask(live, &format!("sfdisk --dump {disk}"));
    println!("== the table\n{table}");
    let partitions: Vec<&str> = table
        .lines()
        .filter(|line| line.contains("start="))
        .collect();
    assert_eq!(partitions.len(), 3, "not three partitions:\n{table}");
    for (partition, expected) in partitions.iter().zip([
        ["type=21686148-6449-6E6F-744E-656564454649", "RACHI_BIOS"],
        ["size=     2097152", "RACHI_BOOT"],
        ["type=0FC63DAF-8483-4772-8E79-3D69D8477DE4", "RACHI_ROOT"],
    ]) {
        for part in expected {
            assert!(partition.contains(part), "no {part} in: {partition}");
        }
    }
    // The first sector carries the loader's code, and nothing of the
    // system is readable but the boot partition.
    let code = ask(live, &format!("head -c 440 {disk} | tr -d '\\0' | wc -c"));
    assert_ne!(code, "0", "no boot code in the first sector");
    let kinds = ask(live, &format!("lsblk -rno FSTYPE {disk} | sort -u | xargs"));
    assert_eq!(kinds, "crypto_LUKS vfat", "unexpected file systems");
}

/// The line of the report for a step: `done`, `skip` or `fail` first.
fn report_line<'report>(report: &'report str, step: &str) -> &'report str {
    report
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some(step))
        .unwrap_or_else(|| panic!("no line for step {step}"))
}

/// What a system the installer put on a BIOS machine has to be, asked of
/// the system itself once it has started from its disk.
fn assert_bios_system(agent: &mut Agent) {
    ask(agent, "test ! -e /sys/firmware/efi");
    assert_eq!(ask(agent, "cat /etc/hostname"), "rachios-test");
    assert_eq!(
        ask(agent, "findmnt -no SOURCE /"),
        "/dev/mapper/rachi-root[/@]",
        "the root is not the @ subvolume"
    );
    assert_eq!(
        ask(agent, &format!("findmnt -no FSTYPE,PARTLABEL {BOOT}")),
        "vfat RACHI_BOOT"
    );
    // The kernel and its initramfs are files on the boot partition, where
    // the loader reads them and the package manager's hook writes them.
    for file in [KERNEL, INITRAMFS, LOADER_STAGE] {
        ask(agent, &format!("test -s {BOOT}/{file}"));
    }
    ask(agent, &format!("test ! -e /efi && test ! -e {BOOT}/EFI"));

    // The machine was started with the command line of the menu's entry,
    // and the spare menu is the same file.
    let menu = ask(agent, &format!("cat {BOOT}/{MENU}"));
    println!("== {BOOT}/{MENU}\n{menu}");
    ask(agent, &format!("cmp {BOOT}/{MENU} {BOOT}/{SPARE_MENU}"));
    for (option, value) in [
        ("protocol", "linux".to_owned()),
        ("path", format!("boot():/{KERNEL}")),
        ("module_path", format!("boot():/{INITRAMFS}")),
    ] {
        assert_eq!(menu_option(&menu, option), value, "the entry's {option}");
    }
    let command_line = ask(agent, "cat /proc/cmdline");
    assert_eq!(
        command_line,
        menu_option(&menu, "cmdline"),
        "the kernel was not given the entry's command line"
    );

    // It resumes from the swap file that is there.
    let offset = ask(
        agent,
        "btrfs inspect-internal map-swapfile -r /swap/swapfile",
    );
    let holder = ask(agent, "findmnt -no UUID /");
    for argument in [
        "rootflags=subvol=@".to_owned(),
        format!("resume=UUID={holder}"),
        format!("resume_offset={offset}"),
    ] {
        assert!(
            command_line
                .split_whitespace()
                .any(|given| given == argument),
            "no {argument} in the command line: {command_line}"
        );
    }
    assert_eq!(ask(agent, "cat /sys/power/resume_offset"), offset);

    ask(
        agent,
        "grep -qx 'firmware = \"bios\"' /etc/rachi/install.toml",
    );
    let snapshots = ask(agent, "snapper --no-dbus -c root list");
    assert!(
        snapshots.contains("fresh installation"),
        "no first snapshot:\n{snapshots}"
    );
    // Nothing of the UEFI path came along.
    ask(
        agent,
        "! pacman -Qq sbctl systemd-ukify 2>/dev/null | grep .",
    );
}

/// The value of an option of the menu's only entry.
fn menu_option<'menu>(menu: &'menu str, option: &str) -> &'menu str {
    let prefix = format!("{option}:");
    menu.lines()
        .filter_map(|line| line.trim_start().strip_prefix(prefix.as_str()))
        .map(str::trim)
        .next()
        .unwrap_or_else(|| panic!("the menu has no `{option}`:\n{menu}"))
}

/// `rachi` from the working copy looks at the system: it knows how the
/// machine boots and finds nothing wrong with it.
fn assert_rachi_agrees(agent: &mut Agent) {
    let binary =
        std::fs::read(required_path("VMTEST_RACHI")).expect("the rachi binary is readable");
    agent
        .write_file(RACHI, &binary, 0o755)
        .expect("rachi is put into the installed system");
    let running = ask(
        agent,
        "timeout 240 systemctl is-system-running --wait; true",
    );
    println!("the system is {running}");

    let state: Value = serde_json::from_str(&ask(agent, &format!("{RACHI} state --json")))
        .expect("rachi state prints one JSON document");
    println!("state: {state}");
    assert_eq!(state["boot"]["scheme"], "bios", "rachi state on the boot");
    assert_eq!(state["install"]["mode"], "disk");
    assert_eq!(state["root"]["subvolume"], "@");

    let (code, printed) = shell(
        agent,
        &format!("{RACHI} doctor --json"),
        Duration::from_secs(300),
    );
    println!("doctor ({code:?}): {printed}");
    let (_, errors) = shell(
        agent,
        "journalctl --boot --priority=err --quiet --no-pager",
        Duration::from_secs(60),
    );
    println!("errors in the journal:\n{errors}");
    assert!(matches!(code, Some(0 | 4)), "rachi doctor failed");
    let report: Value = serde_json::from_str(printed.lines().next().unwrap_or_default())
        .expect("rachi doctor prints one JSON document");
    for finding in report["findings"].as_array().expect("a list of findings") {
        assert_eq!(
            finding["severity"], "info",
            "doctor warns on a fresh system"
        );
    }
}

fn assert_session_and_units(agent: &mut Agent) {
    let probe = format!("pgrep -u {USER} -x niri | head -n 1");
    let started = Instant::now();
    while ask(agent, &format!("{probe}; true")).is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "niri did not start"
        );
        sleep(Duration::from_secs(2));
    }
    let failed = ask(agent, "systemctl --failed --no-legend");
    println!("== failed units\n{failed}");
    assert!(failed.is_empty(), "failed units:\n{failed}");
}

/// Switches the installed system off and starts it again from its disk.
fn restart(scenario: &mut Scenario, agent: Agent) -> Agent {
    power_off(scenario, agent);
    start_to_prompt(scenario);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    agent_of(scenario.vm.as_mut(), "the installed system")
}

/// How many passphrases the system that is running now has refused.
fn refusals(agent: &mut Agent) -> usize {
    ask(
        agent,
        &format!("journalctl -b -t systemd-cryptsetup --no-pager | grep -c '{REFUSAL}'; true"),
    )
    .parse()
    .expect("a number of refusals")
}

#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn install_erase_uefi() {
    let (mut scenario, mut live) = live_machine("erase");
    let (code, report) = shell(
        &mut live,
        &install_command(scenario.vm.as_ref()),
        INSTALL_LIMIT,
    );
    println!("{report}");
    assert_eq!(code, Some(0), "the installation failed");
    assert!(
        report.contains("Installed on"),
        "no closing line in the report"
    );

    plant_agent(&mut live);
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");

    assert_eq!(ask(&mut agent, "cat /etc/hostname"), "rachios-test");
    let root = ask(&mut agent, "findmnt -no SOURCE /");
    assert_eq!(
        root, "/dev/mapper/rachi-root[/@]",
        "the root is not the @ subvolume"
    );
    for (target, subvolume) in [
        ("/home", "@home"),
        ("/.snapshots", "@snapshots"),
        ("/var/log", "@var_log"),
    ] {
        let source = ask(&mut agent, &format!("findmnt -no SOURCE {target}"));
        assert!(
            source.ends_with(&format!("[/{subvolume}]")),
            "{target} is mounted from {source}"
        );
    }
    assert_eq!(ask(&mut agent, "findmnt -no FSTYPE /efi"), "vfat");
    // The fresh system is the first snapshot of the root, kept beside it and not inside it.
    let snapshots = ask(&mut agent, "snapper --no-dbus -c root list");
    assert!(
        snapshots.contains("fresh installation"),
        "no first snapshot:\n{snapshots}"
    );
    ask(&mut agent, "btrfs subvolume show /.snapshots/1/snapshot");
    ask(&mut agent, "test -s /etc/rachi/install.toml");
    // The installer's log came along, with the first step in it.
    ask(
        &mut agent,
        "grep -q '\"step\":\"partition\"' /var/log/rachi-install.jsonl",
    );
    ask(&mut agent, &format!("id -nG {USER} | grep -qw wheel"));
    // The keyring was filled by the installer: without it the installed
    // system could not check a single package it downloads.
    let keys = ask(
        &mut agent,
        "pacman-key --list-keys 2>/dev/null | grep -c '^pub'",
    );
    assert!(
        keys.parse::<u32>().unwrap() > 0,
        "the package keyring is empty"
    );

    // The session is up and stays up.
    let probe = format!("pgrep -u {USER} -x niri | head -n 1");
    let started = Instant::now();
    let mut niri = String::new();
    while niri.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "niri did not start"
        );
        sleep(Duration::from_secs(2));
        niri = ask(&mut agent, &format!("{probe}; true"));
    }
    sleep(Duration::from_secs(20));
    assert_eq!(
        ask(&mut agent, &format!("{probe}; true")),
        niri,
        "niri did not stay up"
    );

    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    println!("== failed units\n{failed}");
    assert!(failed.is_empty(), "failed units:\n{failed}");
    power_off(&mut scenario, agent);
}

/// A machine started by SeaBIOS, whatever firmware the run is on. The
/// loader lives in its own partition and in the first sector, the kernel
/// and the initramfs are files on the boot partition, the menu carries the
/// command line.
#[test]
#[ignore = "needs a test image that starts on BIOS, QEMU and rachi: scripts/vmtest-live.sh runs it"]
fn install_erase_bios() {
    let (mut scenario, mut live) = live_machine_on("erase-bios", FirmwareKind::Bios);
    ask(&mut live, "test ! -e /sys/firmware/efi");
    let disk = scenario.vm.guest_disk();
    let (code, report) = shell(
        &mut live,
        &install_command(scenario.vm.as_ref()),
        INSTALL_LIMIT,
    );
    println!("{report}");
    assert_eq!(code, Some(0), "the installation failed");
    assert!(
        report.contains("Installed on"),
        "no closing line in the report"
    );
    for step in ["bootloader", "initramfs"] {
        let line = report_line(&report, step);
        assert!(line.starts_with("done"), "step {step}: {line}");
    }
    assert_bios_table(&mut live, disk);

    plant_agent(&mut live);
    // The image is taken out: what starts now is the disk.
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");

    assert_bios_system(&mut agent);
    assert_session_and_units(&mut agent);
    assert_rachi_agrees(&mut agent);
    power_off(&mut scenario, agent);
}

/// The installer is killed while the initramfs is being built, `--resume`
/// finishes the installation, and the system that boots takes a new kernel
/// package the way it will take every update: the package manager's hook
/// writes the kernel and the initramfs onto the boot partition, the menu
/// stays as it is, and the machine starts again.
#[test]
#[ignore = "needs a test image that starts on BIOS, QEMU and rachi: scripts/vmtest-live.sh runs it"]
fn install_resume_bios_initramfs() {
    let (mut scenario, mut live) = live_machine_on("resume-bios", FirmwareKind::Bios);
    let interrupted =
        INTERRUPT_INITRAMFS.replace("@install@", &install_command(scenario.vm.as_ref()));
    let (code, printed) = shell(&mut live, &interrupted, INSTALL_LIMIT);
    println!("{printed}");
    assert_eq!(code, Some(0), "the installer was not caught in the step");

    let (code, report) = shell(&mut live, "rachi-install --resume --yes", INSTALL_LIMIT);
    println!("{report}");
    assert_eq!(code, Some(0), "the resumed installation failed");
    for step in ["partition", "format", "unpack", "bootloader", "swapfile"] {
        let line = report_line(&report, step);
        assert!(line.starts_with("skip"), "step {step} was repeated: {line}");
    }
    let line = report_line(&report, "initramfs");
    assert!(line.starts_with("done"), "step initramfs: {line}");
    assert!(
        report.contains("Installed on"),
        "no closing line in the report"
    );

    plant_agent(&mut live);
    // The kernel package of the image, for the system to install again.
    in_installed_root(
        &mut live,
        &format!(
            "cp /usr/share/rachios/repo/linux-[0-9]*-x86_64.pkg.tar.zst {INSTALLED_ROOT}/var/tmp/"
        ),
    );
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");
    assert_bios_system(&mut agent);

    let sums = format!("cd {BOOT} && sha256sum {MENU} {SPARE_MENU}");
    let stamps = format!("cd {BOOT} && stat -c %Y {KERNEL} {INITRAMFS} | xargs");
    let (menus, written) = (ask(&mut agent, &sums), ask(&mut agent, &stamps));
    let (code, printed) = shell(
        &mut agent,
        "sleep 2; pacman -U --noconfirm /var/tmp/linux-[0-9]*-x86_64.pkg.tar.zst; sync",
        Duration::from_secs(600),
    );
    println!("{printed}");
    assert_eq!(code, Some(0), "the kernel package was not installed again");
    assert_eq!(ask(&mut agent, &sums), menus, "the menu was touched");
    let rewritten = ask(&mut agent, &stamps);
    for (before, after) in written.split(' ').zip(rewritten.split(' ')) {
        assert_ne!(before, after, "a file of the pair was not written again");
    }

    let mut agent = restart(&mut scenario, agent);
    assert_bios_system(&mut agent);
    assert_session_and_units(&mut agent);
    assert_rachi_agrees(&mut agent);
    power_off(&mut scenario, agent);
}

/// The test machines have no TPM: with one, hibernation in a VM fails more
/// often than not, for reasons that are not the installer's. This one has
/// no 3D card either, because Linux refuses to hibernate on QEMU's: the
/// session is up across hibernation, with a compositor that draws nothing.
#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn install_hibernate_resume() {
    let began = Instant::now();
    let (mut scenario, mut live) = live_machine_of("hibernate", |spec| spec.accelerated_3d = false);
    let memory_kib: u64 = ask(&mut live, "awk '/^MemTotal:/ { print $2 }' /proc/meminfo")
        .parse()
        .expect("the live system tells its memory");
    let (code, report) = shell(
        &mut live,
        &install_command(scenario.vm.as_ref()),
        INSTALL_LIMIT,
    );
    println!("{report}");
    assert_eq!(code, Some(0), "the installation failed");

    plant_agent(&mut live);
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");
    // The firmware of the run is the one that started this system.
    let (through_uefi, _) = shell(
        &mut agent,
        "test -e /sys/firmware/efi",
        Duration::from_secs(10),
    );
    assert_eq!(through_uefi == Some(0), firmware().is_uefi());
    println!("started through {:?}", firmware());

    // The swap file holds the memory the installer saw, in whole mebibytes,
    // and is in use.
    let bytes: u64 = ask(&mut agent, "stat -c %s /swap/swapfile")
        .parse()
        .expect("the swap file has a size");
    assert_eq!(bytes, memory_kib.div_ceil(1024) << 20);
    let active = ask(&mut agent, "swapon --show=NAME,PRIO --noheadings");
    assert!(
        active
            .lines()
            .any(|line| line.split_whitespace().eq(["/swap/swapfile", "0"])),
        "the swap file is not in use with priority 0:\n{active}"
    );
    let source = ask(&mut agent, "findmnt -no SOURCE /swap");
    assert!(
        source.ends_with("[/@swap]"),
        "/swap is mounted from {source}"
    );

    // The kernel was told to resume from that very file.
    let offset = ask(
        &mut agent,
        "btrfs inspect-internal map-swapfile -r /swap/swapfile",
    );
    println!("resume_offset is {offset}");
    assert_eq!(ask(&mut agent, "cat /sys/power/resume_offset"), offset);
    let command_line = ask(&mut agent, "cat /proc/cmdline");
    let holder = ask(&mut agent, "findmnt -no UUID /");
    for argument in [
        format!("resume=UUID={holder}"),
        format!("resume_offset={offset}"),
    ] {
        assert!(
            command_line
                .split_whitespace()
                .any(|given| given == argument),
            "no {argument} in the command line: {command_line}"
        );
    }
    let device = ask(
        &mut agent,
        "lsblk -no MAJ:MIN /dev/mapper/rachi-root | xargs",
    );
    assert_eq!(ask(&mut agent, "cat /sys/power/resume"), device);

    // A process started before hibernation is alive after it, in the same boot.
    ask(
        &mut agent,
        "systemd-run --quiet --unit rachi-hibernation-witness sleep infinity",
    );
    let witness = "systemctl show --property MainPID --value rachi-hibernation-witness; \
                   cat /proc/sys/kernel/random/boot_id";
    let before = ask(&mut agent, witness);
    let session = "pgrep -x niri";
    let compositor = ask(
        &mut agent,
        &format!("for attempt in $(seq 60); do {session} && exit; sleep 1; done; exit 1"),
    );
    ask(
        &mut agent,
        "systemd-run --quiet --on-active=3 systemctl hibernate",
    );
    drop(agent);
    scenario
        .vm
        .wait_off(Duration::from_secs(180))
        .expect("the machine powers off once the memory is on the disk");

    start_to_prompt(&mut scenario);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the resumed system");
    assert_eq!(
        ask(&mut agent, witness),
        before,
        "the system started anew instead of resuming"
    );
    assert_eq!(
        ask(&mut agent, session),
        compositor,
        "the session did not come back with the system"
    );
    ask(
        &mut agent,
        "kill -0 \"$(systemctl show --property MainPID --value rachi-hibernation-witness)\"",
    );
    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");
    power_off(&mut scenario, agent);
    println!(
        "timing: install_hibernate_resume took {} s",
        began.elapsed().as_secs()
    );
}

/// No TPM here either: binding the disk key to it is for the first start
/// of the installed system, not for the installer.
#[test]
#[ignore = "needs a test image, QEMU and a Secure Boot build of OVMF: the iso workflow runs it"]
fn install_secure_boot() {
    // The empty variable store of a Secure Boot build means Setup Mode.
    let (mut scenario, mut live) = live_machine_of("secureboot", |spec| {
        on_firmware(spec, FirmwareKind::UefiSecureBoot);
    });
    assert_eq!(firmware_flag(&mut live, "SetupMode"), "1");
    assert_eq!(firmware_flag(&mut live, "SecureBoot"), "0");

    let (code, report) = shell(
        &mut live,
        &install_command(scenario.vm.as_ref()),
        INSTALL_LIMIT,
    );
    println!("{report}");
    assert_eq!(code, Some(0), "the installation failed");
    let step = report
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("secureboot"))
        .expect("a line for step secureboot");
    assert!(
        step.starts_with("done"),
        "Secure Boot was not set up: {step}"
    );
    assert!(
        !report.contains("Note: Secure Boot"),
        "a note about a skipped Secure Boot"
    );
    // The keys are in, and nothing is checked before the next start.
    assert_eq!(firmware_flag(&mut live, "SetupMode"), "0");
    // No private key went into the report or the log.
    let leaked = ask(
        &mut live,
        "grep -c 'PRIVATE KEY' /var/log/rachi-install.jsonl; true",
    );
    assert_eq!(leaked, "0", "key material in the installer's log");
    assert!(!report.contains("PRIVATE KEY"));

    plant_agent(&mut live);
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");

    assert_eq!(firmware_flag(&mut agent, "SecureBoot"), "1");
    assert_eq!(firmware_flag(&mut agent, "SetupMode"), "0");
    // The image carries the signed measurements a disk key can be bound to,
    // and the key they were signed with stays with root.
    let sections = ask(&mut agent, "objdump -h /efi/EFI/Linux/rachios.efi");
    for section in [".pcrsig", ".pcrpkey", ".cmdline"] {
        assert!(sections.contains(section), "no {section} in the image");
    }
    assert_eq!(
        ask(
            &mut agent,
            "stat -c '%a %U' /etc/systemd/tpm2-pcr-private-key.pem"
        ),
        "600 root"
    );
    ask(&mut agent, "test -s /etc/systemd/tpm2-pcr-public-key.pem");
    let exposed = ask(
        &mut agent,
        "find /var/lib/sbctl/keys -name '*.key' -perm /077",
    );
    assert!(
        exposed.is_empty(),
        "signing keys others can read:\n{exposed}"
    );
    let log = ask(
        &mut agent,
        "grep -c 'PRIVATE KEY' /var/log/rachi-install.jsonl; true",
    );
    assert_eq!(log, "0", "key material in the log kept with the system");
    // The signing tool knows both files, so its hooks sign what replaces them.
    let known = ask(&mut agent, "sbctl list-files");
    for file in ["/efi/EFI/BOOT/BOOTX64.EFI", "/efi/EFI/Linux/rachios.efi"] {
        assert!(known.contains(file), "{file} is not in the signing list");
    }
    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");

    // An image that was changed after it was signed does not start.
    ask(
        &mut agent,
        "printf tampered | dd of=/efi/EFI/Linux/rachios.efi bs=1 seek=4096 conv=notrunc status=none; sync",
    );
    power_off(&mut scenario, agent);
    let vm = scenario.vm.as_mut();
    vm.start().expect("the machine starts from its disk");
    sleep(Duration::from_secs(45));
    let console = vm.console();
    assert!(
        !console.contains(PROMPT),
        "a tampered image was started:\n{}",
        console_tail(vm)
    );
    vm.power_off().expect("the machine is switched off");
}

#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn install_luks() {
    let (mut scenario, mut live) = live_machine("luks");
    let (code, report) = shell(
        &mut live,
        &install_command(scenario.vm.as_ref()),
        INSTALL_LIMIT,
    );
    assert_eq!(code, Some(0), "the installation failed:\n{report}");
    // Nothing of the system is readable on the disk without the passphrase.
    let kinds = ask(
        &mut live,
        "lsblk -rno FSTYPE /dev/disk/by-id/virtio-target | sort -u | xargs",
    );
    assert_eq!(
        kinds, "crypto_LUKS vfat",
        "unexpected file systems on the disk"
    );

    plant_agent(&mut live);
    reboot_to_prompt(&mut scenario, live);

    // A wrong passphrase does not open the disk: it is refused, and the
    // question comes again.
    let vm = scenario.vm.as_mut();
    let mut refused = 0;
    for attempt in 1..=2 {
        match disk_prompt::type_answer(vm, "not-the-passphrase").expect("the keys are pressed") {
            Some(Answer::Opened) => panic!("a wrong passphrase opened the disk"),
            Some(Answer::Refused) => {
                refused = 1;
                break;
            }
            None => println!("repeat: no answer to the wrong passphrase at try {attempt} of 2"),
        }
    }
    assert_eq!(
        refused,
        1,
        "the wrong passphrase was never answered; console tail:\n{}",
        console_tail(vm)
    );

    refused += unlock(vm, QUESTIONS - refused);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");
    // Each question that came again was a refusal by the system itself, by
    // its own record, and not a prompt drawn twice.
    assert_eq!(
        refusals(&mut agent),
        refused,
        "the refusals the system recorded are not the prompts that came again"
    );
    assert_eq!(
        ask(&mut agent, "lsblk -no TYPE /dev/mapper/rachi-root"),
        "crypt"
    );
    let status = ask(&mut agent, "cryptsetup status rachi-root");
    assert!(status.contains("type:    LUKS2"), "not LUKS2:\n{status}");
    power_off(&mut scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn install_resume_after_failure() {
    let (mut scenario, mut live) = live_machine("resume");
    // The package manager is killed in the middle of a package, as a crash
    // or an impatient hand would: some packages are recorded, one is as a
    // rule half unpacked with a record that is only a directory, the lock
    // is left.
    // Killing it earlier, while it still reads the packages, proves little.
    let recorded_first = env::var("VMTEST_KILL_AFTER").unwrap_or_else(|_| "30".to_owned());
    let interrupted = INTERRUPT_UNPACKING
        .replace("@install@", &install_command(scenario.vm.as_ref()))
        .replace("@recorded@", &recorded_first);
    let (code, printed) = shell(&mut live, &interrupted, Duration::from_secs(600));
    assert_eq!(
        code,
        Some(0),
        "the installation was not caught while unpacking:\n{printed}"
    );
    println!("{printed}");

    let (code, report) = shell(&mut live, "rachi-install --resume --yes", INSTALL_LIMIT);
    println!("{report}");
    assert_eq!(code, Some(0), "the resumed installation failed");
    for step in ["partition", "format"] {
        let line = report
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some(step))
            .unwrap_or_else(|| panic!("no line for step {step}"));
        assert!(line.starts_with("skip"), "step {step} was repeated: {line}");
    }
    assert!(
        report.contains("Installed on"),
        "no closing line in the report"
    );

    plant_agent(&mut live);
    reboot_to_prompt(&mut scenario, live);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    let mut agent = agent_of(scenario.vm.as_mut(), "the installed system");
    // Every package of the plan is whole: the interrupted one too.
    let broken = ask(&mut agent, "pacman -Qkq 2>/dev/null | head -n 20; true");
    assert!(broken.is_empty(), "packages with missing files:\n{broken}");
    // No configuration file of the first attempt was kept beside a new one.
    let set_aside = ask(&mut agent, "find /etc -name '*.pacnew'");
    assert!(set_aside.is_empty(), "files set aside:\n{set_aside}");
    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");
    power_off(&mut scenario, agent);
}
