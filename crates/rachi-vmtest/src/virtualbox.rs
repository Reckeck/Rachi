//! The VirtualBox adapter: every request becomes `VBoxManage` commands.
//!
//! The machine is close to a modern laptop: UEFI (or the BIOS, when the
//! specification asks for it; Secure Boot is not set up), a SATA SSD, a 3D-capable
//! display adapter, a USB tablet, NAT networking, the first serial port
//! written to a file, the second one a socket on the host: the guest agent's
//! channel, since VirtualBox has no virtio-serial.

use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::agent::AgentClient;
use crate::error::{Result, VmError};
use crate::keys;
use crate::machine::{Agent, Hypervisor, Machine, MachineSpec, require_file};

pub const TOOL: &str = "VBoxManage";
const DISK_CONTROLLER: &str = "SATA";
const POLL: Duration = Duration::from_millis(500);
const POWER_OFF_LIMIT: Duration = Duration::from_secs(30);
/// VirtualBox reports a machine off a moment before it lets go of it.
const RELEASE: Duration = Duration::from_secs(2);

/// Runs one `VBoxManage` command and returns what it printed.
pub trait Tool {
    fn run(&mut self, arguments: &[String]) -> Result<String>;
}

/// The `VBoxManage` of this host.
pub struct SystemTool;

fn command_line(arguments: &[String]) -> String {
    let mut line = TOOL.to_owned();
    for argument in arguments {
        line.push(' ');
        if argument.is_empty() || argument.contains([' ', '"', '\'', '$', '\\']) {
            line.push_str(&format!("'{}'", argument.replace('\'', "'\\''")));
        } else {
            line.push_str(argument);
        }
    }
    line
}

impl Tool for SystemTool {
    fn run(&mut self, arguments: &[String]) -> Result<String> {
        let command = command_line(arguments);
        let output = Command::new(TOOL)
            .args(arguments)
            .output()
            .map_err(|error| {
                if error.kind() == ErrorKind::NotFound {
                    VmError::Unsupported(format!(
                        "{TOOL} was not found: VirtualBox is not installed here"
                    ))
                } else {
                    VmError::io(format!("starting {TOOL}"))(error)
                }
            })?;
        if !output.status.success() {
            return Err(VmError::Tool {
                command,
                message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

pub struct VirtualBoxMachine {
    spec: MachineSpec,
    tool: Box<dyn Tool>,
    started: bool,
    release: Duration,
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn owned(arguments: &[&str]) -> Vec<String> {
    arguments
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect()
}

impl VirtualBoxMachine {
    pub fn new(spec: MachineSpec, tool: Box<dyn Tool>) -> Self {
        Self {
            spec,
            tool,
            started: false,
            release: RELEASE,
        }
    }

    fn folder(&self) -> PathBuf {
        self.spec.directory.join(&self.spec.name)
    }

    fn disk(&self) -> PathBuf {
        self.folder().join("disk.vdi")
    }

    fn console_file(&self) -> PathBuf {
        self.folder().join("console.log")
    }

    fn agent_socket(&self) -> PathBuf {
        self.folder().join("agent.sock")
    }

    /// The second serial port as a socket on the host. Set at every start:
    /// a machine made before this, or taken back to an older snapshot, gets
    /// it too.
    fn agent_port(&self) -> Vec<String> {
        owned(&[
            "modifyvm",
            &self.spec.name,
            "--uart2",
            "0x2F8",
            "3",
            "--uart-mode2",
            "server",
            &shown(&self.agent_socket()),
        ])
    }

    fn call(&mut self, arguments: &[&str]) -> Result<String> {
        self.tool.run(&owned(arguments))
    }

    fn control(&mut self, arguments: &[&str]) -> Result<()> {
        let name = self.spec.name.clone();
        let mut all = vec!["controlvm", name.as_str()];
        all.extend_from_slice(arguments);
        self.call(&all).map(drop)
    }

    /// `None` when VirtualBox does not know the machine.
    fn state(&mut self) -> Option<String> {
        let name = self.spec.name.clone();
        let info = self
            .call(&["showvminfo", &name, "--machinereadable"])
            .ok()?;
        let state = info
            .lines()
            .find_map(|line| line.strip_prefix("VMState="))?;
        Some(state.trim().trim_matches('"').to_owned())
    }

    fn creation(&self) -> Vec<Vec<String>> {
        let name = self.spec.name.as_str();
        let (disk, console) = (shown(&self.disk()), shown(&self.console_file()));
        let megabytes = (u64::from(self.spec.disk_gb) * 1024).to_string();
        let (memory, cpus) = (self.spec.memory_mb.to_string(), self.spec.cpus.to_string());
        let directory = shown(&self.spec.directory);
        vec![
            owned(&[
                "createvm",
                "--name",
                name,
                "--ostype",
                "ArchLinux_64",
                "--basefolder",
                &directory,
                "--register",
            ]),
            owned(&[
                "modifyvm",
                name,
                "--memory",
                &memory,
                "--cpus",
                &cpus,
                "--firmware",
                if self.spec.firmware.is_uefi() {
                    "efi"
                } else {
                    "bios"
                },
                "--ioapic",
                "on",
                "--rtc-use-utc",
                "on",
                "--graphicscontroller",
                "vmsvga",
                "--vram",
                "128",
                "--accelerate-3d",
                if self.spec.accelerated_3d {
                    "on"
                } else {
                    "off"
                },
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
            ]),
            owned(&[
                "createmedium",
                "disk",
                "--filename",
                &disk,
                "--size",
                &megabytes,
                "--format",
                "VDI",
            ]),
            owned(&[
                "storagectl",
                name,
                "--name",
                DISK_CONTROLLER,
                "--add",
                "sata",
                "--portcount",
                "2",
            ]),
            owned(&[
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
            ]),
        ]
    }

    fn drive(&self, medium: &str) -> Vec<String> {
        owned(&[
            "storageattach",
            &self.spec.name,
            "--storagectl",
            DISK_CONTROLLER,
            "--port",
            "1",
            "--device",
            "0",
            "--type",
            "dvddrive",
            "--medium",
            medium,
        ])
    }

    fn power_on(&self) -> Vec<String> {
        let kind = if self.spec.window { "gui" } else { "headless" };
        owned(&["startvm", &self.spec.name, "--type", kind])
    }

    fn steps(&self, with_creation: bool) -> Vec<Vec<String>> {
        let mut steps = if with_creation {
            self.creation()
        } else {
            Vec::new()
        };
        steps.push(self.agent_port());
        if let Some(image) = &self.spec.image {
            steps.push(self.drive(&shown(image)));
        }
        steps.push(self.power_on());
        steps
    }
}

impl Machine for VirtualBoxMachine {
    fn hypervisor(&self) -> Hypervisor {
        Hypervisor::VirtualBox
    }

    fn plan(&self) -> Vec<String> {
        let known = self.disk().exists();
        self.steps(!known)
            .iter()
            .map(|step| command_line(step))
            .collect()
    }

    fn start(&mut self) -> Result<()> {
        if let Some(image) = &self.spec.read_only_disk {
            require_file(image, "the read-only disk")?;
            return Err(VmError::Unsupported(
                "VirtualBox cannot attach a raw image read-only without converting it \
                 into a medium of its own (a copy that can be written); use QEMU"
                    .to_owned(),
            ));
        }
        let state = self.state();
        if state.as_deref() == Some("running") {
            return Ok(());
        }
        // The serial port's file is appended to: start it over, so that the
        // console is what this start printed.
        if self.console_file().exists() {
            fs::write(self.console_file(), "").map_err(VmError::io("emptying the console log"))?;
        }
        for step in self.steps(state.is_none()) {
            self.tool.run(&step)?;
        }
        self.started = true;
        Ok(())
    }

    fn is_running(&mut self) -> Result<bool> {
        Ok(self.state().as_deref() == Some("running"))
    }

    fn power_off(&mut self) -> Result<()> {
        if !self.is_running()? {
            return Ok(());
        }
        self.control(&["poweroff"])?;
        self.wait_off(POWER_OFF_LIMIT)
    }

    fn wait_off(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let mut waited = false;
        while self.is_running()? {
            if Instant::now() >= deadline {
                return Err(VmError::Timeout {
                    what: format!("{} to be off", self.spec.name),
                    after: timeout,
                });
            }
            waited = true;
            sleep(POLL);
        }
        if waited {
            sleep(self.release);
        }
        Ok(())
    }

    fn eject_image(&mut self) -> Result<()> {
        self.spec.image = None;
        let step = self.drive("emptydrive");
        self.tool.run(&step).map(drop)
    }

    fn guest_disk(&self) -> &'static str {
        "/dev/sda"
    }

    fn guest_read_only_disk(&self) -> Option<&'static str> {
        None
    }

    fn agent(&mut self, timeout: Duration) -> Result<Agent> {
        AgentClient::connect(&self.agent_socket(), timeout)
    }

    fn console(&self) -> String {
        fs::read(self.console_file())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    fn screenshot(&mut self, file: &Path) -> Result<()> {
        self.control(&["screenshotpng", &shown(file)])
    }

    fn press(&mut self, keys: &[&str]) -> Result<()> {
        let codes = keys::scancodes(keys)?;
        let mut arguments = vec!["keyboardputscancode"];
        arguments.extend(codes.iter().map(String::as_str));
        self.control(&arguments)
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        // Through a file that only this user reads: what is typed may be a
        // passphrase, and a command line is visible to every process.
        let file = self.folder().join("typed");
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut handle| handle.write_all(text.as_bytes()))
            .map_err(VmError::io(format!("writing {}", file.display())));
        let typed = written.and_then(|()| self.control(&["keyboardputfile", &shown(&file)]));
        let _ = fs::remove_file(&file);
        typed
    }

    fn snapshot(&mut self, label: &str) -> Result<()> {
        let name = self.spec.name.clone();
        self.call(&["snapshot", &name, "take", label]).map(drop)
    }

    fn restore(&mut self, label: &str) -> Result<()> {
        let name = self.spec.name.clone();
        self.call(&["snapshot", &name, "restore", label]).map(drop)
    }

    fn delete(&mut self) -> Result<()> {
        self.power_off()?;
        if self.state().is_none() {
            return Ok(());
        }
        let name = self.spec.name.clone();
        self.call(&["unregistervm", &name, "--delete"]).map(drop)
    }
}

impl Drop for VirtualBoxMachine {
    fn drop(&mut self) {
        if self.started && !self.spec.detached {
            let _ = self.power_off();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    /// Writes commands down; `showvminfo` answers with the given state, or
    /// fails when there is none.
    struct Recorder {
        commands: Rc<RefCell<Vec<String>>>,
        state: Option<&'static str>,
    }

    impl Tool for Recorder {
        fn run(&mut self, arguments: &[String]) -> Result<String> {
            let command = command_line(arguments);
            self.commands.borrow_mut().push(command.clone());
            match (arguments[0].as_str(), self.state) {
                ("showvminfo", Some(state)) => Ok(format!("name=\"test\"\nVMState=\"{state}\"\n")),
                ("showvminfo", None) => Err(VmError::Tool {
                    command,
                    message: "Could not find a registered machine".into(),
                }),
                _ => Ok(String::new()),
            }
        }
    }

    fn machine(
        directory: &Path,
        state: Option<&'static str>,
        image: Option<&str>,
    ) -> (VirtualBoxMachine, Rc<RefCell<Vec<String>>>) {
        let commands = Rc::new(RefCell::new(Vec::new()));
        let mut spec = MachineSpec::new("test", directory);
        spec.image = image.map(PathBuf::from);
        spec.detached = true;
        let recorder = Recorder {
            commands: Rc::clone(&commands),
            state,
        };
        let mut machine = VirtualBoxMachine::new(spec, Box::new(recorder));
        machine.release = Duration::ZERO;
        (machine, commands)
    }

    fn verbs(commands: &Rc<RefCell<Vec<String>>>) -> Vec<String> {
        let prefix = format!("{TOOL} ");
        commands
            .borrow()
            .iter()
            .map(|command| {
                let rest = command.strip_prefix(&prefix).unwrap();
                rest.split(' ').next().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn a_bios_machine_is_made_with_the_bios() {
        let mut spec = MachineSpec::new("test", "/machines");
        spec.firmware = crate::machine::FirmwareKind::Bios;
        let plan = VirtualBoxMachine::new(spec, Box::new(SystemTool)).plan();
        assert!(
            plan.iter()
                .any(|command| command.contains("--firmware bios"))
        );
        assert!(
            !plan
                .iter()
                .any(|command| command.contains("--firmware efi"))
        );
    }

    #[test]
    fn an_unknown_machine_is_created_before_it_is_started() {
        let (mut machine, commands) =
            machine(Path::new("/machines"), None, Some("/images/live.iso"));
        machine.start().unwrap();
        assert_eq!(
            verbs(&commands),
            [
                "showvminfo",
                "createvm",
                "modifyvm",
                "createmedium",
                "storagectl",
                "storageattach",
                "modifyvm",
                "storageattach",
                "startvm"
            ]
        );
        let commands = commands.borrow();
        assert_eq!(
            commands[1],
            "VBoxManage createvm --name test --ostype ArchLinux_64 --basefolder /machines --register"
        );
        assert!(commands[2].contains("--firmware efi"));
        assert!(commands[2].contains("--graphicscontroller vmsvga"));
        assert!(commands[2].contains("--uart-mode1 file /machines/test/console.log"));
        assert_eq!(
            commands[3],
            "VBoxManage createmedium disk --filename /machines/test/disk.vdi --size 65536 --format VDI"
        );
        assert_eq!(
            commands[6],
            "VBoxManage modifyvm test --uart2 0x2F8 3 --uart-mode2 server /machines/test/agent.sock"
        );
        assert!(commands[7].ends_with("--type dvddrive --medium /images/live.iso"));
        assert_eq!(commands[8], "VBoxManage startvm test --type headless");
    }

    #[test]
    fn a_known_machine_is_only_started() {
        let (mut machine, commands) = machine(Path::new("/machines"), Some("poweroff"), None);
        machine.start().unwrap();
        assert_eq!(verbs(&commands), ["showvminfo", "modifyvm", "startvm"]);
    }

    #[test]
    fn a_running_machine_is_left_alone_by_start_and_powered_off_by_power_off() {
        let (mut machine, commands) = machine(Path::new("/machines"), Some("running"), None);
        machine.start().unwrap();
        assert_eq!(verbs(&commands), ["showvminfo"]);
        // The recorder keeps saying `running`, so the wait gives up.
        assert!(matches!(
            machine.wait_off(Duration::ZERO),
            Err(VmError::Timeout { .. })
        ));
        assert!(
            commands
                .borrow()
                .iter()
                .all(|command| !command.contains("poweroff"))
        );
    }

    #[test]
    fn keys_text_and_the_drive_become_commands() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir_all(directory.path().join("test")).unwrap();
        let (mut machine, commands) = machine(directory.path(), Some("running"), None);
        machine.press(&["meta_l", "t"]).unwrap();
        machine.type_text("secret").unwrap();
        machine.eject_image().unwrap();
        machine.snapshot("clean").unwrap();
        let commands = commands.borrow();
        assert_eq!(
            commands[0],
            "VBoxManage controlvm test keyboardputscancode e0 5b 14 94 e0 db"
        );
        assert!(commands[1].starts_with("VBoxManage controlvm test keyboardputfile "));
        assert!(!commands[1].contains("secret"));
        assert!(!directory.path().join("test/typed").exists());
        assert!(commands[2].ends_with("--medium emptydrive"));
        assert_eq!(commands[3], "VBoxManage snapshot test take clean");
    }

    #[test]
    fn a_read_only_disk_is_refused_before_any_command_runs() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("packages.img");
        fs::write(&image, "").unwrap();
        let (mut machine, commands) = machine(directory.path(), None, None);
        machine.spec.read_only_disk = Some(image);
        let error = machine.start().unwrap_err();
        assert!(matches!(error, VmError::Unsupported(_)), "{error}");
        assert!(commands.borrow().is_empty());
        assert_eq!(machine.guest_read_only_disk(), None);
    }

    #[test]
    fn a_missing_read_only_disk_is_named_before_the_refusal() {
        let (mut machine, commands) = machine(Path::new("/machines"), None, None);
        machine.spec.read_only_disk = Some("/machines/absent.img".into());
        let error = machine.start().unwrap_err().to_string();
        assert!(error.contains("/machines/absent.img"), "{error}");
        assert!(commands.borrow().is_empty());
    }

    #[test]
    fn the_agent_is_looked_for_on_the_second_serial_port() {
        let (mut machine, _) = machine(Path::new("/machines"), Some("running"), None);
        // Nothing listens there in a test: the wait for the socket runs out.
        assert!(matches!(
            machine.agent(Duration::ZERO),
            Err(VmError::Timeout { what, .. }) if what.contains("/machines/test/agent.sock")
        ));
    }
}
