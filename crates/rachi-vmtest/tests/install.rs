//! The installer puts a system on an empty disk, and that system boots.
//!
//! Needs a test image (one with the installer, the guest agent and the test
//! answers), QEMU and OVMF, so the scenarios are ignored by default; the `iso`
//! workflow builds the image and runs them. They install for real, each on
//! its own machine: run them one at a time.

use std::env;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use rachi_vmtest::disk_prompt::{self, Answer, PROMPT};
use rachi_vmtest::{Agent, ExecRequest, Hypervisor, Machine, MachineSpec, machine};

/// The disk passphrase of the test answers; public on purpose.
const PASSPHRASE: &str = "rachi-test";
/// The installed system asks three times and then gives the start up.
const QUESTIONS: usize = 3;
const REFUSAL: &str = "Failed to activate with specified passphrase";
const USER: &str = "rachi";
const INSTALL_LIMIT: Duration = Duration::from_secs(1500);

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

fn required_path(variable: &str) -> PathBuf {
    let value = env::var_os(variable).unwrap_or_else(|| panic!("{variable} is not set"));
    PathBuf::from(value)
}

struct Scenario {
    vm: Box<dyn Machine>,
    // Dropped after the machine: it holds the disk.
    _work_dir: tempfile::TempDir,
}

/// A machine with an empty disk, booted from the live image.
fn live_machine(name: &str) -> (Scenario, Agent) {
    live_machine_of(name, |_| {})
}

/// The same, on a machine that differs from the usual one.
fn live_machine_of(name: &str, differ: impl FnOnce(&mut MachineSpec)) -> (Scenario, Agent) {
    let work_dir = match env::var_os("VMTEST_WORK_DIR") {
        Some(parent) => tempfile::tempdir_in(parent),
        None => tempfile::tempdir(),
    }
    .unwrap();
    let mut spec = MachineSpec::new(name, work_dir.path());
    spec.image = Some(required_path("VMTEST_ISO"));
    spec.disk_gb = 32;
    spec.qemu.firmware_code = required_path("VMTEST_OVMF_CODE");
    spec.qemu.firmware_vars = required_path("VMTEST_OVMF_VARS");
    spec.qemu.no_kvm = env::var_os("VMTEST_NO_KVM").is_some();
    differ(&mut spec);
    let mut vm = machine(Hypervisor::Qemu, spec);
    vm.start().expect("QEMU starts and answers on QMP");
    let mut agent = agent_of(vm.as_mut(), "the live system");
    // An installer built from the working copy replaces the image's own, so
    // that a fix can be tried without building an image around it.
    if let Some(installer) = env::var_os("VMTEST_INSTALLER") {
        let binary = std::fs::read(&installer).expect("the installer binary is readable");
        agent
            .write_file("/usr/local/bin/rachi-install", &binary, 0o755)
            .expect("the installer is replaced in the live system");
    }
    let scenario = Scenario {
        vm,
        _work_dir: work_dir,
    };
    (scenario, agent)
}

fn agent_of(vm: &mut dyn Machine, what: &str) -> Agent {
    match vm.agent(Duration::from_secs(300)) {
        Ok(agent) => agent,
        Err(error) => panic!(
            "the agent of {what} did not answer: {error}\nconsole tail:\n{}",
            console_tail(vm)
        ),
    }
}

fn console_tail(vm: &dyn Machine) -> String {
    let console = vm.console();
    let lines: Vec<&str> = console.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// Runs a shell snippet in the guest: its exit code and what it printed.
fn shell(agent: &mut Agent, script: &str, limit: Duration) -> (Option<i32>, String) {
    let mut request = ExecRequest::new(&["sh", "-c", script]);
    request.timeout = limit;
    let output = agent
        .exec_with(request)
        .expect("the agent runs the command");
    let printed = format!("{}{}", output.stdout_text(), output.stderr_text());
    (output.exit_code, printed.trim().to_owned())
}

/// What a snippet printed; it must succeed.
fn ask(agent: &mut Agent, script: &str) -> String {
    let (code, printed) = shell(agent, script, Duration::from_secs(60));
    assert_eq!(code, Some(0), "`{script}` failed:\n{printed}");
    printed
}

fn install_command(vm: &dyn Machine) -> String {
    format!("rachi-test-install {} --yes", vm.guest_disk())
}

/// The installed system gets the guest agent, so that it can be asked what
/// happened after it boots. A fixture of the scenarios: the installer knows
/// nothing of it, and it is done after the installer has finished.
fn plant_agent(agent: &mut Agent) {
    ask(
        agent,
        &format!(
            "set -e; \
             printf '{PASSPHRASE}' | cryptsetup open --key-file - /dev/disk/by-label/RACHI_ROOT fixture; \
             mkdir -p /mnt/fixture; mount -o subvol=@ /dev/mapper/fixture /mnt/fixture; \
             install -D -m 0755 /usr/local/bin/rachi-testagent /mnt/fixture/usr/local/bin/rachi-testagent; \
             cp /etc/systemd/system/rachi-testagent.service /mnt/fixture/etc/systemd/system/; \
             ln -sf ../rachi-testagent.service \
                 /mnt/fixture/etc/systemd/system/multi-user.target.wants/rachi-testagent.service; \
             umount /mnt/fixture; cryptsetup close fixture"
        ),
    );
}

fn wait_for_console(vm: &dyn Machine, what: &str, limit: Duration, seen: impl Fn(&str) -> bool) {
    let started = Instant::now();
    while !seen(&vm.console()) {
        assert!(
            started.elapsed() < limit,
            "the console did not show {what} within {limit:?}; its tail:\n{}",
            console_tail(vm)
        );
        sleep(Duration::from_secs(1));
    }
}

/// Opens the disk at the prompt; returns how many times the passphrase
/// was refused on the way.
fn unlock(vm: &mut dyn Machine, tries: usize) -> usize {
    match disk_prompt::unlock(vm, PASSPHRASE, tries) {
        Ok(refused) => refused,
        Err(error) => panic!("{error}; console tail:\n{}", console_tail(vm)),
    }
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

/// Powers the live system off, takes the medium out and starts the disk, up
/// to the passphrase prompt.
fn reboot_to_prompt(scenario: &mut Scenario, mut live: Agent) {
    live.poweroff()
        .expect("the live system acknowledges the power-off");
    let vm = scenario.vm.as_mut();
    vm.wait_off(Duration::from_secs(90))
        .expect("the live system powers off");
    vm.eject_image().expect("the medium is taken out");
    start_to_prompt(scenario);
}

/// Starts the machine from its disk, up to the passphrase prompt. The
/// console starts empty with the machine.
fn start_to_prompt(scenario: &mut Scenario) {
    let vm = scenario.vm.as_mut();
    vm.start().expect("the machine starts from its disk");
    wait_for_console(
        vm,
        "the passphrase prompt",
        Duration::from_secs(120),
        |console| console.contains(PROMPT),
    );
}

fn power_off(scenario: &mut Scenario, mut agent: Agent) {
    agent
        .poweroff()
        .expect("the installed system acknowledges the power-off");
    scenario
        .vm
        .wait_off(Duration::from_secs(90))
        .expect("the installed system powers off");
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

/// The test machines have no TPM: with one, hibernation in a VM fails more
/// often than not, for reasons that are not the installer's. This one has
/// no 3D card either, because Linux refuses to hibernate on QEMU's: the
/// session is up across hibernation, with a compositor that draws nothing.
#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn install_hibernate_resume() {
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
}

/// A firmware variable that is one byte, as the system reads it.
fn firmware_flag(agent: &mut Agent, name: &str) -> String {
    ask(
        agent,
        &format!(
            "od -An -tu1 -j4 -N1 /sys/firmware/efi/efivars/{name}-8be4df61-93ca-11d2-aa0d-00e098032b8c | xargs"
        ),
    )
}

/// No TPM here either: binding the disk key to it is for the first start
/// of the installed system, not for the installer.
#[test]
#[ignore = "needs a test image, QEMU and a Secure Boot build of OVMF: the iso workflow runs it"]
fn install_secure_boot() {
    let code = required_path("VMTEST_OVMF_SECBOOT_CODE");
    // The empty variable store of a Secure Boot build means Setup Mode.
    let (mut scenario, mut live) = live_machine_of("secureboot", |spec| {
        spec.qemu.firmware_code = code;
        spec.qemu.secure_boot = true;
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
