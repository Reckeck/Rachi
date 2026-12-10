//! Which packages a machine's hardware asks for.

use hwprobe::{CpuVendor, GpuVendor, Hardware};

use crate::plan::every_target_package;

const MICROCODE_HOOK: &str = "microcode";
/// The hook the microcode one goes in front of, as in the distribution's own order.
const HOOK_AFTER_MICROCODE: &str = "modconf";

const CPU_VENDORS: &[CpuVendor] = &[CpuVendor::Intel, CpuVendor::Amd];
const GPU_VENDORS: &[GpuVendor] = &[GpuVendor::Intel, GpuVendor::Amd, GpuVendor::Nvidia];

fn microcode_package(vendor: CpuVendor) -> &'static str {
    match vendor {
        CpuVendor::Intel => "intel-ucode",
        CpuVendor::Amd => "amd-ucode",
    }
}

/// OpenGL for every adapter comes with the session's own packages; this is
/// what a maker's adapter needs on top of that.
fn gpu_packages(vendor: GpuVendor) -> &'static [&'static str] {
    match vendor {
        GpuVendor::Intel => &["vulkan-intel"],
        GpuVendor::Amd => &["vulkan-radeon"],
        GpuVendor::Nvidia => &[],
    }
}

/// The packages the `hwdrivers` step installs on a machine with this hardware.
pub fn hardware_packages(hardware: &Hardware) -> Vec<String> {
    let microcode = hardware.cpu.map(microcode_package);
    let graphics = hardware
        .gpus
        .iter()
        .flat_map(|vendor| gpu_packages(*vendor).iter().copied());
    microcode
        .into_iter()
        .chain(graphics)
        .map(str::to_owned)
        .collect()
}

fn every_hardware() -> Hardware {
    Hardware {
        cpu: None,
        gpus: GPU_VENDORS.to_vec(),
    }
}

/// Every package an installation may ask the live medium for: what goes on
/// each machine and what only some hardware needs. The medium's repository
/// is built from this list.
pub fn repository_packages(compositors: &[String]) -> Vec<String> {
    let mut packages = every_target_package(compositors);
    packages.extend(
        CPU_VENDORS
            .iter()
            .map(|vendor| microcode_package(*vendor).to_owned()),
    );
    packages.extend(hardware_packages(&every_hardware()));
    packages
}

/// Microcode is loaded from the boot image, so a machine that gets a
/// microcode package gets the hook that puts it there.
pub(crate) fn initramfs_hooks(mut hooks: Vec<String>, hardware: &Hardware) -> Vec<String> {
    if hardware.cpu.is_some() {
        let position = hooks
            .iter()
            .position(|hook| hook == HOOK_AFTER_MICROCODE)
            .unwrap_or(hooks.len());
        hooks.insert(position, MICROCODE_HOOK.to_owned());
    }
    hooks
}

#[cfg(test)]
mod tests {
    use rachi_boot::BootScheme;

    use super::*;
    use crate::plan::target_packages;

    fn hardware(cpu: Option<CpuVendor>, gpus: &[GpuVendor]) -> Hardware {
        Hardware {
            cpu,
            gpus: gpus.to_vec(),
        }
    }

    #[test]
    fn a_processor_gets_its_makers_microcode() {
        assert_eq!(
            hardware_packages(&hardware(Some(CpuVendor::Intel), &[])),
            ["intel-ucode"]
        );
        assert_eq!(
            hardware_packages(&hardware(Some(CpuVendor::Amd), &[])),
            ["amd-ucode"]
        );
    }

    #[test]
    fn each_display_adapter_adds_what_its_maker_needs() {
        assert_eq!(
            hardware_packages(&hardware(
                Some(CpuVendor::Amd),
                &[GpuVendor::Intel, GpuVendor::Amd]
            )),
            ["amd-ucode", "vulkan-intel", "vulkan-radeon"]
        );
        assert_eq!(
            hardware_packages(&hardware(None, &[GpuVendor::Nvidia])),
            [] as [&str; 0]
        );
    }

    #[test]
    fn a_machine_with_nothing_known_gets_nothing() {
        assert!(hardware_packages(&Hardware::default()).is_empty());
    }

    #[test]
    fn the_repository_holds_what_any_hardware_may_ask_for() {
        let compositors = ["niri".to_owned()];
        let offered = repository_packages(&compositors);
        for scheme in [BootScheme::Uefi, BootScheme::Bios] {
            for package in target_packages(&compositors, scheme) {
                assert!(offered.contains(&package), "{package} is missing");
            }
        }
        for cpu in CPU_VENDORS {
            let asked = hardware_packages(&hardware(Some(*cpu), GPU_VENDORS));
            for package in asked {
                assert!(offered.contains(&package), "{package} is missing");
            }
        }
        let mut unique = offered.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), offered.len());
    }

    #[test]
    fn the_microcode_hook_goes_in_only_with_a_microcode_package() {
        let hooks = || {
            vec![
                "base".to_owned(),
                "systemd".to_owned(),
                "modconf".to_owned(),
            ]
        };
        assert_eq!(
            initramfs_hooks(hooks(), &hardware(Some(CpuVendor::Intel), &[])),
            ["base", "systemd", "microcode", "modconf"]
        );
        assert_eq!(
            initramfs_hooks(hooks(), &hardware(None, &[GpuVendor::Amd])),
            hooks()
        );
    }
}
