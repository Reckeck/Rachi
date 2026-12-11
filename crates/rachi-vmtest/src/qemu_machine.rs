//! The QEMU adapter: one QEMU process per machine, driven over QMP.
//!
//! Everything of a machine lives in `<directory>/<name>/`: the disk, the
//! firmware settings, the sockets and the logs. The process is found again
//! through its QMP socket, so a later command can drive a machine that an
//! earlier one started.

use std::fs::{self, File};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::agent::AgentClient;
use crate::error::{Result, VmError};
use crate::keys;
use crate::machine::{Agent, FirmwareKind, Hypervisor, Machine, MachineSpec, require_file};
use crate::qemu::{Accel, Boot, Firmware, Graphics, MachineConfig, READ_ONLY_DISK_GUEST_PATH};
use crate::qmp::Qmp;

const IMAGE_TOOL: &str = "qemu-img";
const POLL: Duration = Duration::from_millis(200);
const QMP_ATTEMPT: Duration = Duration::from_millis(200);
const QMP_REPLY: Duration = Duration::from_secs(5);
const POWER_OFF_LIMIT: Duration = Duration::from_secs(15);
const KEY_GAP: Duration = Duration::from_millis(20);
const TAIL_BYTES: usize = 2000;

pub struct QemuMachine {
    spec: MachineSpec,
    /// The process, while this handle is the one that started it.
    child: Option<Child>,
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn read_lossy(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

fn tail(text: &str) -> &str {
    let start = text.len().saturating_sub(TAIL_BYTES);
    let start = (start..=text.len())
        .find(|index| text.is_char_boundary(*index))
        .unwrap_or(text.len());
    &text[start..]
}

impl QemuMachine {
    pub fn new(spec: MachineSpec) -> Self {
        Self { spec, child: None }
    }

    fn folder(&self) -> PathBuf {
        self.spec.directory.join(&self.spec.name)
    }

    fn disk(&self) -> PathBuf {
        self.folder().join("disk.qcow2")
    }

    /// Remembers what is in the drive between starts.
    fn drive_record(&self) -> PathBuf {
        self.folder().join("drive")
    }

    /// Remembers the read-only disk between starts. The image is the host's:
    /// the folder holds only its name, and deleting the machine leaves it.
    fn read_only_record(&self) -> PathBuf {
        self.folder().join("read-only-disk")
    }

    fn saved_firmware(&self, label: &str) -> PathBuf {
        self.folder().join(format!("OVMF_VARS.{label}.fd"))
    }

    /// The file the firmware keeps its settings in. The BIOS has none: what
    /// it remembers is not kept between starts.
    fn firmware_settings(&self) -> Option<PathBuf> {
        self.spec
            .firmware
            .is_uefi()
            .then(|| self.config().uefi_vars())
    }

    fn image(&self) -> Option<PathBuf> {
        self.spec.image.clone().or_else(|| {
            let recorded = fs::read_to_string(self.drive_record()).ok()?;
            Some(PathBuf::from(recorded.trim_end_matches('\n'))).filter(|path| path.is_file())
        })
    }

    fn read_only_image(&self) -> Option<PathBuf> {
        self.spec.read_only_disk.clone().or_else(|| {
            let recorded = fs::read_to_string(self.read_only_record()).ok()?;
            Some(PathBuf::from(recorded.trim_end_matches('\n')))
        })
    }

    fn config(&self) -> MachineConfig {
        let boot = self.image().map_or(Boot::Firmware, Boot::Cdrom);
        let mut config = MachineConfig::new(boot, self.folder());
        config.memory_mb = self.spec.memory_mb;
        config.cpus = self.spec.cpus;
        config.graphics = if self.spec.accelerated_3d {
            Graphics::Gl
        } else {
            Graphics::Framebuffer
        };
        config.disk = Some(self.disk());
        config.read_only_disk = self.read_only_image();
        config.volatile_disk = self.spec.qemu.volatile_disk;
        config.window = self.spec.window;
        config.keep_uefi_vars = true;
        config.secure_boot = self.spec.firmware == FirmwareKind::UefiSecureBoot;
        config.firmware = if self.spec.firmware.is_uefi() {
            Firmware::Uefi {
                code: self.spec.qemu.firmware_code.clone(),
                vars_template: self.spec.qemu.firmware_vars.clone(),
            }
        } else {
            Firmware::Bios
        };
        if self.spec.qemu.no_kvm {
            config.accel = Accel::Tcg;
        }
        config
    }

    fn disk_arguments(&self) -> Vec<String> {
        let size = format!("{}G", self.spec.disk_gb);
        ["create", "-q", "-f", "qcow2", &shown(&self.disk()), &size]
            .map(str::to_owned)
            .to_vec()
    }

    fn image_tool(&self, arguments: &[String]) -> Result<()> {
        let command = format!("{IMAGE_TOOL} {}", arguments.join(" "));
        let output = Command::new(IMAGE_TOOL)
            .args(arguments)
            .output()
            .map_err(VmError::io(format!("starting {IMAGE_TOOL}")))?;
        if output.status.success() {
            return Ok(());
        }
        Err(VmError::Tool {
            command,
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }

    fn qmp(&self) -> Result<Qmp<UnixStream>> {
        Qmp::connect(&self.config().qmp_socket(), QMP_REPLY)
    }

    fn must_be_off(&mut self, action: &str) -> Result<()> {
        if self.is_running()? {
            return Err(VmError::Unsupported(format!(
                "QEMU can {action} only while the machine is off"
            )));
        }
        Ok(())
    }

    fn exited(&self, status: &str) -> VmError {
        let console_tail = format!(
            "stderr:\n{}\nconsole:\n{}",
            tail(&read_lossy(&self.folder().join("qemu.stderr.log"))),
            tail(&self.console())
        );
        VmError::QemuExited {
            status: status.to_owned(),
            console_tail,
        }
    }

    fn spawn(&self, config: &MachineConfig) -> Result<Child> {
        let create = |name: &str| {
            let path = self.folder().join(name);
            File::create(&path).map_err(VmError::io(format!("creating {}", path.display())))
        };
        Command::new(&config.qemu_binary)
            .args(config.arguments())
            .stdin(Stdio::null())
            .stdout(create("qemu.stdout.log")?)
            .stderr(create("qemu.stderr.log")?)
            // Its own process group: an interrupt of the tool is not one of the machine.
            .process_group(0)
            .spawn()
            .map_err(VmError::io(format!(
                "starting {}",
                config.qemu_binary.display()
            )))
    }
}

impl Machine for QemuMachine {
    fn hypervisor(&self) -> Hypervisor {
        Hypervisor::Qemu
    }

    fn plan(&self) -> Vec<String> {
        let config = self.config();
        let arguments: Vec<String> = config
            .arguments()
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let mut plan = Vec::new();
        if !self.disk().exists() {
            plan.push(format!("{IMAGE_TOOL} {}", self.disk_arguments().join(" ")));
        }
        plan.push(format!(
            "{} {}",
            config.qemu_binary.display(),
            arguments.join(" ")
        ));
        plan
    }

    fn start(&mut self) -> Result<()> {
        if self.is_running()? {
            return Ok(());
        }
        if let Some(image) = self.read_only_image() {
            require_file(&image, "the read-only disk")?;
        }
        let folder = self.folder();
        fs::create_dir_all(&folder)
            .map_err(VmError::io(format!("creating {}", folder.display())))?;
        if let Some(image) = &self.spec.read_only_disk {
            fs::write(self.read_only_record(), shown(image))
                .map_err(VmError::io("recording the read-only disk"))?;
        }
        if let Some(image) = &self.spec.image {
            fs::write(self.drive_record(), shown(image))
                .map_err(VmError::io("recording what is in the drive"))?;
        }
        if !self.disk().exists() {
            self.image_tool(&self.disk_arguments())?;
        }
        let config = self.config();
        if let Some(settings) = self.firmware_settings()
            && !settings.exists()
        {
            fs::copy(&self.spec.qemu.firmware_vars, settings).map_err(VmError::io(format!(
                "copying UEFI variables from {}",
                self.spec.qemu.firmware_vars.display()
            )))?;
        }
        for socket in [config.qmp_socket(), config.agent_socket()] {
            let _ = fs::remove_file(socket);
        }
        let mut child = self.spawn(&config)?;
        let deadline = Instant::now() + config.qmp_connect_timeout;
        loop {
            let attempt = Qmp::connect(&config.qmp_socket(), QMP_ATTEMPT);
            if let Some(status) = child.try_wait().map_err(VmError::io("polling QEMU"))? {
                return Err(self.exited(&status.to_string()));
            }
            match attempt {
                Ok(_) => break,
                Err(_) if Instant::now() < deadline => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        }
        self.child = Some(child);
        Ok(())
    }

    fn is_running(&mut self) -> Result<bool> {
        if let Some(child) = &mut self.child
            && child
                .try_wait()
                .map_err(VmError::io("polling QEMU"))?
                .is_some()
        {
            self.child = None;
            return Ok(false);
        }
        Ok(UnixStream::connect(self.config().qmp_socket()).is_ok())
    }

    fn power_off(&mut self) -> Result<()> {
        if !self.is_running()? {
            return Ok(());
        }
        // QEMU may be gone before it answers: that is the success here.
        let _ = self.qmp().and_then(|mut qmp| qmp.quit());
        if self.wait_off(POWER_OFF_LIMIT).is_err()
            && let Some(child) = &mut self.child
        {
            let _ = child.kill();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
        Ok(())
    }

    /// Kills the QEMU process this handle started: nothing QEMU still held
    /// is written out. A machine found again through its socket can only be
    /// asked to quit.
    fn cut_power(&mut self) -> Result<()> {
        let Some(mut child) = self.child.take() else {
            return self.power_off();
        };
        child.kill().map_err(VmError::io("killing QEMU"))?;
        child.wait().map_err(VmError::io("waiting for QEMU"))?;
        Ok(())
    }

    fn wait_off(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while self.is_running()? {
            if Instant::now() >= deadline {
                return Err(VmError::Timeout {
                    what: format!("{} to be off", self.spec.name),
                    after: timeout,
                });
            }
            sleep(POLL);
        }
        Ok(())
    }

    fn eject_image(&mut self) -> Result<()> {
        self.must_be_off("change what is in the drive")?;
        self.spec.image = None;
        match fs::remove_file(self.drive_record()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(VmError::io("emptying the drive")(error))
            }
            _ => Ok(()),
        }
    }

    fn guest_disk(&self) -> &'static str {
        "/dev/disk/by-id/virtio-target"
    }

    fn guest_read_only_disk(&self) -> Option<&'static str> {
        self.read_only_image().map(|_| READ_ONLY_DISK_GUEST_PATH)
    }

    fn agent(&mut self, timeout: Duration) -> Result<Agent> {
        AgentClient::connect(&self.config().agent_socket(), timeout)
    }

    fn console(&self) -> String {
        read_lossy(&self.config().console_log())
    }

    fn screenshot(&mut self, file: &Path) -> Result<()> {
        self.qmp()?.screendump(file)
    }

    fn press(&mut self, keys: &[&str]) -> Result<()> {
        // The table is the one set of names both hypervisors accept.
        keys::scancodes(keys)?;
        self.qmp()?.send_keys(keys)
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        let presses: Vec<Vec<&str>> = text
            .chars()
            .map(keys::for_character)
            .collect::<Result<_>>()?;
        let mut qmp = self.qmp()?;
        for keys in presses {
            qmp.send_keys(&keys)?;
            sleep(KEY_GAP);
        }
        Ok(())
    }

    fn snapshot(&mut self, label: &str) -> Result<()> {
        self.must_be_off("take a snapshot")?;
        let arguments = ["snapshot", "-c", label, &shown(&self.disk())].map(str::to_owned);
        self.image_tool(&arguments)?;
        let Some(settings) = self.firmware_settings() else {
            return Ok(());
        };
        fs::copy(settings, self.saved_firmware(label))
            .map(drop)
            .map_err(VmError::io("saving the firmware settings"))
    }

    fn restore(&mut self, label: &str) -> Result<()> {
        self.must_be_off("go back to a snapshot")?;
        let arguments = ["snapshot", "-a", label, &shown(&self.disk())].map(str::to_owned);
        self.image_tool(&arguments)?;
        let Some(settings) = self.firmware_settings() else {
            return Ok(());
        };
        fs::copy(self.saved_firmware(label), settings)
            .map(drop)
            .map_err(VmError::io("restoring the firmware settings"))
    }

    fn delete(&mut self) -> Result<()> {
        self.power_off()?;
        let folder = self.folder();
        if folder.exists() {
            fs::remove_dir_all(&folder)
                .map_err(VmError::io(format!("removing {}", folder.display())))?;
        }
        Ok(())
    }
}

impl Drop for QemuMachine {
    fn drop(&mut self) {
        if self.spec.detached {
            return;
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(directory: &Path) -> MachineSpec {
        let mut spec = MachineSpec::new("test", directory);
        spec.qemu.firmware_code = "firmware/code.fd".into();
        spec.qemu.firmware_vars = "firmware/vars.fd".into();
        spec
    }

    #[test]
    fn a_new_machine_gets_a_disk_and_boots_the_image_first() {
        let directory = tempfile::tempdir().unwrap();
        let mut spec = spec(directory.path());
        spec.image = Some("images/live.iso".into());
        let plan = QemuMachine::new(spec).plan();
        assert_eq!(plan.len(), 2);
        assert!(plan[0].starts_with("qemu-img create -q -f qcow2 "));
        assert!(plan[0].ends_with("/test/disk.qcow2 64G"));
        let machine = &plan[1];
        assert!(machine.contains("file=images/live.iso,media=cdrom"));
        assert!(machine.contains("virtio-blk-pci,drive=target,serial=target,bootindex=1"));
        assert!(machine.contains("file=firmware/code.fd"));
        assert!(machine.contains("virtio-vga-gl"));
    }

    #[test]
    fn a_machine_without_3d_gets_the_plain_card() {
        let directory = tempfile::tempdir().unwrap();
        let mut spec = spec(directory.path());
        spec.accelerated_3d = false;
        let plan = QemuMachine::new(spec).plan().concat();
        assert!(plan.contains("-display none -device virtio-vga "));
        assert!(!plan.contains("virtio-vga-gl"));
    }

    #[test]
    fn a_bios_machine_has_no_firmware_files() {
        let directory = tempfile::tempdir().unwrap();
        let mut spec = MachineSpec::new("test", directory.path());
        spec.firmware = FirmwareKind::Bios;
        let machine = QemuMachine::new(spec);
        let plan = machine.plan().concat();
        assert!(!plan.contains("pflash"));
        assert!(!plan.contains("smm=on"));
        assert_eq!(machine.firmware_settings(), None);
    }

    #[test]
    fn a_uefi_machine_keeps_its_settings_in_its_folder() {
        let directory = tempfile::tempdir().unwrap();
        let machine = QemuMachine::new(spec(directory.path()));
        let plan = machine.plan().concat();
        assert!(plan.contains("if=pflash,format=raw,readonly=on,file=firmware/code.fd"));
        assert!(!plan.contains("smm=on"));
        assert_eq!(
            machine.firmware_settings(),
            Some(directory.path().join("test/OVMF_VARS.fd"))
        );
    }

    #[test]
    fn secure_boot_firmware_gets_its_variable_store_protected() {
        let directory = tempfile::tempdir().unwrap();
        let mut spec = spec(directory.path());
        spec.firmware = FirmwareKind::UefiSecureBoot;
        let plan = QemuMachine::new(spec).plan().concat();
        assert!(plan.contains("q35,accel=kvm,smm=on"));
        assert!(plan.contains("driver=cfi.pflash01,property=secure,value=on"));
    }

    #[test]
    fn the_image_stays_in_the_drive_until_it_is_ejected() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("live.iso");
        fs::write(&image, "").unwrap();
        let folder = directory.path().join("test");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("drive"), shown(&image)).unwrap();

        let mut machine = QemuMachine::new(spec(directory.path()));
        assert!(machine.plan().concat().contains("media=cdrom"));
        machine.eject_image().unwrap();
        assert!(!machine.plan().concat().contains("media=cdrom"));
        assert!(!folder.join("drive").exists());
    }

    #[test]
    fn the_read_only_disk_is_remembered_and_left_when_the_machine_goes() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("packages.img");
        fs::write(&image, "fixtures").unwrap();
        let mut asked = spec(directory.path());
        asked.read_only_disk = Some(image.clone());
        let machine = QemuMachine::new(asked);
        assert!(
            machine
                .plan()
                .concat()
                .contains("id=fixtures,format=raw,readonly=on")
        );
        assert_eq!(
            machine.guest_read_only_disk(),
            Some("/dev/disk/by-id/virtio-fixtures")
        );

        let folder = directory.path().join("test");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("read-only-disk"), shown(&image)).unwrap();
        let mut later = QemuMachine::new(spec(directory.path()));
        assert!(
            later
                .plan()
                .concat()
                .contains("packages.img,if=none,id=fixtures")
        );
        later.delete().unwrap();
        assert_eq!(fs::read(&image).unwrap(), b"fixtures");
    }

    #[test]
    fn a_machine_without_the_disk_has_no_path_for_it() {
        let directory = tempfile::tempdir().unwrap();
        let machine = QemuMachine::new(spec(directory.path()));
        assert_eq!(machine.guest_read_only_disk(), None);
        assert!(!machine.plan().concat().contains("fixtures"));
    }

    #[test]
    fn a_missing_read_only_disk_is_an_error_before_anything_is_made() {
        let directory = tempfile::tempdir().unwrap();
        let mut asked = spec(directory.path());
        asked.read_only_disk = Some(directory.path().join("absent.img"));
        let mut machine = QemuMachine::new(asked);
        let error = machine.start().unwrap_err().to_string();
        assert!(error.contains("the read-only disk"), "{error}");
        assert!(error.contains("absent.img"), "{error}");
        assert!(!directory.path().join("test").exists());
    }

    #[test]
    fn a_machine_that_was_never_started_is_off() {
        let directory = tempfile::tempdir().unwrap();
        let mut machine = QemuMachine::new(spec(directory.path()));
        assert!(!machine.is_running().unwrap());
        machine.power_off().unwrap();
        machine.wait_off(Duration::ZERO).unwrap();
        machine.delete().unwrap();
    }
}
