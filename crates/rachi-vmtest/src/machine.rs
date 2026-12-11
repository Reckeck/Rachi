//! One test machine, whichever hypervisor runs it.
//!
//! [`Machine`] is what scenarios and tools talk to. Each hypervisor has an
//! adapter that turns these requests into its own: [`crate::qemu_machine`]
//! drives a QEMU process over QMP, [`crate::virtualbox`] runs `VBoxManage`.
//! [`machine`] is the one place that knows which adapters exist.

use std::fmt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use crate::agent::AgentClient;
use crate::error::{Result, VmError};
use crate::qemu_machine::QemuMachine;
use crate::virtualbox::{SystemTool, VirtualBoxMachine};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hypervisor {
    Qemu,
    VirtualBox,
}

impl Hypervisor {
    pub const ALL: [Hypervisor; 2] = [Hypervisor::Qemu, Hypervisor::VirtualBox];

    pub fn name(self) -> &'static str {
        match self {
            Hypervisor::Qemu => "qemu",
            Hypervisor::VirtualBox => "virtualbox",
        }
    }
}

impl fmt::Display for Hypervisor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl FromStr for Hypervisor {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|hypervisor| hypervisor.name() == text)
            .ok_or_else(|| format!("`{text}` is not a hypervisor: qemu or virtualbox"))
    }
}

/// What starts the machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FirmwareKind {
    #[default]
    Uefi,
    /// UEFI that can check what it starts. With an empty variable store it
    /// is in Setup Mode.
    UefiSecureBoot,
    /// The legacy BIOS of the hypervisor: SeaBIOS in QEMU.
    Bios,
}

impl FirmwareKind {
    pub const ALL: [FirmwareKind; 3] = [
        FirmwareKind::Uefi,
        FirmwareKind::UefiSecureBoot,
        FirmwareKind::Bios,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FirmwareKind::Uefi => "uefi",
            FirmwareKind::UefiSecureBoot => "uefi-secure-boot",
            FirmwareKind::Bios => "bios",
        }
    }

    pub fn is_uefi(self) -> bool {
        self != FirmwareKind::Bios
    }
}

impl fmt::Display for FirmwareKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

impl FromStr for FirmwareKind {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|firmware| firmware.name() == text)
            .ok_or_else(|| format!("`{text}` is not a firmware: uefi, uefi-secure-boot or bios"))
    }
}

/// What QEMU needs from the host and has no way to find by itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QemuHost {
    /// UEFI firmware code and the template of its variable store. For
    /// [`FirmwareKind::UefiSecureBoot`] the code is a Secure Boot build.
    /// The BIOS is QEMU's own and needs neither.
    pub firmware_code: PathBuf,
    pub firmware_vars: PathBuf,
    /// Emulate instead of using KVM: slow, for hosts without it.
    pub no_kvm: bool,
    /// The disk is a throw-away: what the guest flushes reaches the host's
    /// page cache and is not forced further (`cache=unsafe`). A guest on a
    /// busy host otherwise waits minutes for one flush. Killing QEMU loses
    /// nothing the guest flushed; a crash of the host may ruin the disk.
    pub volatile_disk: bool,
}

/// A machine, described the same way for every hypervisor: its firmware, one
/// disk, an optical drive, a display that a Wayland compositor accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineSpec {
    pub name: String,
    /// Where the machine keeps its disk, firmware settings, logs and sockets.
    pub directory: PathBuf,
    pub memory_mb: u32,
    pub cpus: u32,
    /// Size of the disk made on first start.
    pub disk_gb: u32,
    pub firmware: FirmwareKind,
    /// A live medium to put in the drive at the next start. It stays there
    /// until [`Machine::eject_image`]; with an empty drive the disk boots.
    pub image: Option<PathBuf>,
    /// A raw image file of the host that the guest gets as a second disk,
    /// read-only: never written, never copied, not part of a saved state,
    /// not removed with the machine. The first disk stays the one the machine
    /// boots from. VirtualBox cannot attach a raw image read-only without a
    /// conversion, so its machine refuses to start with one.
    pub read_only_disk: Option<PathBuf>,
    /// Show the machine in a window.
    pub window: bool,
    /// Give the guest a 3D-capable video card, which a Wayland compositor
    /// needs to draw. Without it the session still starts and draws nothing.
    /// A guest that hibernates must do without: Linux refuses to hibernate
    /// on QEMU's 3D card ("S4 not allowed when VIRGL is enabled").
    pub accelerated_3d: bool,
    /// Leave the machine running when its handle goes away, as a command
    /// line tool must. Otherwise the handle powers it off.
    pub detached: bool,
    pub qemu: QemuHost,
}

impl MachineSpec {
    pub fn new(name: &str, directory: impl Into<PathBuf>) -> Self {
        Self {
            name: name.to_owned(),
            directory: directory.into(),
            memory_mb: 4096,
            cpus: 4,
            disk_gb: 64,
            firmware: FirmwareKind::default(),
            image: None,
            read_only_disk: None,
            window: false,
            accelerated_3d: true,
            detached: false,
            qemu: QemuHost::default(),
        }
    }
}

pub type Agent = AgentClient<UnixStream>;

pub trait Machine {
    fn hypervisor(&self) -> Hypervisor;

    /// The hypervisor's own commands that starting the machine comes down
    /// to, for showing; nothing is run.
    fn plan(&self) -> Vec<String>;

    /// Powers the machine on, making it and its disk first if they are missing.
    fn start(&mut self) -> Result<()>;

    fn is_running(&mut self) -> Result<bool>;

    /// Cuts the power. Not an error when the machine is already off.
    fn power_off(&mut self) -> Result<()>;

    /// Cuts the power as a pulled plug does: the hypervisor writes nothing
    /// out on the way. What the guest had not flushed may be lost, as on a
    /// real machine. Where the hypervisor cannot be told apart from
    /// [`Machine::power_off`], it is that.
    fn cut_power(&mut self) -> Result<()> {
        self.power_off()
    }

    /// Waits until the machine is off by itself, as after a guest's own shutdown.
    fn wait_off(&mut self, timeout: Duration) -> Result<()>;

    /// Takes the live medium out: the next start boots the disk.
    fn eject_image(&mut self) -> Result<()>;

    /// The path of the machine's disk as the guest sees it.
    fn guest_disk(&self) -> &'static str;

    /// The path of the read-only disk as the guest sees it, when the machine
    /// has one and the hypervisor can attach it. It does not depend on the
    /// order of the disks.
    fn guest_read_only_disk(&self) -> Option<&'static str>;

    /// Connects to the agent in the guest, waiting for it to come up.
    fn agent(&mut self, timeout: Duration) -> Result<Agent>;

    /// Everything the guest has written to its first serial port since the last start.
    fn console(&self) -> String;

    /// Saves what is on the machine's screen as a PNG.
    fn screenshot(&mut self, file: &Path) -> Result<()>;

    /// Presses the named keys together, e.g. `["meta_l", "t"]`.
    fn press(&mut self, keys: &[&str]) -> Result<()>;

    /// Types text on the machine's keyboard.
    fn type_text(&mut self, text: &str) -> Result<()>;

    /// Saves the machine's disk and firmware settings under a name. QEMU
    /// needs the machine off for it.
    fn snapshot(&mut self, label: &str) -> Result<()>;

    /// Goes back to a saved state. The machine must be off.
    fn restore(&mut self, label: &str) -> Result<()>;

    /// Removes the machine with its disk.
    fn delete(&mut self) -> Result<()>;
}

/// Fails before a machine starts when a file it was told to use is missing.
pub(crate) fn require_file(path: &Path, what: &str) -> Result<()> {
    if path.is_file() {
        return Ok(());
    }
    Err(VmError::io(format!("{what} {}", path.display()))(
        std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"),
    ))
}

/// A hypervisor resolves relative paths against its own directory.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

/// Makes the adapter for a hypervisor. Nothing is started.
pub fn machine(hypervisor: Hypervisor, mut spec: MachineSpec) -> Box<dyn Machine> {
    spec.directory = absolute(&spec.directory);
    spec.image = spec.image.as_deref().map(absolute);
    spec.read_only_disk = spec.read_only_disk.as_deref().map(absolute);
    match hypervisor {
        Hypervisor::Qemu => Box::new(QemuMachine::new(spec)),
        Hypervisor::VirtualBox => Box::new(VirtualBoxMachine::new(spec, Box::new(SystemTool))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypervisors_are_named_and_found_by_name() {
        assert_eq!("qemu".parse(), Ok(Hypervisor::Qemu));
        assert_eq!("virtualbox".parse(), Ok(Hypervisor::VirtualBox));
        assert!("hyperv".parse::<Hypervisor>().is_err());
        assert_eq!(Hypervisor::VirtualBox.to_string(), "virtualbox");
    }

    #[test]
    fn firmware_is_named_and_found_by_name() {
        assert_eq!("uefi".parse(), Ok(FirmwareKind::Uefi));
        assert_eq!("uefi-secure-boot".parse(), Ok(FirmwareKind::UefiSecureBoot));
        assert_eq!("bios".parse(), Ok(FirmwareKind::Bios));
        assert!("coreboot".parse::<FirmwareKind>().is_err());
        assert_eq!(FirmwareKind::UefiSecureBoot.to_string(), "uefi-secure-boot");
        assert_eq!(
            MachineSpec::new("test", "machines").firmware,
            FirmwareKind::Uefi
        );
    }

    #[test]
    fn the_factory_gives_the_adapter_that_was_asked_for() {
        for hypervisor in Hypervisor::ALL {
            let made = machine(hypervisor, MachineSpec::new("test", "machines"));
            assert_eq!(made.hypervisor(), hypervisor);
            assert!(!made.plan().is_empty());
        }
    }
}
