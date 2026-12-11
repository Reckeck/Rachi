//! What the scenarios on an installed system share: a machine booted from
//! the live image, the installation, the guest agent planted in what was
//! installed, and the way from a power-off to the opened disk.
//!
//! Each test binary uses its own part of this.
#![allow(dead_code)]

pub mod reply;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rachi_vmtest::disk_prompt::{self, PROMPT};
use rachi_vmtest::{Agent, ExecRequest, FirmwareKind, Hypervisor, Machine, MachineSpec, machine};

/// What the installed system asks for the passphrase with.
pub const PROMPT_TEXT: &str = PROMPT;
/// The disk passphrase of the test answers; public on purpose.
pub const PASSPHRASE: &str = "rachi-test";
/// The installed system asks three times and then gives the start up.
pub const QUESTIONS: usize = 3;
pub const USER: &str = "rachi";
pub const INSTALL_LIMIT: Duration = Duration::from_secs(1500);

pub fn required_path(variable: &str) -> PathBuf {
    let value = env::var_os(variable).unwrap_or_else(|| panic!("{variable} is not set"));
    PathBuf::from(value)
}

/// The firmware the scenarios run on: `VMTEST_FIRMWARE`, UEFI when it is
/// not set. A scenario that needs one firmware says so in its own machine.
pub fn firmware() -> FirmwareKind {
    match env::var("VMTEST_FIRMWARE") {
        Ok(name) => name
            .parse()
            .unwrap_or_else(|error| panic!("VMTEST_FIRMWARE: {error}")),
        Err(_) => FirmwareKind::Uefi,
    }
}

/// A machine with the given firmware and the files QEMU needs for it.
pub fn on_firmware(spec: &mut MachineSpec, firmware: FirmwareKind) {
    spec.firmware = firmware;
    if firmware.is_uefi() {
        let code = match firmware {
            FirmwareKind::UefiSecureBoot => "VMTEST_OVMF_SECBOOT_CODE",
            _ => "VMTEST_OVMF_CODE",
        };
        spec.qemu.firmware_code = required_path(code);
        spec.qemu.firmware_vars = required_path("VMTEST_OVMF_VARS");
    }
}

pub struct Scenario {
    pub vm: Box<dyn Machine>,
    // Dropped after the machine: it holds the disk.
    _work_dir: Option<tempfile::TempDir>,
}

/// The machine every scenario gets. Its disk is thrown away with it, so
/// nothing waits for the host's disk to confirm a flush. It has the plain
/// video card: no scenario on an installed system looks at a picture, and
/// the session starts without one.
fn usual_spec(name: &str, directory: &Path) -> MachineSpec {
    let mut spec = MachineSpec::new(name, directory);
    spec.disk_gb = 32;
    spec.accelerated_3d = false;
    on_firmware(&mut spec, firmware());
    spec.qemu.no_kvm = env::var_os("VMTEST_NO_KVM").is_some();
    spec.qemu.volatile_disk = true;
    spec
}

/// Starts the machine from the live image.
fn start_live(mut spec: MachineSpec) -> (Box<dyn Machine>, Agent) {
    spec.image = Some(required_path("VMTEST_ISO"));
    let mut vm = machine(Hypervisor::Qemu, spec);
    vm.start().expect("QEMU starts and answers on QMP");
    let mut agent = agent_of(vm.as_mut(), "the live system");
    // An installer built from the working copy replaces the image's own, so
    // that a fix can be tried without building an image around it.
    if let Some(installer) = env::var_os("VMTEST_INSTALLER") {
        let binary = fs::read(&installer).expect("the installer binary is readable");
        agent
            .write_file("/usr/local/bin/rachi-install", &binary, 0o755)
            .expect("the installer is replaced in the live system");
    }
    (vm, agent)
}

fn work_dir() -> tempfile::TempDir {
    match env::var_os("VMTEST_WORK_DIR") {
        Some(parent) => tempfile::tempdir_in(parent),
        None => tempfile::tempdir(),
    }
    .unwrap()
}

/// A machine with an empty disk, booted from the live image.
pub fn live_machine(name: &str) -> (Scenario, Agent) {
    live_machine_of(name, |_| {})
}

/// The same, on a machine that differs from the usual one.
pub fn live_machine_of(name: &str, differ: impl FnOnce(&mut MachineSpec)) -> (Scenario, Agent) {
    let work_dir = work_dir();
    let mut spec = usual_spec(name, work_dir.path());
    differ(&mut spec);
    let (vm, agent) = start_live(spec);
    let scenario = Scenario {
        vm,
        _work_dir: Some(work_dir),
    };
    (scenario, agent)
}

/// The same, on the given firmware whatever the run is on: for a scenario
/// that is about one firmware.
pub fn live_machine_on(name: &str, firmware: FirmwareKind) -> (Scenario, Agent) {
    live_machine_of(name, |spec| on_firmware(spec, firmware))
}

/// The name of the saved state of a machine right after its installation.
pub const INSTALLED: &str = "installed";

/// What an installation was made from: another image or installer is
/// another installation.
fn installation_source() -> String {
    let installer = env::var_os("VMTEST_INSTALLER").map(PathBuf::from);
    format!(
        "{} {}",
        required_path("VMTEST_ISO").display(),
        installer.map_or("-".to_owned(), |path| path.display().to_string())
    )
}

/// A machine with the system installed and the guest agent planted in it,
/// switched off, its state saved as [`INSTALLED`].
///
/// With `VMTEST_INSTALLED=<directory>` the machine is kept there: the first
/// scenario that asks for it installs, the next ones go back to the saved
/// state instead of installing again. `after_install` looks at the live
/// system once the installer has finished; it is not called for a machine
/// that was kept.
pub fn installed_machine(
    name: &str,
    differ: impl FnOnce(&mut MachineSpec),
    after_install: impl FnOnce(&mut Agent, &str),
) -> Scenario {
    let (directory, work_dir) = match env::var_os("VMTEST_INSTALLED") {
        Some(kept) => (PathBuf::from(kept), None),
        None => {
            let work_dir = work_dir();
            (work_dir.path().to_owned(), Some(work_dir))
        }
    };
    fs::create_dir_all(&directory).expect("the directory of the installed machines is made");
    let record = directory.join(format!("{name}.{INSTALLED}"));
    let source = installation_source();
    let mut spec = usual_spec(name, &directory);
    differ(&mut spec);

    if fs::read_to_string(&record).is_ok_and(|kept| kept == source) {
        let mut vm = machine(Hypervisor::Qemu, spec);
        vm.power_off().expect("a machine left running is stopped");
        vm.restore(INSTALLED)
            .expect("the machine goes back to its installed state");
        return Scenario {
            vm,
            _work_dir: work_dir,
        };
    }

    let _ = fs::remove_file(&record);
    machine(Hypervisor::Qemu, spec.clone())
        .delete()
        .expect("what an unfinished installation left is removed");
    let started = Instant::now();
    let (mut vm, mut live) = start_live(spec);
    let (code, report) = shell(&mut live, &install_command(vm.as_ref()), INSTALL_LIMIT);
    println!("{report}");
    assert_eq!(code, Some(0), "the installation failed");
    after_install(&mut live, &report);
    plant_agent(&mut live);
    live.poweroff()
        .expect("the live system acknowledges the power-off");
    vm.wait_off(Duration::from_secs(90))
        .expect("the live system powers off");
    vm.eject_image().expect("the medium is taken out");
    vm.snapshot(INSTALLED)
        .expect("the installed state is saved");
    fs::write(&record, source).expect("the installation is recorded");
    println!(
        "timing: installation of {name} took {} s",
        started.elapsed().as_secs()
    );
    Scenario {
        vm,
        _work_dir: work_dir,
    }
}

/// Starts the installed system and opens its disk.
pub fn boot(scenario: &mut Scenario) -> Agent {
    start_to_prompt(scenario);
    unlock(scenario.vm.as_mut(), QUESTIONS);
    agent_of(scenario.vm.as_mut(), "the installed system")
}

/// Puts a machine that is off back into its installed state.
pub fn restore_installed(scenario: &mut Scenario) {
    scenario
        .vm
        .restore(INSTALLED)
        .expect("the machine goes back to its installed state");
}

pub fn agent_of(vm: &mut dyn Machine, what: &str) -> Agent {
    match vm.agent(Duration::from_secs(300)) {
        Ok(agent) => agent,
        Err(error) => panic!(
            "the agent of {what} did not answer: {error}\nconsole tail:\n{}",
            console_tail(vm)
        ),
    }
}

pub fn console_tail(vm: &dyn Machine) -> String {
    let console = vm.console();
    let lines: Vec<&str> = console.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// Runs a shell snippet in the guest: its exit code and what it printed.
pub fn shell(agent: &mut Agent, script: &str, limit: Duration) -> (Option<i32>, String) {
    let mut request = ExecRequest::new(&["sh", "-c", script]);
    request.timeout = limit;
    let output = agent
        .exec_with(request)
        .expect("the agent runs the command");
    let printed = format!("{}{}", output.stdout_text(), output.stderr_text());
    (output.exit_code, printed.trim().to_owned())
}

/// What a snippet printed; it must succeed.
pub fn ask(agent: &mut Agent, script: &str) -> String {
    let (code, printed) = shell(agent, script, Duration::from_secs(60));
    assert_eq!(code, Some(0), "`{script}` failed:\n{printed}");
    printed
}

pub fn install_command(vm: &dyn Machine) -> String {
    format!("rachi-test-install {} --yes", vm.guest_disk())
}

/// Runs a snippet in the live system with the root of what was installed
/// mounted at [`INSTALLED_ROOT`]. For fixtures of the scenarios: the
/// installer knows nothing of them, and they come after it has finished.
pub fn in_installed_root(agent: &mut Agent, script: &str) {
    ask(
        agent,
        &format!(
            "set -e; \
             printf '{PASSPHRASE}' | cryptsetup open --key-file - /dev/disk/by-label/RACHI_ROOT fixture; \
             mkdir -p {INSTALLED_ROOT}; mount -o subvol=@ /dev/mapper/fixture {INSTALLED_ROOT}; \
             {script}; \
             umount {INSTALLED_ROOT}; cryptsetup close fixture"
        ),
    );
}

/// Where [`in_installed_root`] mounts the installed system.
pub const INSTALLED_ROOT: &str = "/mnt/fixture";

/// The installed system gets the guest agent, so that it can be asked what
/// happened after it boots.
pub fn plant_agent(agent: &mut Agent) {
    in_installed_root(
        agent,
        &format!(
            "install -D -m 0755 /usr/local/bin/rachi-testagent {INSTALLED_ROOT}/usr/local/bin/rachi-testagent; \
             cp /etc/systemd/system/rachi-testagent.service {INSTALLED_ROOT}/etc/systemd/system/; \
             ln -sf ../rachi-testagent.service \
                 {INSTALLED_ROOT}/etc/systemd/system/multi-user.target.wants/rachi-testagent.service"
        ),
    );
}

pub fn wait_for_console(
    vm: &dyn Machine,
    what: &str,
    limit: Duration,
    seen: impl Fn(&str) -> bool,
) {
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
pub fn unlock(vm: &mut dyn Machine, tries: usize) -> usize {
    match disk_prompt::unlock(vm, PASSPHRASE, tries) {
        Ok(refused) => refused,
        Err(error) => panic!("{error}; console tail:\n{}", console_tail(vm)),
    }
}

/// Powers the live system off, takes the medium out and starts the disk, up
/// to the passphrase prompt.
pub fn reboot_to_prompt(scenario: &mut Scenario, mut live: Agent) {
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
pub fn start_to_prompt(scenario: &mut Scenario) {
    let vm = scenario.vm.as_mut();
    vm.start().expect("the machine starts from its disk");
    wait_for_console(
        vm,
        "the passphrase prompt",
        Duration::from_secs(120),
        |console| console.contains(PROMPT),
    );
}

pub fn power_off(scenario: &mut Scenario, mut agent: Agent) {
    agent
        .poweroff()
        .expect("the installed system acknowledges the power-off");
    scenario
        .vm
        .wait_off(Duration::from_secs(90))
        .expect("the installed system powers off");
}

/// A firmware variable that is one byte, as the system reads it.
pub fn firmware_flag(agent: &mut Agent, name: &str) -> String {
    ask(
        agent,
        &format!(
            "od -An -tu1 -j4 -N1 /sys/firmware/efi/efivars/{name}-8be4df61-93ca-11d2-aa0d-00e098032b8c | xargs"
        ),
    )
}
