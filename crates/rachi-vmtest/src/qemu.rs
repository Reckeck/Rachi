//! The QEMU command line, built as plain data. Nothing is spawned here.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::protocol::PORT_NAME;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Firmware {
    Bios,
    /// `vars_template` is copied to [`MachineConfig::uefi_vars`] before start.
    Uefi {
        code: PathBuf,
        vars_template: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boot {
    Kernel {
        kernel: PathBuf,
        initrd: PathBuf,
        cmdline: String,
    },
    Cdrom(PathBuf),
    Disk(PathBuf),
    /// Whatever the firmware finds on the machine's drives.
    Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accel {
    Kvm,
    Tcg,
}

/// What the guest gets as a video card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Graphics {
    /// A plain framebuffer: enough for consoles and firmware screens.
    Framebuffer,
    /// A card with 3D through virgl, rendered off-screen on the host.
    /// Wayland compositors need it: niri refuses a software renderer.
    /// The off-screen display is QEMU's D-Bus one with nobody connected:
    /// `egl-headless` crashes QEMU on every exit that is not a kill.
    Gl,
}

#[derive(Clone, Debug)]
pub struct MachineConfig {
    pub memory_mb: u32,
    pub cpus: u32,
    pub firmware: Firmware,
    pub boot: Boot,
    pub accel: Accel,
    pub graphics: Graphics,
    /// A disk next to what the machine boots from, as with a live medium and
    /// the disk it installs on. In the guest: `/dev/disk/by-id/virtio-target`.
    pub disk: Option<PathBuf>,
    /// A raw image the guest gets as a second disk, read-only. In the guest:
    /// [`READ_ONLY_DISK_GUEST_PATH`], wherever it stands among the disks.
    pub read_only_disk: Option<PathBuf>,
    /// Flushes of the guest stop at the host's page cache (`cache=unsafe`).
    pub volatile_disk: bool,
    /// Show the machine in a window instead of rendering off-screen.
    pub window: bool,
    /// Keep the UEFI variable store between starts instead of resetting it.
    pub keep_uefi_vars: bool,
    /// The firmware is a Secure Boot build: its variable store is writable
    /// in system management mode only, as such a build demands.
    pub secure_boot: bool,
    /// Holds the sockets, logs and the UEFI variable store.
    pub work_dir: PathBuf,
    pub qemu_binary: PathBuf,
    /// How long `Vm::start` waits for the QMP socket.
    pub qmp_connect_timeout: Duration,
}

/// Where the guest finds [`MachineConfig::read_only_disk`]: the serial of its
/// virtio device, so that the order of the disks does not matter.
pub const READ_ONLY_DISK_GUEST_PATH: &str = "/dev/disk/by-id/virtio-fixtures";

/// Doubles commas, QEMU's escape inside comma-separated option strings.
fn escape(path: &Path) -> String {
    path.to_string_lossy().replace(',', ",,")
}

impl MachineConfig {
    pub fn new(boot: Boot, work_dir: impl Into<PathBuf>) -> Self {
        Self {
            memory_mb: 2048,
            cpus: 2,
            firmware: Firmware::Bios,
            boot,
            accel: Accel::Kvm,
            graphics: Graphics::Framebuffer,
            disk: None,
            read_only_disk: None,
            volatile_disk: false,
            window: false,
            keep_uefi_vars: false,
            secure_boot: false,
            work_dir: work_dir.into(),
            qemu_binary: PathBuf::from("qemu-system-x86_64"),
            qmp_connect_timeout: Duration::from_secs(30),
        }
    }

    pub fn qmp_socket(&self) -> PathBuf {
        self.work_dir.join("qmp.sock")
    }

    pub fn agent_socket(&self) -> PathBuf {
        self.work_dir.join("agent.sock")
    }

    pub fn console_log(&self) -> PathBuf {
        self.work_dir.join("console.log")
    }

    pub fn uefi_vars(&self) -> PathBuf {
        self.work_dir.join("OVMF_VARS.fd")
    }

    pub fn arguments(&self) -> Vec<OsString> {
        let mut arguments: Vec<String> = Vec::new();
        let mut push = |parts: &[&str]| arguments.extend(parts.iter().map(|part| part.to_string()));
        let (accel, cpu) = match self.accel {
            Accel::Kvm => ("kvm", "host"),
            Accel::Tcg => ("tcg", "max"),
        };
        let smm = if self.secure_boot { ",smm=on" } else { "" };
        push(&["-machine", &format!("q35,accel={accel}{smm}")]);
        push(&["-cpu", cpu]);
        push(&["-m", &self.memory_mb.to_string()]);
        push(&["-smp", &self.cpus.to_string()]);
        push(&["-nodefaults", "-no-reboot", "-nic", "none"]);
        // The board's watchdog cannot reset the machine. QEMU leaves its
        // timer unhalted, Linux takes that for a watchdog the firmware
        // started and feeds it, and a kernel restored from hibernation feeds
        // it too late: the machine was reset right after every resume.
        push(&["-global", "ICH9-LPC.noreboot=on"]);
        match (self.graphics, self.window) {
            (Graphics::Framebuffer, false) => push(&["-display", "none", "-device", "virtio-vga"]),
            (Graphics::Framebuffer, true) => push(&["-display", "gtk", "-device", "virtio-vga"]),
            (Graphics::Gl, false) => {
                push(&["-display", "dbus,p2p=yes,gl=on", "-device", "virtio-vga-gl"])
            }
            (Graphics::Gl, true) => push(&["-display", "gtk,gl=on", "-device", "virtio-vga-gl"]),
        }
        if self.window {
            push(&[
                "-device",
                "qemu-xhci",
                "-device",
                "usb-tablet",
                "-device",
                "usb-kbd",
            ]);
        }
        if let Some(disk) = &self.disk {
            let cache = if self.volatile_disk {
                ",cache=unsafe"
            } else {
                ""
            };
            push(&[
                "-drive",
                &format!(
                    "file={},if=none,id=target,format=qcow2{cache}",
                    escape(disk)
                ),
            ]);
            push(&[
                "-device",
                "virtio-blk-pci,drive=target,serial=target,bootindex=1",
            ]);
        }
        if let Some(disk) = &self.read_only_disk {
            push(&[
                "-drive",
                &format!(
                    "file={},if=none,id=fixtures,format=raw,readonly=on",
                    escape(disk)
                ),
            ]);
            push(&["-device", "virtio-blk-pci,drive=fixtures,serial=fixtures"]);
        }
        push(&[
            "-qmp",
            &format!("unix:{},server=on,wait=off", escape(&self.qmp_socket())),
        ]);
        push(&["-device", "virtio-serial-pci"]);
        push(&[
            "-chardev",
            &format!(
                "socket,id=agent,path={},server=on,wait=off",
                escape(&self.agent_socket())
            ),
        ]);
        push(&[
            "-device",
            &format!("virtserialport,chardev=agent,name={PORT_NAME}"),
        ]);
        push(&[
            "-serial",
            &format!("file:{}", self.console_log().to_string_lossy()),
        ]);
        if let Firmware::Uefi { code, .. } = &self.firmware {
            push(&[
                "-drive",
                &format!("if=pflash,format=raw,readonly=on,file={}", escape(code)),
            ]);
            push(&[
                "-drive",
                &format!("if=pflash,format=raw,file={}", escape(&self.uefi_vars())),
            ]);
            if self.secure_boot {
                push(&["-global", "driver=cfi.pflash01,property=secure,value=on"]);
            }
        }
        match &self.boot {
            Boot::Kernel {
                kernel,
                initrd,
                cmdline,
            } => {
                push(&["-kernel", &kernel.to_string_lossy()]);
                push(&["-initrd", &initrd.to_string_lossy()]);
                push(&["-append", &format!("{cmdline} console=ttyS0")]);
            }
            Boot::Cdrom(iso) => {
                push(&[
                    "-drive",
                    &format!("file={},media=cdrom,readonly=on,if=none,id=cd", escape(iso)),
                ]);
                push(&["-device", "ide-cd,drive=cd,bootindex=0"]);
            }
            Boot::Firmware => {}
            Boot::Disk(disk) => {
                push(&[
                    "-drive",
                    &format!("file={},if=virtio,format=qcow2", escape(disk)),
                ]);
            }
        }
        arguments.into_iter().map(OsString::from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(config: &MachineConfig) -> Vec<String> {
        config
            .arguments()
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    fn cdrom_config() -> MachineConfig {
        MachineConfig::new(Boot::Cdrom("iso/rachi.iso".into()), "work")
    }

    #[test]
    fn full_command_line_for_a_bios_cdrom_kvm_machine() {
        let expected: Vec<String> = [
            "-machine",
            "q35,accel=kvm",
            "-cpu",
            "host",
            "-m",
            "2048",
            "-smp",
            "2",
            "-nodefaults",
            "-no-reboot",
            "-nic",
            "none",
            "-global",
            "ICH9-LPC.noreboot=on",
            "-display",
            "none",
            "-device",
            "virtio-vga",
            "-qmp",
            "unix:work/qmp.sock,server=on,wait=off",
            "-device",
            "virtio-serial-pci",
            "-chardev",
            "socket,id=agent,path=work/agent.sock,server=on,wait=off",
            "-device",
            "virtserialport,chardev=agent,name=org.rachios.testagent",
            "-serial",
            "file:work/console.log",
            "-drive",
            "file=iso/rachi.iso,media=cdrom,readonly=on,if=none,id=cd",
            "-device",
            "ide-cd,drive=cd,bootindex=0",
        ]
        .iter()
        .map(|part| part.to_string())
        .collect();
        assert_eq!(text(&cdrom_config()), expected);
    }

    #[test]
    fn tcg_switches_machine_and_cpu() {
        let mut config = cdrom_config();
        config.accel = Accel::Tcg;
        let arguments = text(&config);
        assert_eq!(arguments[1], "q35,accel=tcg");
        assert_eq!(arguments[3], "max");
    }

    #[test]
    fn memory_and_cpus_are_configurable() {
        let mut config = cdrom_config();
        config.memory_mb = 4096;
        config.cpus = 4;
        let arguments = text(&config);
        assert_eq!(arguments[5], "4096");
        assert_eq!(arguments[7], "4");
    }

    #[test]
    fn a_secure_boot_build_gets_its_variable_store_protected() {
        let mut config = cdrom_config();
        config.firmware = Firmware::Uefi {
            code: "fw/OVMF_CODE.secboot.fd".into(),
            vars_template: "fw/OVMF_VARS.fd".into(),
        };
        let plain = text(&config);
        assert!(!plain.iter().any(|argument| argument.contains("smm")));
        assert!(!plain.iter().any(|argument| argument.contains("pflash01")));

        config.secure_boot = true;
        let arguments = text(&config);
        assert_eq!(arguments[1], "q35,accel=kvm,smm=on");
        let protection = arguments
            .iter()
            .position(|argument| argument == "driver=cfi.pflash01,property=secure,value=on")
            .unwrap();
        assert_eq!(arguments[protection - 1], "-global");
        assert!(arguments[protection - 2].ends_with("OVMF_VARS.fd"));
    }

    #[test]
    fn uefi_adds_two_pflash_drives_before_the_boot_media() {
        let mut config = cdrom_config();
        config.firmware = Firmware::Uefi {
            code: "fw/OVMF_CODE.fd".into(),
            vars_template: "fw/OVMF_VARS.fd".into(),
        };
        let arguments = text(&config);
        let serial = arguments.iter().position(|a| a == "-serial").unwrap();
        assert_eq!(
            arguments[serial + 2..serial + 6],
            [
                "-drive",
                "if=pflash,format=raw,readonly=on,file=fw/OVMF_CODE.fd",
                "-drive",
                "if=pflash,format=raw,file=work/OVMF_VARS.fd",
            ]
        );
        assert_eq!(arguments[serial + 6], "-drive");
        assert!(arguments[serial + 7].starts_with("file=iso/rachi.iso"));
    }

    #[test]
    fn bios_has_no_pflash() {
        assert!(!text(&cdrom_config()).iter().any(|a| a.contains("pflash")));
    }

    #[test]
    fn kernel_boot_appends_the_serial_console() {
        let config = MachineConfig::new(
            Boot::Kernel {
                kernel: "k/vmlinuz".into(),
                initrd: "k/initrd.img".into(),
                cmdline: "quiet rd.debug".into(),
            },
            "work",
        );
        let arguments = text(&config);
        let tail = &arguments[arguments.len() - 6..];
        assert_eq!(
            tail,
            [
                "-kernel",
                "k/vmlinuz",
                "-initrd",
                "k/initrd.img",
                "-append",
                "quiet rd.debug console=ttyS0"
            ]
        );
    }

    #[test]
    fn a_volatile_disk_is_not_forced_to_the_hosts_disk() {
        let mut config = cdrom_config();
        config.disk = Some(PathBuf::from("disk/target.qcow2"));
        let drive = "file=disk/target.qcow2,if=none,id=target,format=qcow2";
        assert!(text(&config).contains(&drive.to_owned()));
        config.volatile_disk = true;
        assert!(text(&config).contains(&format!("{drive},cache=unsafe")));
    }

    #[test]
    fn a_read_only_disk_is_a_second_raw_drive_found_by_its_serial() {
        let mut config = cdrom_config();
        config.disk = Some(PathBuf::from("disk/target.qcow2"));
        assert!(
            !text(&config)
                .iter()
                .any(|argument| argument.contains("fixtures"))
        );

        config.read_only_disk = Some(PathBuf::from("fix,tures/packages.img"));
        let arguments = text(&config);
        let drive = arguments
            .iter()
            .position(|argument| argument.contains("id=fixtures"))
            .unwrap();
        assert_eq!(arguments[drive - 1], "-drive");
        assert_eq!(
            arguments[drive],
            "file=fix,,tures/packages.img,if=none,id=fixtures,format=raw,readonly=on"
        );
        assert_eq!(
            arguments[drive + 2],
            "virtio-blk-pci,drive=fixtures,serial=fixtures"
        );
        let system = arguments
            .iter()
            .position(|argument| argument.contains("serial=target"))
            .unwrap();
        assert!(system < drive, "the system disk is declared first");
        assert!(arguments[system].ends_with("bootindex=1"));
        assert!(!arguments[drive + 2].contains("bootindex"));
        assert!(READ_ONLY_DISK_GUEST_PATH.ends_with("virtio-fixtures"));
    }

    #[test]
    fn disk_boot_uses_virtio_qcow2() {
        let config = MachineConfig::new(Boot::Disk("disk/root.qcow2".into()), "work");
        let arguments = text(&config);
        assert_eq!(
            arguments[arguments.len() - 2..],
            ["-drive", "file=disk/root.qcow2,if=virtio,format=qcow2"]
        );
    }

    #[test]
    fn commas_in_paths_are_doubled_in_option_strings() {
        let mut config = MachineConfig::new(Boot::Disk("a,b/root.qcow2".into()), "w,d");
        config.firmware = Firmware::Uefi {
            code: "c,d/code.fd".into(),
            vars_template: "e,f/vars.fd".into(),
        };
        let arguments = text(&config);
        for expected in [
            "unix:w,,d/qmp.sock,server=on,wait=off",
            "socket,id=agent,path=w,,d/agent.sock,server=on,wait=off",
            "if=pflash,format=raw,readonly=on,file=c,,d/code.fd",
            "if=pflash,format=raw,file=w,,d/OVMF_VARS.fd",
            "file=a,,b/root.qcow2,if=virtio,format=qcow2",
        ] {
            assert!(
                arguments.iter().any(|a| a == expected),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn helper_paths_live_in_the_work_dir() {
        let config = cdrom_config();
        assert_eq!(config.qmp_socket(), Path::new("work/qmp.sock"));
        assert_eq!(config.agent_socket(), Path::new("work/agent.sock"));
        assert_eq!(config.console_log(), Path::new("work/console.log"));
        assert_eq!(config.uefi_vars(), Path::new("work/OVMF_VARS.fd"));
        assert_eq!(config.qemu_binary, Path::new("qemu-system-x86_64"));
    }

    #[test]
    fn gl_graphics_use_the_virgl_card_and_an_off_screen_display() {
        let mut config = MachineConfig::new(Boot::Cdrom("a.iso".into()), "work");
        config.graphics = Graphics::Gl;
        let arguments: Vec<String> = config
            .arguments()
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["-display", "dbus,p2p=yes,gl=on"])
        );
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["-device", "virtio-vga-gl"])
        );
        assert!(!arguments.contains(&"virtio-vga".to_owned()));
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.contains("egl-headless"))
        );
    }
}
