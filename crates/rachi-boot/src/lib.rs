//! The one seam between UEFI and BIOS.
//!
//! Which firmware starts the machine is asked twice in the whole system:
//! when an installation is planned, and when an installed system is read
//! (`BootLayout::from_preset`). Everything after that works with the
//! `BootLayout` those two places hand out and never asks again.
//!
//! Nothing here touches the system: these are names, and the text of the
//! boot loader's configuration.

pub mod limine;

use std::fmt;

use rachi_caps::{CapSet, boot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const BOOT_VOLUME: &str = "boot():/";
const UEFI_MOUNT: &str = "efi";
const BIOS_MOUNT: &str = "boot";
const UKI_FILE: &str = "EFI/Linux/rachios.efi";
const KERNEL_FILE: &str = "vmlinuz-linux";
const INITRAMFS_FILE: &str = "initramfs-linux.img";
const ROOT_CONFIG: &str = "limine.conf";
const OWN_DIRECTORY_CONFIG: &str = "limine/limine.conf";
const SIDE_INFIX: &str = ".rollback-";
const PRESET_UKI: &str = "default_uki";
const PRESET_IMAGE: &str = "default_image";

/// How the machine starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BootScheme {
    /// The firmware starts the boot loader as a file; the loader starts one
    /// signed image. What was written before there was a choice is this.
    #[default]
    Uefi,
    /// The firmware starts the first sector of the disk; the loader starts a
    /// kernel and an initramfs it is told about in its configuration.
    Bios,
}

impl BootScheme {
    pub fn is_uefi(&self) -> bool {
        *self == Self::Uefi
    }
}

/// The firmware's name, as people say it.
impl fmt::Display for BootScheme {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Uefi => "UEFI",
            Self::Bios => "BIOS",
        })
    }
}

/// What the boot loader starts. A unified kernel image is written as its
/// path alone, the way it was written before there was a second kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BootImage {
    /// One image holding the kernel, the initramfs and the command line.
    Uki(String),
    /// Two files; the command line is in the boot loader's configuration.
    Pair { kernel: String, initramfs: String },
}

impl BootImage {
    /// The unified kernel image, where there is one.
    pub fn uki(&self) -> Option<&str> {
        match self {
            Self::Uki(image) => Some(image),
            Self::Pair { .. } => None,
        }
    }

    /// Every file of the image.
    pub fn files(&self) -> Vec<&str> {
        match self {
            Self::Uki(image) => vec![image],
            Self::Pair { kernel, initramfs } => vec![kernel, initramfs],
        }
    }

    fn map(&self, rename: impl Fn(&str) -> String) -> Self {
        match self {
            Self::Uki(image) => Self::Uki(rename(image)),
            Self::Pair { kernel, initramfs } => Self::Pair {
                kernel: rename(kernel),
                initramfs: rename(initramfs),
            },
        }
    }
}

/// What lies on the boot partition and where. Paths are relative to the
/// partition's own root, which is also how the boot loader sees them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootLayout {
    pub scheme: BootScheme,
    /// Where the boot partition is mounted, relative to the root.
    pub mount: &'static str,
    /// The configuration the boot loader reads.
    pub loader_config: String,
    /// The configuration it reads when the first one is missing.
    pub fallback_config: Option<String>,
    pub image: BootImage,
}

/// The value a shell assignment gives `key`, when the file has one that is
/// not empty.
fn assigned<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(|value| value.trim().trim_matches(['"', '\'']))
        .find(|value| !value.is_empty())
}

impl BootLayout {
    pub fn of(scheme: BootScheme) -> Self {
        match scheme {
            BootScheme::Uefi => Self {
                scheme,
                mount: UEFI_MOUNT,
                loader_config: ROOT_CONFIG.to_owned(),
                fallback_config: None,
                image: BootImage::Uki(UKI_FILE.to_owned()),
            },
            BootScheme::Bios => Self {
                scheme,
                mount: BIOS_MOUNT,
                loader_config: OWN_DIRECTORY_CONFIG.to_owned(),
                fallback_config: Some(ROOT_CONFIG.to_owned()),
                image: BootImage::Pair {
                    kernel: KERNEL_FILE.to_owned(),
                    initramfs: INITRAMFS_FILE.to_owned(),
                },
            },
        }
    }

    /// The layout of an installed system, told by its kernel preset: one
    /// that builds a unified image is UEFI, one that builds only an
    /// initramfs is BIOS, anything else is not a system of ours.
    pub fn from_preset(preset: &str) -> Option<Self> {
        if assigned(preset, PRESET_UKI).is_some() {
            return Some(Self::of(BootScheme::Uefi));
        }
        assigned(preset, PRESET_IMAGE).map(|_| Self::of(BootScheme::Bios))
    }

    /// What this way of starting makes possible.
    pub fn caps(&self) -> CapSet {
        match self.scheme {
            BootScheme::Uefi => CapSet::of(&boot::UEFI_SET),
            BootScheme::Bios => CapSet::of(&boot::BIOS_SET),
        }
    }

    /// The names of a second generation kept beside the first while a
    /// rollback is under way. What the boot loader is pointed at with one
    /// rename gets a name of its own: the image itself, or the configuration
    /// that names the pair.
    pub fn side(&self, id: &str) -> Self {
        let beside = |name: &str| format!("{name}{SIDE_INFIX}{id}");
        let image = self.image.map(beside);
        match image {
            BootImage::Uki(_) => Self {
                image,
                ..self.clone()
            },
            BootImage::Pair { .. } => Self {
                image,
                loader_config: beside(&self.loader_config),
                fallback_config: None,
                ..self.clone()
            },
        }
    }

    /// The image as paths inside the installed system.
    pub fn image_in_system(&self) -> BootImage {
        self.image.map(|file| format!("/{}/{file}", self.mount))
    }

    /// What a menu entry of the boot loader says to start this image.
    /// `command_line` goes into the entry only where the image has none of
    /// its own.
    pub fn entry(&self, command_line: &str) -> limine::EntryBoot {
        let on_volume = |file: &str| format!("{BOOT_VOLUME}{file}");
        match &self.image {
            BootImage::Uki(image) => limine::EntryBoot::Efi {
                path: on_volume(image),
            },
            BootImage::Pair { kernel, initramfs } => limine::EntryBoot::Linux {
                kernel: limine::FileRef::new(on_volume(kernel)),
                initramfs: limine::FileRef::new(on_volume(initramfs)),
                cmdline: command_line.to_owned(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uefi_keeps_one_image_on_the_partition_mounted_at_efi() {
        let layout = BootLayout::of(BootScheme::Uefi);
        assert_eq!(layout.mount, "efi");
        assert_eq!(layout.loader_config, "limine.conf");
        assert_eq!(layout.fallback_config, None);
        assert_eq!(
            layout.image_in_system(),
            BootImage::Uki("/efi/EFI/Linux/rachios.efi".to_owned())
        );
        let names: Vec<&str> = layout.caps().iter().map(|cap| cap.name()).collect();
        assert_eq!(names, ["boot.secureboot", "boot.tpm", "boot.uki"]);
    }

    #[test]
    fn bios_keeps_a_pair_and_two_configurations_on_the_partition_mounted_at_boot() {
        let layout = BootLayout::of(BootScheme::Bios);
        assert_eq!(layout.mount, "boot");
        assert_eq!(layout.loader_config, "limine/limine.conf");
        assert_eq!(layout.fallback_config.as_deref(), Some("limine.conf"));
        let BootImage::Pair { kernel, initramfs } = layout.image_in_system() else {
            panic!("BIOS starts two files")
        };
        assert_eq!(kernel, format!("/{}/vmlinuz-linux", layout.mount));
        assert_eq!(initramfs, format!("/{}/initramfs-linux.img", layout.mount));
        let names: Vec<&str> = layout.caps().iter().map(|cap| cap.name()).collect();
        assert_eq!(names, ["boot.bios"]);
    }

    #[test]
    fn the_kernel_preset_tells_which_layout_an_installed_system_has() {
        let uefi = "ALL_kver=\"/vmlinuz\"\nPRESETS=('default')\ndefault_image=\"/initramfs.img\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n";
        let bios = "ALL_kver=\"/vmlinuz\"\nPRESETS=('default')\ndefault_image='/initramfs.img'\n";
        assert_eq!(
            BootLayout::from_preset(uefi),
            Some(BootLayout::of(BootScheme::Uefi))
        );
        assert_eq!(
            BootLayout::from_preset(bios),
            Some(BootLayout::of(BootScheme::Bios))
        );
        assert_eq!(BootLayout::from_preset("PRESETS=('default')\n"), None);
        assert_eq!(BootLayout::from_preset(""), None);
    }

    #[test]
    fn a_preset_line_that_is_commented_out_or_empty_does_not_count() {
        let commented = "default_image=\"/initramfs.img\"\n#default_uki=\"/efi/x.efi\"\n";
        assert_eq!(
            BootLayout::from_preset(commented).map(|layout| layout.scheme),
            Some(BootScheme::Bios)
        );
        assert_eq!(BootLayout::from_preset("default_uki=\"\"\n"), None);
        assert_eq!(
            BootLayout::from_preset("  default_uki = '/efi/x.efi'\n"),
            None,
            "a shell assignment has no spaces around ="
        );
    }

    #[test]
    fn the_side_generation_of_uefi_is_another_image_under_the_same_configuration() {
        let side = BootLayout::of(BootScheme::Uefi).side("6b1a2f3b");
        assert_eq!(
            side.image_in_system(),
            BootImage::Uki("/efi/EFI/Linux/rachios.efi.rollback-6b1a2f3b".to_owned())
        );
        assert_eq!(side.loader_config, "limine.conf");
    }

    #[test]
    fn the_side_generation_of_bios_is_another_pair_named_by_another_configuration() {
        let side = BootLayout::of(BootScheme::Bios).side("6b1a2f3b");
        assert_eq!(
            side.image,
            BootImage::Pair {
                kernel: "vmlinuz-linux.rollback-6b1a2f3b".to_owned(),
                initramfs: "initramfs-linux.img.rollback-6b1a2f3b".to_owned(),
            }
        );
        assert_eq!(side.loader_config, "limine/limine.conf.rollback-6b1a2f3b");
        assert_eq!(side.fallback_config, None);
        assert_eq!(side.mount, "boot");
    }

    #[test]
    fn a_unified_image_is_written_as_its_path_and_a_pair_as_its_two_files() {
        let uki = BootLayout::of(BootScheme::Uefi).image_in_system();
        assert_eq!(
            serde_json::to_string(&uki).unwrap(),
            "\"/efi/EFI/Linux/rachios.efi\""
        );
        let pair = BootLayout::of(BootScheme::Bios).image;
        let text = serde_json::to_string(&pair).unwrap();
        assert_eq!(
            text,
            "{\"kernel\":\"vmlinuz-linux\",\"initramfs\":\"initramfs-linux.img\"}"
        );
        assert_eq!(serde_json::from_str::<BootImage>(&text).unwrap(), pair);
        assert_eq!(
            serde_json::from_str::<BootImage>("\"/efi/EFI/Linux/rachios.efi\"").unwrap(),
            uki
        );
        assert_eq!(
            serde_json::to_string(&BootScheme::Bios).unwrap(),
            "\"bios\""
        );
        assert_eq!(BootScheme::default(), BootScheme::Uefi);
        assert_eq!(BootScheme::Bios.to_string(), "BIOS");
        assert_eq!(BootScheme::Uefi.to_string(), "UEFI");
    }
}
