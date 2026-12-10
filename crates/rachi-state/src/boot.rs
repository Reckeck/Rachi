//! How the installed system starts.
//!
//! Two files are asked, each about what it knows. The install record says
//! that RachiOS's installer set this machine up; the kernel preset says
//! which of the installer's two layouts is built for the boot loader now.
//! The preset alone is not enough: every stock preset builds an initramfs
//! and no unified image, so any machine installed by something else would
//! pass for a BIOS installation of ours. A record that names its firmware
//! has to agree with the preset. The files of the boot loader are not
//! asked: the boot partition is closed to a normal user, and both of these
//! anybody may read.

use rachi_boot::{BootLayout, BootScheme};
use rachi_host::Host;
use rachi_paths::SystemPaths;
use schemars::JsonSchema;
use serde::Serialize;

use crate::Install;

/// The answer that left the choice to the installer: the record then does
/// not say which firmware it found.
const RECORDED_AUTO: &str = "auto";
const RECORDED_UEFI: &str = "uefi";
const RECORDED_BIOS: &str = "bios";

/// How the system starts and what that makes possible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Boot {
    pub scheme: BootScheme,
    /// The capabilities of this way of starting, sorted: `boot.uki`,
    /// `boot.secureboot` and `boot.tpm`, or `boot.bios`.
    pub caps: Vec<String>,
}

impl Boot {
    pub fn of(layout: &BootLayout) -> Self {
        Self {
            scheme: layout.scheme,
            caps: layout
                .caps()
                .iter()
                .map(|cap| cap.name().to_owned())
                .collect(),
        }
    }
}

/// What can be said of the way an installed system starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstalledBoot {
    /// The record and the preset agree.
    Known(BootLayout),
    /// RachiOS's installer left no record: nothing is assumed.
    NotOurs,
    /// There is a record, and the reason why it decides nothing.
    Unclear(String),
}

/// Reads the install record and the kernel preset. Only reads, and only
/// what a normal user may read.
pub fn installed_boot(host: &mut dyn Host, paths: &SystemPaths) -> InstalledBoot {
    let (record_path, preset_path) = (paths.install_record(), paths.kernel_preset());
    let mut text_of = |path| match host.read(path) {
        Ok(content) => Ok(content.map(|content| String::from_utf8_lossy(&content).into_owned())),
        Err(cause) => Err(cause.to_string()),
    };
    let record = match text_of(&record_path) {
        Ok(Some(record)) => record,
        Ok(None) => return InstalledBoot::NotOurs,
        Err(reason) => return InstalledBoot::Unclear(reason),
    };
    let install = match Install::from_toml(&record) {
        Ok(install) => install,
        Err(reason) => {
            return InstalledBoot::Unclear(format!("{}: {reason}", record_path.display()));
        }
    };
    let recorded = match install.firmware.as_deref() {
        None | Some(RECORDED_AUTO) => None,
        Some(RECORDED_UEFI) => Some(BootScheme::Uefi),
        Some(RECORDED_BIOS) => Some(BootScheme::Bios),
        Some(other) => {
            return InstalledBoot::Unclear(format!(
                "{} names the firmware `{other}`",
                record_path.display()
            ));
        }
    };
    let preset = match text_of(&preset_path) {
        Ok(Some(preset)) => preset,
        Ok(None) => {
            return InstalledBoot::Unclear(format!("{} is not there", preset_path.display()));
        }
        Err(reason) => return InstalledBoot::Unclear(reason),
    };
    let Some(built) = BootLayout::from_preset(&preset) else {
        return InstalledBoot::Unclear(format!(
            "{} builds neither a unified kernel image nor an initramfs",
            preset_path.display()
        ));
    };
    match recorded {
        Some(recorded) if recorded != built.scheme => InstalledBoot::Unclear(format!(
            "{} is of an installation for {}, and {} builds what one for {} starts",
            record_path.display(),
            name_of(recorded),
            preset_path.display(),
            name_of(built.scheme)
        )),
        _ => InstalledBoot::Known(built),
    }
}

fn name_of(scheme: BootScheme) -> &'static str {
    match scheme {
        BootScheme::Uefi => "UEFI",
        BootScheme::Bios => "BIOS",
    }
}
