//! `rachi-vm`: test machines in QEMU or VirtualBox. Wiring only: the machine
//! itself is `rachi_vmtest::Machine`, made by its factory for the hypervisor
//! that was asked for.

mod errors;
mod remembered;

use std::fs::OpenOptions;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use rachi_agent::{
    AgentError, DryRunFlag, OutputFlags, Report, emit, errors_schema, output_schema,
};
use rachi_vmtest::{ExecRequest, FirmwareKind, Hypervisor, Machine, MachineSpec, VmError, machine};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

const KVM_DEVICE: &str = "/dev/kvm";
const FIRMWARE_CODE: &str = "OVMF_CODE.4m.fd";
const FIRMWARE_CODE_SECURE_BOOT: &str = "OVMF_CODE.secboot.4m.fd";
const FIRMWARE_VARS: &str = "OVMF_VARS.4m.fd";
const AGENT_LIMIT: Duration = Duration::from_secs(300);

#[derive(Parser)]
#[command(
    name = "rachi-vm",
    version,
    about = "Test machines in QEMU or VirtualBox"
)]
struct Cli {
    #[command(flatten)]
    output: OutputFlags,
    #[command(flatten)]
    dry_run: DryRunFlag,
    /// What runs the machine
    #[arg(
        long,
        global = true,
        value_enum,
        env = "RACHI_VM_HYPERVISOR",
        default_value = "qemu"
    )]
    hypervisor: Kind,
    /// Name of the machine
    #[arg(long, global = true, default_value = "rachios-test")]
    name: String,
    /// Directory the machines live in; the machine's own folder is <dir>/<name>
    #[arg(long, global = true, env = "RACHI_VM_DIR")]
    dir: Option<PathBuf>,
    /// What starts the machine (uefi unless the machine was made with another).
    /// A machine keeps the firmware it was first started with; a later command
    /// need not say it, and another one is refused
    #[arg(long, global = true, value_enum, env = "RACHI_VM_FIRMWARE")]
    firmware: Option<Firmware>,
    /// QEMU with UEFI only: the directory with the firmware (OVMF_CODE.4m.fd,
    /// OVMF_CODE.secboot.4m.fd, OVMF_VARS.4m.fd)
    #[arg(long, global = true, env = "RACHI_VM_FIRMWARE_DIR")]
    firmware_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Qemu,
    Virtualbox,
}

impl From<Kind> for Hypervisor {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Qemu => Hypervisor::Qemu,
            Kind::Virtualbox => Hypervisor::VirtualBox,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Firmware {
    Uefi,
    /// UEFI that checks what it starts; a new machine is in Setup Mode
    UefiSecureBoot,
    /// The legacy BIOS: SeaBIOS in QEMU
    Bios,
}

impl From<Firmware> for FirmwareKind {
    fn from(firmware: Firmware) -> Self {
        match firmware {
            Firmware::Uefi => FirmwareKind::Uefi,
            Firmware::UefiSecureBoot => FirmwareKind::UefiSecureBoot,
            Firmware::Bios => FirmwareKind::Bios,
        }
    }
}

/// What the machine is made of. Read when it is first started.
#[derive(Args, Clone)]
struct Hardware {
    /// Image to put into the drive (an .iso); it stays there until `eject`
    #[arg(long)]
    image: Option<PathBuf>,
    /// A raw image file of the host to attach as a second disk, read-only: never
    /// written or copied, left when the machine is deleted. The guest finds it
    /// at the path `guest_read_only_disk` names. QEMU only; the machine keeps it
    #[arg(long)]
    read_only_disk: Option<PathBuf>,
    /// Show the machine in a window
    #[arg(long)]
    window: bool,
    #[arg(long, default_value_t = 4096)]
    memory_mb: u32,
    #[arg(long, default_value_t = 4)]
    cpus: u32,
    /// Size of the disk made on first start
    #[arg(long, default_value_t = 64)]
    disk_gb: u32,
}

#[derive(Subcommand)]
enum Command {
    /// Start the machine; it and its disk are made first if they are missing
    Start {
        #[command(flatten)]
        hardware: Hardware,
    },
    /// Cut the machine's power
    Stop,
    /// Say whether the machine is running
    Status,
    /// Take the image out of the drive: the next start boots the disk
    Eject,
    /// Save what is on the machine's screen as a PNG
    Screenshot { file: PathBuf },
    /// Press keys together, by name: meta_l t
    Press {
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Type on the machine's keyboard
    Type {
        /// The text to type
        text: Option<String>,
        /// Type a file's content instead: for passphrases
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Press Enter afterwards
        #[arg(long)]
        enter: bool,
    },
    /// Show the last lines of the guest's serial console
    Console {
        #[arg(long, default_value_t = 40)]
        lines: usize,
    },
    /// Wait until the guest has printed a text on its serial console
    Wait {
        #[arg(long, default_value = "Graphical Interface")]
        expect: String,
        #[arg(long, default_value_t = 300)]
        seconds: u64,
    },
    /// Run a command in the guest through its agent (test images)
    Exec {
        #[arg(required = true, last = true)]
        argv: Vec<String>,
        /// How long the command may run
        #[arg(long, default_value_t = 600)]
        seconds: u64,
    },
    /// Copy a file into the guest through its agent (test images)
    Put {
        /// The file on this side
        file: PathBuf,
        /// Where it goes in the guest
        guest_path: String,
        /// Its permission bits, octal
        #[arg(long, default_value = "644", value_parser = octal)]
        mode: u32,
    },
    /// Copy a file out of the guest through its agent (test images)
    Get {
        /// The file in the guest
        guest_path: String,
        /// Where it goes on this side
        file: PathBuf,
    },
    /// Save the machine's state under a name
    Snapshot { label: String },
    /// Go back to a saved state; the machine must be off
    Restore { label: String },
    /// Start, wait for a text on the console, take a screenshot, power off
    Check {
        #[command(flatten)]
        hardware: Hardware,
        #[arg(long, default_value = "Graphical Interface")]
        expect: String,
        #[arg(long, default_value_t = 300)]
        seconds: u64,
        /// Seconds to let the session draw before the screenshot
        #[arg(long, default_value_t = 30)]
        settle: u64,
        /// Where to save the screenshot
        #[arg(long)]
        screenshot: Option<PathBuf>,
        /// Leave the machine running afterwards
        #[arg(long)]
        keep_running: bool,
    },
    /// Delete the machine with its disk and snapshots
    Delete,
    /// Print the JSON Schema of the output, or of the error ids
    Schema {
        #[arg(value_enum)]
        name: SchemaName,
    },
}

fn octal(text: &str) -> Result<u32, String> {
    u32::from_str_radix(text, 8)
        .map_err(|error| format!("`{text}` is not an octal number: {error}"))
}

#[derive(Clone, Copy, ValueEnum)]
enum SchemaName {
    Errors,
    Output,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
struct VmOutput {
    machine: String,
    hypervisor: String,
    /// With `--dry-run` nothing was run.
    dry_run: bool,
    /// The hypervisor's own commands a start comes down to; filled by `--dry-run`.
    commands: Vec<String>,
    /// Whether the machine is running, when the command asks.
    running: Option<bool>,
    /// The machine's disk as the guest sees it.
    guest_disk: String,
    /// The read-only disk as the guest sees it, when the machine has one.
    guest_read_only_disk: Option<String>,
    /// A file the command wrote: a screenshot.
    file: Option<String>,
    /// Text the command read: the console's tail, a guest command's output.
    text: Option<String>,
}

fn spec(cli: &Cli, hardware: Option<&Hardware>) -> Result<MachineSpec, AgentError> {
    let directory = cli.dir.clone().ok_or_else(|| {
        AgentError::new(
            errors::DIRECTORY_REQUIRED,
            "say where the machines live: --dir <dir> or RACHI_VM_DIR",
        )
    })?;
    let mut spec = MachineSpec::new(&cli.name, directory);
    // The tool ends, the machine goes on.
    spec.detached = true;
    if let Some(hardware) = hardware {
        spec.image.clone_from(&hardware.image);
        spec.read_only_disk.clone_from(&hardware.read_only_disk);
        spec.window = hardware.window;
        spec.memory_mb = hardware.memory_mb;
        spec.cpus = hardware.cpus;
        spec.disk_gb = hardware.disk_gb;
    }
    spec.firmware = remembered::firmware(
        &spec.directory.join(&cli.name),
        cli.firmware.map(FirmwareKind::from),
    )?;
    if matches!(cli.hypervisor, Kind::Qemu) {
        if spec.firmware.is_uefi() {
            let firmware = cli.firmware_dir.clone().ok_or_else(|| {
                AgentError::new(
                    errors::FIRMWARE_REQUIRED,
                    "say where the UEFI firmware is: --firmware-dir <dir> or RACHI_VM_FIRMWARE_DIR",
                )
            })?;
            let code = match spec.firmware {
                FirmwareKind::UefiSecureBoot => FIRMWARE_CODE_SECURE_BOOT,
                _ => FIRMWARE_CODE,
            };
            spec.qemu.firmware_code = firmware.join(code);
            spec.qemu.firmware_vars = firmware.join(FIRMWARE_VARS);
        }
        spec.qemu.no_kvm = OpenOptions::new().write(true).open(KVM_DEVICE).is_err();
    }
    Ok(spec)
}

fn tail(content: &str, lines: usize) -> String {
    let all: Vec<&str> = content.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Polls the console until it holds `expect`.
fn wait_for_text(
    target: &dyn Machine,
    expect: &str,
    seconds: u64,
    pause: &mut dyn FnMut(Duration),
) -> Result<u64, AgentError> {
    let started = Instant::now();
    let mut polls = 0_u64;
    loop {
        let console = target.console();
        if console.contains(expect) {
            return Ok(started.elapsed().as_secs());
        }
        if polls >= seconds {
            return Err(AgentError::new(
                errors::TIMED_OUT,
                format!("the console did not print `{expect}` within {seconds} s"),
            )
            .detail("expected", expect)
            .detail("seconds", seconds)
            .detail("console_tail", tail(&console, 20)));
        }
        polls += 1;
        pause(Duration::from_secs(1));
    }
}

struct Done {
    text: String,
    output: VmOutput,
}

fn done(text: impl Into<String>) -> Done {
    Done {
        text: text.into(),
        output: VmOutput::default(),
    }
}

fn typed_text(text: Option<&String>, file: Option<&PathBuf>) -> Result<Option<String>, AgentError> {
    match (text, file) {
        (Some(value), _) => Ok(Some(value.clone())),
        (None, Some(path)) => std::fs::read_to_string(path)
            .map(|content| Some(content.trim_end_matches('\n').to_owned()))
            .map_err(|error| {
                AgentError::invalid_input(format!("{}: {error}", path.display()))
                    .detail("argument", "file")
            }),
        (None, None) => Ok(None),
    }
}

fn act(
    cli: &Cli,
    target: &mut dyn Machine,
    pause: &mut dyn FnMut(Duration),
) -> Result<Done, AgentError> {
    let name = cli.name.as_str();
    let kind = target.hypervisor().name();
    let vm = |error: VmError| errors::from_vm(kind, error);
    match &cli.command {
        Command::Start { .. } => {
            target.start().map_err(vm)?;
            Ok(done(format!("Started {name}.")))
        }
        Command::Stop => {
            target.power_off().map_err(vm)?;
            Ok(done(format!("{name} is off.")))
        }
        Command::Status => {
            let running = target.is_running().map_err(vm)?;
            let mut result = done(format!(
                "{name} is {}.",
                if running { "running" } else { "off" }
            ));
            result.output.running = Some(running);
            Ok(result)
        }
        Command::Eject => {
            target.eject_image().map_err(vm)?;
            Ok(done(format!(
                "The drive of {name} is empty: it boots from its disk next."
            )))
        }
        Command::Screenshot { file } => {
            let file = std::path::absolute(file).unwrap_or_else(|_| file.clone());
            target.screenshot(&file).map_err(vm)?;
            let mut result = done(format!("Screenshot of {name}: {}", file.display()));
            result.output.file = Some(file.to_string_lossy().into_owned());
            Ok(result)
        }
        Command::Press { keys } => {
            let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
            target.press(&keys).map_err(vm)?;
            Ok(done(format!("Pressed {} in {name}.", keys.join("+"))))
        }
        Command::Type { text, file, enter } => {
            if let Some(text) = typed_text(text.as_ref(), file.as_ref())? {
                target.type_text(&text).map_err(vm)?;
            }
            if *enter {
                target.press(&["ret"]).map_err(vm)?;
            }
            Ok(done(format!("Typed into {name}.")))
        }
        Command::Console { lines } => {
            let mut result = done(format!("Console of {name}:"));
            result.output.text = Some(tail(&target.console(), *lines));
            Ok(result)
        }
        Command::Wait { expect, seconds } => {
            let waited = wait_for_text(target, expect, *seconds, pause)?;
            Ok(done(format!("{name} printed `{expect}` after {waited} s.")))
        }
        Command::Exec { argv, seconds } => {
            let mut agent = target.agent(AGENT_LIMIT).map_err(vm)?;
            let parts: Vec<&str> = argv.iter().map(String::as_str).collect();
            let mut request = ExecRequest::new(&parts);
            request.timeout = Duration::from_secs(*seconds);
            let ran = agent.exec_with(request).map_err(vm)?;
            if !ran.success() {
                let mut error = AgentError::new(
                    errors::GUEST_COMMAND_FAILED,
                    format!(
                        "`{}` failed in {name}: {}",
                        ran.command,
                        ran.stderr_text().trim()
                    ),
                )
                .detail("stdout", ran.stdout_text())
                .detail("stderr", ran.stderr_text());
                if let Some(code) = ran.exit_code {
                    error = error.detail("exit_code", code);
                }
                return Err(error);
            }
            let mut result = done(format!("Ran in {name}:"));
            result.output.text = Some(ran.stdout_text().trim_end().to_owned());
            Ok(result)
        }
        Command::Put {
            file,
            guest_path,
            mode,
        } => {
            let content = std::fs::read(file).map_err(|error| {
                AgentError::invalid_input(format!("{}: {error}", file.display()))
                    .detail("argument", "file")
            })?;
            let mut agent = target.agent(AGENT_LIMIT).map_err(vm)?;
            agent.write_file(guest_path, &content, *mode).map_err(vm)?;
            Ok(done(format!(
                "Copied {} into {name} as {guest_path}.",
                file.display()
            )))
        }
        Command::Get { guest_path, file } => {
            let mut agent = target.agent(AGENT_LIMIT).map_err(vm)?;
            let content = agent.read_file(guest_path).map_err(vm)?;
            std::fs::write(file, content).map_err(|error| {
                AgentError::invalid_input(format!("{}: {error}", file.display()))
                    .detail("argument", "file")
            })?;
            let mut result = done(format!(
                "Copied {guest_path} of {name} to {}.",
                file.display()
            ));
            result.output.file = Some(file.to_string_lossy().into_owned());
            Ok(result)
        }
        Command::Snapshot { label } => {
            target.snapshot(label).map_err(vm)?;
            Ok(done(format!("Snapshot `{label}` of {name} taken.")))
        }
        Command::Restore { label } => {
            target.restore(label).map_err(vm)?;
            Ok(done(format!("{name} is back at snapshot `{label}`.")))
        }
        Command::Check {
            expect,
            seconds,
            settle,
            screenshot,
            keep_running,
            ..
        } => {
            target.start().map_err(vm)?;
            let waited = match wait_for_text(target, expect, *seconds, pause) {
                Ok(waited) => waited,
                Err(error) => {
                    if !keep_running {
                        let _ = target.power_off();
                    }
                    return Err(error);
                }
            };
            let mut result = done(format!("{name} printed `{expect}` after {waited} s."));
            if let Some(file) = screenshot {
                pause(Duration::from_secs(*settle));
                let file = std::path::absolute(file).unwrap_or_else(|_| file.clone());
                target.screenshot(&file).map_err(vm)?;
                result.output.file = Some(file.to_string_lossy().into_owned());
            }
            if !keep_running {
                target.power_off().map_err(vm)?;
            }
            Ok(result)
        }
        Command::Delete => {
            target.delete().map_err(vm)?;
            Ok(done(format!("Deleted {name} with its disk.")))
        }
        Command::Schema { .. } => unreachable!("handled before a machine is made"),
    }
}

fn run(cli: &Cli) -> Result<Report<VmOutput>, AgentError> {
    let hardware = match &cli.command {
        Command::Start { hardware } | Command::Check { hardware, .. } => Some(hardware),
        _ => None,
    };
    let spec = spec(cli, hardware)?;
    let (folder, firmware) = (spec.directory.join(&cli.name), spec.firmware);
    let mut target = machine(cli.hypervisor.into(), spec);
    let dry_run = cli.dry_run.dry_run;
    let mut result = if dry_run {
        let mut planned = done("Nothing is run.");
        if hardware.is_some() {
            planned.output.commands = target.plan();
            let mut lines = vec!["Would run:".to_owned()];
            lines.extend(
                planned
                    .output
                    .commands
                    .iter()
                    .map(|command| format!("  {command}")),
            );
            planned.text = lines.join("\n");
        }
        planned
    } else {
        let acted = act(cli, target.as_mut(), &mut sleep)?;
        if hardware.is_some() {
            remembered::remember_firmware(&folder, firmware)?;
        }
        acted
    };
    result.output.machine.clone_from(&cli.name);
    result.output.hypervisor = target.hypervisor().name().to_owned();
    result.output.guest_disk = target.guest_disk().to_owned();
    result.output.guest_read_only_disk = target.guest_read_only_disk().map(str::to_owned);
    result.output.dry_run = dry_run;
    let mut text = result.text;
    if let Some(shown) = &result.output.text {
        text = format!("{text}\n{shown}");
    }
    Ok(Report::ok(result.output, text))
}

fn main() -> ExitCode {
    let cli = match rachi_agent::parse::<Cli>() {
        Ok(cli) => cli,
        Err(code) => return code.into(),
    };
    let code = match &cli.command {
        Command::Schema { name } => {
            let document = match name {
                SchemaName::Errors => errors_schema(&errors::catalog()),
                SchemaName::Output => output_schema::<VmOutput>(),
            };
            let printed: Result<Report<Value>, AgentError> = Ok(Report::ok(document, ""));
            emit(printed, true)
        }
        _ => emit(run(&cli), cli.output.json),
    };
    code.into()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rachi_vmtest::Agent;

    use super::*;

    /// A machine whose console grows by one line with every poll.
    struct Scripted {
        lines: Vec<&'static str>,
        polls: std::cell::Cell<usize>,
        actions: Vec<String>,
    }

    impl Scripted {
        fn new(lines: &[&'static str]) -> Self {
            Self {
                lines: lines.to_vec(),
                polls: std::cell::Cell::new(0),
                actions: Vec::new(),
            }
        }

        fn note(&mut self, action: &str) -> rachi_vmtest::Result<()> {
            self.actions.push(action.to_owned());
            Ok(())
        }
    }

    impl Machine for Scripted {
        fn hypervisor(&self) -> Hypervisor {
            Hypervisor::Qemu
        }
        fn plan(&self) -> Vec<String> {
            vec!["start".to_owned()]
        }
        fn start(&mut self) -> rachi_vmtest::Result<()> {
            self.note("start")
        }
        fn is_running(&mut self) -> rachi_vmtest::Result<bool> {
            Ok(true)
        }
        fn power_off(&mut self) -> rachi_vmtest::Result<()> {
            self.note("power_off")
        }
        fn wait_off(&mut self, _timeout: Duration) -> rachi_vmtest::Result<()> {
            Ok(())
        }
        fn eject_image(&mut self) -> rachi_vmtest::Result<()> {
            self.note("eject")
        }
        fn guest_disk(&self) -> &'static str {
            "disk"
        }
        fn guest_read_only_disk(&self) -> Option<&'static str> {
            None
        }
        fn agent(&mut self, _timeout: Duration) -> rachi_vmtest::Result<Agent> {
            Err(VmError::Unsupported("no agent".into()))
        }
        fn console(&self) -> String {
            let seen = self.polls.get() + 1;
            self.polls.set(seen);
            self.lines[..seen.min(self.lines.len())].join("\n")
        }
        fn screenshot(&mut self, _file: &Path) -> rachi_vmtest::Result<()> {
            self.note("screenshot")
        }
        fn press(&mut self, keys: &[&str]) -> rachi_vmtest::Result<()> {
            self.note(&format!("press {}", keys.join("+")))
        }
        fn type_text(&mut self, _text: &str) -> rachi_vmtest::Result<()> {
            self.note("type")
        }
        fn snapshot(&mut self, _label: &str) -> rachi_vmtest::Result<()> {
            self.note("snapshot")
        }
        fn restore(&mut self, _label: &str) -> rachi_vmtest::Result<()> {
            self.note("restore")
        }
        fn delete(&mut self) -> rachi_vmtest::Result<()> {
            self.note("delete")
        }
    }

    fn cli(arguments: &[&str]) -> Cli {
        let mut all = vec!["rachi-vm", "--dir", "machines"];
        all.extend_from_slice(arguments);
        Cli::parse_from(all)
    }

    #[test]
    fn a_check_starts_waits_takes_the_picture_and_powers_off() {
        let mut target = Scripted::new(&["booting", "Reached target Graphical Interface"]);
        let mut pauses = Vec::new();
        let request = cli(&["check", "--screenshot", "screen.png", "--settle", "7"]);
        let result = act(&request, &mut target, &mut |pause| {
            pauses.push(pause.as_secs())
        })
        .unwrap();
        assert_eq!(target.actions, ["start", "screenshot", "power_off"]);
        assert_eq!(pauses, [1, 7]);
        assert!(result.output.file.unwrap().ends_with("/screen.png"));
    }

    #[test]
    fn a_check_that_times_out_powers_off_and_shows_the_console() {
        let mut target = Scripted::new(&["booting", "emergency shell"]);
        let request = cli(&["check", "--seconds", "3"]);
        let error = act(&request, &mut target, &mut |_| {}).err().unwrap();
        assert_eq!(error.id(), "vm.timed_out");
        assert_eq!(error.details()["console_tail"], "booting\nemergency shell");
        assert_eq!(target.actions, ["start", "power_off"]);
    }

    #[test]
    fn typing_with_enter_presses_the_return_key() {
        let mut target = Scripted::new(&[]);
        act(
            &cli(&["type", "hello", "--enter"]),
            &mut target,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(target.actions, ["type", "press ret"]);
    }

    #[test]
    fn what_a_hypervisor_cannot_do_is_its_own_error() {
        let mut target = Scripted::new(&[]);
        let error = act(&cli(&["exec", "--", "true"]), &mut target, &mut |_| {})
            .err()
            .unwrap();
        assert_eq!(error.id(), "vm.unsupported");
    }

    #[test]
    fn a_dry_run_of_a_start_lists_the_hypervisors_commands() {
        let request = cli(&[
            "--hypervisor",
            "virtualbox",
            "--dry-run",
            "start",
            "--image",
            "live.iso",
        ]);
        let report = run(&request).unwrap();
        let commands = &report.data.commands;
        assert!(commands[0].starts_with("VBoxManage createvm --name rachios-test"));
        assert!(
            commands
                .last()
                .unwrap()
                .starts_with("VBoxManage startvm rachios-test")
        );
        assert!(report.data.dry_run);
    }

    #[test]
    fn qemu_needs_to_be_told_where_the_firmware_is() {
        let mut request = cli(&["status"]);
        request.firmware_dir = None;
        let error = run(&request).err().unwrap();
        assert_eq!(error.id(), "vm.firmware_required");
    }

    fn planned_start(arguments: &[&str]) -> String {
        let mut request = cli(arguments);
        request.firmware_dir = Some("firmware".into());
        run(&request).unwrap().data.commands.join("\n")
    }

    #[test]
    fn the_firmware_is_uefi_unless_another_is_asked_for() {
        let usual = planned_start(&["--dry-run", "start"]);
        assert!(usual.contains("if=pflash,format=raw,readonly=on,file=firmware/OVMF_CODE.4m.fd"));
        assert!(!usual.contains("smm=on"));

        let checking = planned_start(&["--firmware", "uefi-secure-boot", "--dry-run", "start"]);
        assert!(checking.contains("file=firmware/OVMF_CODE.secboot.4m.fd"));
        assert!(checking.contains("smm=on"));
    }

    #[test]
    fn a_bios_machine_needs_no_firmware_directory() {
        let mut request = cli(&["--dry-run", "start", "--firmware", "bios"]);
        request.firmware_dir = None;
        let commands = run(&request).unwrap().data.commands.join("\n");
        assert!(commands.contains("qemu-system-x86_64"));
        assert!(!commands.contains("pflash"));
    }

    #[test]
    fn a_read_only_disk_is_offered_at_its_stable_path() {
        let request = cli(&["--dry-run", "start", "--read-only-disk", "fixtures.img"]);
        let mut request = request;
        request.firmware_dir = Some("firmware".into());
        let report = run(&request).unwrap();
        let commands = report.data.commands.join("\n");
        assert!(commands.contains("/fixtures.img,if=none,id=fixtures,format=raw,readonly=on"));
        assert_eq!(
            report.data.guest_read_only_disk.as_deref(),
            Some("/dev/disk/by-id/virtio-fixtures")
        );
        assert_eq!(report.data.guest_disk, "/dev/disk/by-id/virtio-target");

        let plain = planned_start(&["--dry-run", "start"]);
        assert!(!plain.contains("fixtures"));
    }

    #[test]
    fn virtualbox_has_no_path_for_a_read_only_disk() {
        let request = cli(&["--hypervisor", "virtualbox", "--dry-run", "status"]);
        assert_eq!(run(&request).unwrap().data.guest_read_only_disk, None);
    }

    #[test]
    fn a_later_command_uses_the_firmware_of_the_machines_folder() {
        let machines = tempfile::tempdir().unwrap();
        let folder = machines.path().join("rachios-test");
        std::fs::create_dir(&folder).unwrap();
        remembered::remember_firmware(&folder, FirmwareKind::Bios).unwrap();
        let directory = machines.path().to_string_lossy().into_owned();

        let mut later = Cli::parse_from(["rachi-vm", "--dir", &directory, "--dry-run", "start"]);
        later.firmware_dir = None;
        assert!(
            !run(&later)
                .unwrap()
                .data
                .commands
                .join("\n")
                .contains("pflash")
        );

        let mut contradicting = Cli::parse_from([
            "rachi-vm",
            "--dir",
            &directory,
            "--firmware",
            "uefi",
            "--dry-run",
            "start",
        ]);
        contradicting.firmware_dir = Some("firmware".into());
        assert_eq!(
            run(&contradicting).err().unwrap().id(),
            "vm.firmware_mismatch"
        );
    }

    #[test]
    fn the_error_ids_are_the_published_ones() {
        insta::assert_json_snapshot!(errors_schema(&errors::catalog()));
    }

    #[test]
    fn the_command_line_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
