//! What can be done with a test machine, as `VBoxManage` commands.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rachi_agent::{AgentError, Report};
use schemars::JsonSchema;
use serde::Serialize;

use crate::errors;
use crate::runner::Runner;

const DISK_CONTROLLER: &str = "SATA";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct VboxOutput {
    pub machine: String,
    /// The VBoxManage commands, in order. With `--dry-run` none of them ran.
    pub commands: Vec<String>,
    pub dry_run: bool,
    /// State of the machine, when the command asks for it.
    pub state: Option<String>,
    /// A file the command wrote or read: a screenshot, the console log.
    pub file: Option<String>,
    /// Text the command read: the console's tail, the list of snapshots.
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    /// Where the machine's folder is created.
    pub directory: PathBuf,
    pub image: Option<PathBuf>,
    pub memory_mb: u32,
    pub cpus: u32,
    pub disk_gb: u32,
    pub accelerate_3d: bool,
}

/// Files of a machine, by convention under `<directory>/<name>/`.
pub struct Files {
    folder: PathBuf,
}

impl Files {
    pub fn new(directory: &Path, name: &str) -> Self {
        Self {
            folder: directory.join(name),
        }
    }

    pub fn disk(&self) -> PathBuf {
        self.folder.join("disk.vdi")
    }

    /// Everything the guest writes to its first serial port.
    pub fn console(&self) -> PathBuf {
        self.folder.join("console.log")
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn call(runner: &mut dyn Runner, arguments: &[&str]) -> Result<String, AgentError> {
    let owned: Vec<String> = arguments
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect();
    runner.run(&owned)
}

fn finish(
    runner: &dyn Runner,
    machine: &str,
    mut output: VboxOutput,
    done: &str,
) -> Report<VboxOutput> {
    output.machine = machine.to_owned();
    output.commands = runner.commands().to_vec();
    output.dry_run = !runner.is_real();
    let mut lines = Vec::new();
    if output.dry_run {
        lines.push("Would run:".to_owned());
        lines.extend(output.commands.iter().map(|command| format!("  {command}")));
    } else {
        lines.push(done.to_owned());
    }
    if let Some(shown) = &output.text {
        lines.push(shown.clone());
    }
    let rendered = lines.join("\n");
    Report::ok(output, rendered)
}

/// A machine close to a modern laptop: UEFI, a SATA SSD, a 3D-capable
/// display adapter, a USB tablet, NAT networking, the first serial port
/// written to a file.
pub fn create(runner: &mut dyn Runner, spec: &Spec) -> Result<Report<VboxOutput>, AgentError> {
    let name = spec.name.as_str();
    let files = Files::new(&spec.directory, name);
    let disk = text(&files.disk());
    let console = text(&files.console());
    let directory = text(&spec.directory);
    let (memory, cpus, megabytes) = (
        spec.memory_mb.to_string(),
        spec.cpus.to_string(),
        (u64::from(spec.disk_gb) * 1024).to_string(),
    );
    let acceleration = if spec.accelerate_3d { "on" } else { "off" };

    call(
        runner,
        &[
            "createvm",
            "--name",
            name,
            "--ostype",
            "ArchLinux_64",
            "--basefolder",
            &directory,
            "--register",
        ],
    )?;
    call(
        runner,
        &[
            "modifyvm",
            name,
            "--memory",
            &memory,
            "--cpus",
            &cpus,
            "--firmware",
            "efi",
            "--ioapic",
            "on",
            "--rtc-use-utc",
            "on",
            "--graphicscontroller",
            "vmsvga",
            "--vram",
            "128",
            "--accelerate-3d",
            acceleration,
            "--mouse",
            "usbtablet",
            "--usb-xhci",
            "on",
            "--audio-enabled",
            "off",
            "--nic1",
            "nat",
            "--uart1",
            "0x3F8",
            "4",
            "--uart-mode1",
            "file",
            &console,
            "--boot1",
            "dvd",
            "--boot2",
            "disk",
            "--boot3",
            "none",
            "--boot4",
            "none",
        ],
    )?;
    call(
        runner,
        &[
            "createmedium",
            "disk",
            "--filename",
            &disk,
            "--size",
            &megabytes,
            "--format",
            "VDI",
        ],
    )?;
    call(
        runner,
        &[
            "storagectl",
            name,
            "--name",
            DISK_CONTROLLER,
            "--add",
            "sata",
            "--portcount",
            "2",
        ],
    )?;
    call(
        runner,
        &[
            "storageattach",
            name,
            "--storagectl",
            DISK_CONTROLLER,
            "--port",
            "0",
            "--device",
            "0",
            "--type",
            "hdd",
            "--medium",
            &disk,
            "--nonrotational",
            "on",
            "--discard",
            "on",
        ],
    )?;
    if let Some(image) = &spec.image {
        insert_image(runner, name, image)?;
    }
    let output = VboxOutput {
        file: Some(disk),
        ..VboxOutput::default()
    };
    Ok(finish(
        runner,
        name,
        output,
        &format!("Created {name} in {directory}."),
    ))
}

fn insert_image(runner: &mut dyn Runner, name: &str, image: &Path) -> Result<(), AgentError> {
    call(
        runner,
        &[
            "storageattach",
            name,
            "--storagectl",
            DISK_CONTROLLER,
            "--port",
            "1",
            "--device",
            "0",
            "--type",
            "dvddrive",
            "--medium",
            &text(image),
        ],
    )
    .map(drop)
}

/// Puts an image into the machine's drive, or takes it out so that the
/// machine boots from its disk.
pub fn image(
    runner: &mut dyn Runner,
    name: &str,
    image: Option<&Path>,
) -> Result<Report<VboxOutput>, AgentError> {
    let done = match image {
        Some(path) => {
            insert_image(runner, name, path)?;
            format!("{name} boots from {} next.", path.display())
        }
        None => {
            call(
                runner,
                &[
                    "storageattach",
                    name,
                    "--storagectl",
                    DISK_CONTROLLER,
                    "--port",
                    "1",
                    "--device",
                    "0",
                    "--type",
                    "dvddrive",
                    "--medium",
                    "emptydrive",
                ],
            )?;
            format!("The drive of {name} is empty: it boots from its disk next.")
        }
    };
    Ok(finish(runner, name, VboxOutput::default(), &done))
}

pub fn start(
    runner: &mut dyn Runner,
    name: &str,
    headless: bool,
) -> Result<Report<VboxOutput>, AgentError> {
    call(
        runner,
        &[
            "startvm",
            name,
            "--type",
            if headless { "headless" } else { "gui" },
        ],
    )?;
    Ok(finish(
        runner,
        name,
        VboxOutput::default(),
        &format!("Started {name}."),
    ))
}

/// Asks the guest to shut down, or cuts the power.
pub fn stop(
    runner: &mut dyn Runner,
    name: &str,
    force: bool,
) -> Result<Report<VboxOutput>, AgentError> {
    call(
        runner,
        &[
            "controlvm",
            name,
            if force { "poweroff" } else { "acpipowerbutton" },
        ],
    )?;
    let done = if force {
        format!("Powered {name} off.")
    } else {
        format!("Asked {name} to shut down.")
    };
    Ok(finish(runner, name, VboxOutput::default(), &done))
}

fn state(runner: &mut dyn Runner, name: &str) -> Result<Option<String>, AgentError> {
    let info = call(runner, &["showvminfo", name, "--machinereadable"])?;
    Ok(info
        .lines()
        .find_map(|line| line.strip_prefix("VMState="))
        .map(|value| value.trim().trim_matches('"').to_owned()))
}

pub fn status(runner: &mut dyn Runner, name: &str) -> Result<Report<VboxOutput>, AgentError> {
    let found = state(runner, name)?;
    let done = format!(
        "{name} is {}.",
        found.as_deref().unwrap_or("in an unknown state")
    );
    Ok(finish(
        runner,
        name,
        VboxOutput {
            state: found,
            ..VboxOutput::default()
        },
        &done,
    ))
}

pub fn screenshot(
    runner: &mut dyn Runner,
    name: &str,
    file: &Path,
) -> Result<Report<VboxOutput>, AgentError> {
    call(runner, &["controlvm", name, "screenshotpng", &text(file)])?;
    let output = VboxOutput {
        file: Some(text(file)),
        ..VboxOutput::default()
    };
    Ok(finish(
        runner,
        name,
        output,
        &format!("Screenshot of {name}: {}", file.display()),
    ))
}

/// What to type into the machine.
pub enum Typed<'a> {
    Text(&'a str),
    /// A file's content; for passphrases, which must not appear in a command line.
    File(&'a Path),
}

/// Types on the machine's keyboard, as at a disk passphrase prompt.
pub fn type_keys(
    runner: &mut dyn Runner,
    name: &str,
    typed: Option<Typed<'_>>,
    enter: bool,
) -> Result<Report<VboxOutput>, AgentError> {
    match typed {
        Some(Typed::Text(value)) => call(runner, &["controlvm", name, "keyboardputstring", value])?,
        Some(Typed::File(path)) => {
            call(runner, &["controlvm", name, "keyboardputfile", &text(path)])?
        }
        None => String::new(),
    };
    if enter {
        // Press and release of the Enter key.
        call(
            runner,
            &["controlvm", name, "keyboardputscancode", "1c", "9c"],
        )?;
    }
    Ok(finish(
        runner,
        name,
        VboxOutput::default(),
        &format!("Typed into {name}."),
    ))
}

/// Sends raw keyboard scancodes (set 1, hexadecimal): for key combinations
/// that are not text, such as a compositor's shortcut.
pub fn press(
    runner: &mut dyn Runner,
    name: &str,
    scancodes: &[String],
) -> Result<Report<VboxOutput>, AgentError> {
    let mut arguments = vec!["controlvm", name, "keyboardputscancode"];
    arguments.extend(scancodes.iter().map(String::as_str));
    call(runner, &arguments)?;
    Ok(finish(
        runner,
        name,
        VboxOutput::default(),
        &format!("Pressed keys in {name}."),
    ))
}

pub enum Snapshot<'a> {
    Take(&'a str),
    Restore(&'a str),
    List,
}

pub fn snapshot(
    runner: &mut dyn Runner,
    name: &str,
    action: Snapshot<'_>,
) -> Result<Report<VboxOutput>, AgentError> {
    let (listed, done) = match action {
        Snapshot::Take(label) => {
            call(runner, &["snapshot", name, "take", label])?;
            (None, format!("Snapshot `{label}` of {name} taken."))
        }
        Snapshot::Restore(label) => {
            call(runner, &["snapshot", name, "restore", label])?;
            (None, format!("{name} is back at snapshot `{label}`."))
        }
        Snapshot::List => {
            let listed = call(runner, &["snapshot", name, "list"])?;
            (
                Some(listed.trim_end().to_owned()),
                format!("Snapshots of {name}:"),
            )
        }
    };
    Ok(finish(
        runner,
        name,
        VboxOutput {
            text: listed,
            ..VboxOutput::default()
        },
        &done,
    ))
}

/// Removes the machine with its disk and snapshots.
pub fn delete(runner: &mut dyn Runner, name: &str) -> Result<Report<VboxOutput>, AgentError> {
    call(runner, &["unregistervm", name, "--delete"])?;
    Ok(finish(
        runner,
        name,
        VboxOutput::default(),
        &format!("Deleted {name} with its disk."),
    ))
}

fn tail(content: &str, lines: usize) -> String {
    let all: Vec<&str> = content.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn read_console(path: &Path) -> Result<String, AgentError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) => Err(AgentError::new(
            errors::FILE_FAILED,
            format!("{}: {error}", path.display()),
        )
        .detail("path", text(path))
        .detail("cause", error.to_string())),
    }
}

/// The last lines the guest wrote to its serial port.
pub fn console(
    runner: &dyn Runner,
    name: &str,
    file: &Path,
    lines: usize,
) -> Result<Report<VboxOutput>, AgentError> {
    let content = read_console(file)?;
    let output = VboxOutput {
        file: Some(text(file)),
        text: Some(tail(&content, lines)),
        ..VboxOutput::default()
    };
    Ok(finish(
        runner,
        name,
        output,
        &format!("Console of {name} ({}):", file.display()),
    ))
}

pub struct Check<'a> {
    pub name: &'a str,
    pub console: &'a Path,
    /// Text the guest must print on its serial console.
    pub expect: &'a str,
    pub seconds: u64,
    /// Seconds between the text appearing and the screenshot: the session
    /// needs time to draw after the console says it is up.
    pub settle: u64,
    pub headless: bool,
    pub screenshot: Option<&'a Path>,
    /// Leave the machine running after the check.
    pub keep_running: bool,
}

/// Starts the machine, waits until its console shows the expected text,
/// takes a screenshot and powers it off. `read` and `wait` are the outside
/// world: the console's content so far, and one second passing.
pub fn check(
    runner: &mut dyn Runner,
    request: &Check<'_>,
    read: &mut dyn FnMut(&Path) -> String,
    wait: &mut dyn FnMut(Duration),
) -> Result<Report<VboxOutput>, AgentError> {
    let name = request.name;
    call(
        runner,
        &[
            "startvm",
            name,
            "--type",
            if request.headless { "headless" } else { "gui" },
        ],
    )?;
    let mut seen = !runner.is_real();
    let mut content = String::new();
    let mut waited = 0;
    while !seen && waited < request.seconds {
        wait(Duration::from_secs(1));
        waited += 1;
        content = read(request.console);
        seen = content.contains(request.expect);
    }
    if seen && runner.is_real() && request.screenshot.is_some() {
        wait(Duration::from_secs(request.settle));
    }
    if let Some(file) = request.screenshot {
        call(runner, &["controlvm", name, "screenshotpng", &text(file)])?;
    }
    if !request.keep_running {
        call(runner, &["controlvm", name, "poweroff"])?;
    }
    if !seen {
        return Err(AgentError::new(
            errors::EXPECTATION_TIMED_OUT,
            format!(
                "{name} did not print `{}` on its console in {} s",
                request.expect, request.seconds
            ),
        )
        .detail("expected", request.expect)
        .detail("seconds", request.seconds)
        .detail("console_tail", tail(&content, 20)));
    }
    let output = VboxOutput {
        file: request.screenshot.map(text),
        text: Some(tail(&content, 5)),
        ..VboxOutput::default()
    };
    Ok(finish(
        runner,
        name,
        output,
        &format!("{name} printed `{}` after {waited} s.", request.expect),
    ))
}

#[cfg(test)]
mod tests {
    use rachi_agent::ExitCode;

    use super::*;
    use crate::runner::Recorder;

    fn spec() -> Spec {
        Spec {
            name: "rachios-test".to_owned(),
            directory: PathBuf::from("/vms"),
            image: Some(PathBuf::from("/images/rachios.iso")),
            memory_mb: 4096,
            cpus: 4,
            disk_gb: 64,
            accelerate_3d: true,
        }
    }

    #[test]
    fn a_machine_is_created_with_these_commands() {
        let mut runner = Recorder::default();
        let report = create(&mut runner, &spec()).unwrap();
        assert!(report.data.dry_run);
        assert!(report.text.starts_with("Would run:\n  VBoxManage createvm"));
        insta::assert_snapshot!(report.data.commands.join("\n"));
    }

    #[test]
    fn the_state_is_read_from_the_machine_readable_report() {
        let mut runner = Recorder::default()
            .answer("showvminfo", "name=\"rachios-test\"\nVMState=\"running\"\n");
        assert_eq!(
            status(&mut runner, "rachios-test")
                .unwrap()
                .data
                .state
                .as_deref(),
            Some("running")
        );
    }

    #[test]
    fn a_passphrase_is_typed_from_a_file_and_never_shown() {
        let mut runner = Recorder::default();
        let typed = Typed::File(Path::new("/secrets/luks"));
        let report = type_keys(&mut runner, "rachios-test", Some(typed), true).unwrap();
        assert_eq!(
            report.data.commands,
            [
                "VBoxManage controlvm rachios-test keyboardputfile /secrets/luks",
                "VBoxManage controlvm rachios-test keyboardputscancode 1c 9c"
            ]
        );
    }

    #[test]
    fn taking_the_image_out_makes_the_disk_the_boot_device() {
        let mut runner = Recorder::default();
        let report = image(&mut runner, "rachios-test", None).unwrap();
        assert!(report.data.commands[0].ends_with("--type dvddrive --medium emptydrive"));
    }

    struct Live(Recorder);

    impl Runner for Live {
        fn run(&mut self, arguments: &[String]) -> Result<String, AgentError> {
            self.0.run(arguments)
        }
        fn commands(&self) -> &[String] {
            self.0.commands()
        }
        fn is_real(&self) -> bool {
            true
        }
    }

    fn checked(
        console_after: u64,
        seconds: u64,
    ) -> (Result<Report<VboxOutput>, AgentError>, Vec<String>) {
        let mut runner = Live(Recorder::default());
        let ticks = std::cell::Cell::new(0);
        let request = Check {
            name: "rachios-test",
            console: Path::new("/vms/rachios-test/console.log"),
            expect: "Graphical Interface",
            seconds,
            settle: 30,
            headless: true,
            screenshot: Some(Path::new("/shots/desktop.png")),
            keep_running: false,
        };
        let result = check(
            &mut runner,
            &request,
            &mut |_| {
                if ticks.get() >= console_after {
                    "booting\nReached target Graphical Interface\n".to_owned()
                } else {
                    "booting\n".to_owned()
                }
            },
            &mut |_| ticks.set(ticks.get() + 1),
        );
        (result, runner.commands().to_vec())
    }

    #[test]
    fn a_check_waits_for_the_console_then_takes_a_screenshot_and_powers_off() {
        let (result, commands) = checked(3, 10);
        let report = result.unwrap();
        assert_eq!(report.code, ExitCode::Ok);
        assert!(report.text.contains("after 3 s"));
        assert_eq!(
            commands,
            [
                "VBoxManage startvm rachios-test --type headless",
                "VBoxManage controlvm rachios-test screenshotpng /shots/desktop.png",
                "VBoxManage controlvm rachios-test poweroff"
            ]
        );
    }

    #[test]
    fn a_machine_that_stays_silent_fails_the_check_and_is_still_powered_off() {
        let (result, commands) = checked(100, 5);
        let error = result.unwrap_err();
        assert_eq!(error.id(), "vbox.expectation_timed_out");
        assert_eq!(error.code(), ExitCode::ProblemsFound);
        assert_eq!(error.details()["console_tail"], "booting");
        assert!(error.missing_details().is_empty());
        assert_eq!(
            commands.len(),
            3,
            "the screenshot of the failure is taken and the machine is stopped"
        );
    }

    #[test]
    fn the_tail_is_the_last_lines() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
