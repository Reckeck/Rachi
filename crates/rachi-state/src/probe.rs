use std::path::Path;

use rachi_host::Host;
use rachi_paths::SystemPaths;
use serde::Deserialize;

use crate::{
    Boot, CpuVendor, FailedUnit, Firmware, GpuVendor, Install, InstalledBoot, OsRelease, Root,
    Unavailable, Units, installed_boot,
};

const LIST_MOUNT: &[&str] = &["findmnt", "--json", "--output", "FSTYPE,OPTIONS"];
const LIST_FAILED_UNITS: &[&str] = &["systemctl", "--failed", "--output=json", "--no-pager"];
const LIST_PCI_DEVICES: &[&str] = &["lspci", "-mm", "-n"];

/// Asks the system one part at a time and remembers what it could not learn.
pub struct Probe<'system> {
    host: &'system mut dyn Host,
    paths: &'system SystemPaths,
    unavailable: Vec<Unavailable>,
}

#[derive(Deserialize)]
struct MountListing {
    filesystems: Vec<Mount>,
}

#[derive(Deserialize)]
struct Mount {
    fstype: String,
    options: String,
}

#[derive(Deserialize)]
struct ListedUnit {
    unit: String,
    load: String,
    active: String,
    sub: String,
}

impl<'system> Probe<'system> {
    pub fn new(host: &'system mut dyn Host, paths: &'system SystemPaths) -> Self {
        Self {
            host,
            paths,
            unavailable: Vec::new(),
        }
    }

    pub fn into_unavailable(self) -> Vec<Unavailable> {
        self.unavailable
    }

    fn gap(&mut self, part: &str, reason: impl Into<String>) {
        self.unavailable.push(Unavailable {
            part: part.to_owned(),
            reason: reason.into(),
        });
    }

    /// Reads a part through `read`; the reason it gives becomes the gap `part`.
    pub fn learn<Part>(
        &mut self,
        part: &str,
        read: impl FnOnce(&mut dyn Host, &SystemPaths) -> Result<Part, String>,
    ) -> Option<Part> {
        match read(&mut *self.host, self.paths) {
            Ok(learned) => Some(learned),
            Err(reason) => {
                self.gap(part, reason);
                None
            }
        }
    }

    fn text(&mut self, path: &Path) -> Result<Option<String>, String> {
        match self.host.read(path) {
            Ok(Some(content)) => Ok(Some(String::from_utf8_lossy(&content).into_owned())),
            Ok(None) => Ok(None),
            Err(cause) => Err(cause.to_string()),
        }
    }

    fn expected_text(&mut self, part: &str, path: &Path) -> Option<String> {
        match self.text(path) {
            Ok(Some(text)) => Some(text),
            Ok(None) => {
                self.gap(part, format!("{} is not there", path.display()));
                None
            }
            Err(reason) => {
                self.gap(part, reason);
                None
            }
        }
    }

    fn answer(&mut self, part: &str, argv: &[&str]) -> Option<String> {
        let finished = self
            .host
            .query(argv)
            .and_then(|output| output.checked(argv));
        match finished {
            Ok(output) => Some(output.stdout_text()),
            Err(cause) => {
                self.gap(part, cause.to_string());
                None
            }
        }
    }

    fn flag(&mut self, path: &Path) -> bool {
        self.host.exists(path).unwrap_or(false)
    }

    pub fn os_release(&mut self) -> Option<OsRelease> {
        let path = self.paths.os_release();
        let text = self.expected_text("versions.os", &path)?;
        let field = |name: &str| {
            text.lines().find_map(|line| {
                let value = line.strip_prefix(name)?.strip_prefix('=')?;
                Some(value.trim().trim_matches(['"', '\'']).to_owned())
            })
        };
        let Some(id) = field("ID") else {
            self.gap("versions.os", format!("{} has no ID", path.display()));
            return None;
        };
        Some(OsRelease {
            id,
            name: field("NAME"),
            version_id: field("VERSION_ID"),
            build_id: field("BUILD_ID"),
        })
    }

    pub fn kernel(&mut self) -> Option<String> {
        let path = self.paths.kernel_release();
        self.expected_text("versions.kernel", &path)
            .map(|text| text.trim().to_owned())
    }

    pub fn cpu_vendor(&mut self) -> Option<CpuVendor> {
        let path = self.paths.cpu_table();
        let text = self.expected_text("hardware.cpu_vendor", &path)?;
        hwprobe::cpu_vendor(&text).map(|vendor| match vendor {
            hwprobe::CpuVendor::Intel => CpuVendor::Intel,
            hwprobe::CpuVendor::Amd => CpuVendor::Amd,
        })
    }

    pub fn memory_bytes(&mut self) -> Option<u64> {
        const PART: &str = "hardware.memory_bytes";
        let path = self.paths.memory_table();
        let text = self.expected_text(PART, &path)?;
        let bytes = hwprobe::memory_bytes(&text);
        if bytes.is_none() {
            self.gap(PART, format!("{} has no MemTotal", path.display()));
        }
        bytes
    }

    pub fn gpu_vendors(&mut self) -> Option<Vec<GpuVendor>> {
        let listing = self.answer("hardware.gpu_vendors", LIST_PCI_DEVICES)?;
        let vendors = hwprobe::gpu_vendors(&hwprobe::pci_devices(&listing));
        Some(
            vendors
                .into_iter()
                .map(|vendor| match vendor {
                    hwprobe::GpuVendor::Intel => GpuVendor::Intel,
                    hwprobe::GpuVendor::Amd => GpuVendor::Amd,
                    hwprobe::GpuVendor::Nvidia => GpuVendor::Nvidia,
                })
                .collect(),
        )
    }

    pub fn firmware(&mut self) -> Firmware {
        let interface = self.paths.efi_interface();
        if self.flag(&interface) {
            Firmware::Uefi
        } else {
            Firmware::Bios
        }
    }

    pub fn install(&mut self) -> Option<Install> {
        let path = self.paths.install_record();
        let text = match self.text(&path) {
            Ok(text) => text?,
            Err(reason) => {
                self.gap("install", reason);
                return None;
            }
        };
        match Install::from_toml(&text) {
            Ok(install) => Some(install),
            Err(reason) => {
                self.gap("install", format!("{}: {reason}", path.display()));
                None
            }
        }
    }

    pub fn boot(&mut self) -> Option<Boot> {
        match installed_boot(&mut *self.host, self.paths) {
            InstalledBoot::Known(layout) => Some(Boot::of(&layout)),
            InstalledBoot::NotOurs => None,
            InstalledBoot::Unclear(reason) => {
                let record_unread = self.unavailable.iter().any(|gap| gap.part == "install");
                if !record_unread {
                    self.gap("boot", reason);
                }
                None
            }
        }
    }

    pub fn root(&mut self) -> Root {
        let mount = self.root_mount();
        let options: Vec<&str> = mount
            .as_ref()
            .map(|mount| mount.options.split(',').collect())
            .unwrap_or_default();
        let subvolume = options.iter().find_map(|option| {
            let path = option.strip_prefix("subvol=")?;
            Some(path.trim_start_matches('/').to_owned())
        });
        let read_only = mount.as_ref().map(|_| options.contains(&"ro"));
        let snapboot_flag = self.paths.snapboot_flag();
        let reboot_flag = self.paths.reboot_flag();
        Root {
            fstype: mount.map(|mount| mount.fstype),
            subvolume,
            read_only,
            snapshot_boot: self.flag(&snapboot_flag),
            reboot_pending: self.flag(&reboot_flag),
        }
    }

    fn root_mount(&mut self) -> Option<Mount> {
        let target = self.paths.root().to_string_lossy().into_owned();
        let mut argv = LIST_MOUNT.to_vec();
        argv.push(&target);
        let listing = self.answer("root", &argv)?;
        let parsed = serde_json::from_str::<MountListing>(&listing)
            .map_err(|cause| cause.to_string())
            .and_then(|listing| {
                listing
                    .filesystems
                    .into_iter()
                    .next()
                    .ok_or_else(|| "no file system is listed".to_owned())
            });
        match parsed {
            Ok(mount) => Some(mount),
            Err(reason) => {
                self.gap("root", format!("{}: {reason}", argv.join(" ")));
                None
            }
        }
    }

    pub fn units(&mut self) -> Option<Units> {
        let listing = self.answer("units", LIST_FAILED_UNITS)?;
        match serde_json::from_str::<Vec<ListedUnit>>(&listing) {
            Ok(listed) => {
                let mut failed: Vec<FailedUnit> = listed
                    .into_iter()
                    .map(|unit| FailedUnit {
                        unit: unit.unit,
                        load: unit.load,
                        active: unit.active,
                        sub: unit.sub,
                    })
                    .collect();
                failed.sort_by(|first, second| first.unit.cmp(&second.unit));
                Some(Units { failed })
            }
            Err(cause) => {
                self.gap("units", format!("{}: {cause}", LIST_FAILED_UNITS.join(" ")));
                None
            }
        }
    }
}
