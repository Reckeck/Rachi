const DISPLAY_CLASS: u16 = 0x03;
const INTEL: u16 = 0x8086;
const AMD: u16 = 0x1002;
const NVIDIA: u16 = 0x10de;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciDevice {
    /// Base class and subclass: `0x0300` is a VGA controller.
    pub class: u16,
    pub vendor: u16,
    pub device: u16,
}

impl PciDevice {
    pub fn is_display(&self) -> bool {
        self.class >> 8 == DISPLAY_CLASS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuVendor {
    Intel,
    Amd,
    Nvidia,
}

fn hex(field: &str) -> Option<u16> {
    u16::from_str_radix(field, 16).ok()
}

/// The devices in `lspci -mm -n` output:
/// `00:02.0 "0300" "8086" "46a6" -r0c -p00 "17aa" "22e7"`.
/// A line that is not a device is left out.
pub fn pci_devices(listing: &str) -> Vec<PciDevice> {
    listing
        .lines()
        .filter_map(|line| {
            let mut quoted = line.split('"').skip(1).step_by(2);
            Some(PciDevice {
                class: hex(quoted.next()?)?,
                vendor: hex(quoted.next()?)?,
                device: hex(quoted.next()?)?,
            })
        })
        .collect()
}

/// One device from its `uevent` file under `/sys/bus/pci/devices`:
/// `PCI_CLASS=30000` (class, subclass, interface) and `PCI_ID=8086:46A6`.
pub fn pci_device(uevent: &str) -> Option<PciDevice> {
    let value = |key: &str| {
        uevent
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
    };
    let class = u32::from_str_radix(value("PCI_CLASS")?, 16).ok()?;
    let (vendor, device) = value("PCI_ID")?.split_once(':')?;
    Some(PciDevice {
        class: u16::try_from(class >> 8).ok()?,
        vendor: hex(vendor)?,
        device: hex(device)?,
    })
}

/// Makers of the display adapters among `devices`, each once, sorted.
/// An adapter of any other maker (a virtual machine's, for one) is left out.
pub fn gpu_vendors(devices: &[PciDevice]) -> Vec<GpuVendor> {
    let mut vendors: Vec<GpuVendor> = devices
        .iter()
        .filter(|device| device.is_display())
        .filter_map(|device| match device.vendor {
            INTEL => Some(GpuVendor::Intel),
            AMD => Some(GpuVendor::Amd),
            NVIDIA => Some(GpuVendor::Nvidia),
            _ => None,
        })
        .collect();
    vendors.sort_unstable();
    vendors.dedup();
    vendors
}
