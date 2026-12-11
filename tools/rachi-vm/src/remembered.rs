//! What a machine's folder remembers of how it was made, so that a later
//! command without the option means the same machine.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use rachi_agent::AgentError;
use rachi_vmtest::FirmwareKind;

use crate::errors;

const FIRMWARE_RECORD: &str = "firmware";

/// The firmware a command is for: the one asked for, else the recorded one,
/// else UEFI. Asking for another than the recorded one is refused.
pub fn firmware(folder: &Path, asked: Option<FirmwareKind>) -> Result<FirmwareKind, AgentError> {
    let path = folder.join(FIRMWARE_RECORD);
    let recorded = match fs::read_to_string(&path) {
        Ok(text) => Some(text.trim().parse::<FirmwareKind>().map_err(|message| {
            AgentError::invalid_input(format!("{}: {message}", path.display()))
        })?),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            return Err(AgentError::invalid_input(format!(
                "{}: {error}",
                path.display()
            )));
        }
    };
    match (asked, recorded) {
        (Some(asked), Some(recorded)) if asked != recorded => Err(AgentError::new(
            errors::FIRMWARE_MISMATCH,
            format!(
                "the machine was made with --firmware {recorded}, not {asked}; \
                 delete it to make it again"
            ),
        )
        .detail("recorded", recorded.name())
        .detail("asked", asked.name())),
        (Some(firmware), _) | (None, Some(firmware)) => Ok(firmware),
        (None, None) => Ok(FirmwareKind::default()),
    }
}

/// Keeps the firmware of a machine that now exists. Done once: the record of
/// a machine is never rewritten.
pub fn remember_firmware(folder: &Path, firmware: FirmwareKind) -> Result<(), AgentError> {
    let path = folder.join(FIRMWARE_RECORD);
    if path.exists() {
        return Ok(());
    }
    fs::write(&path, firmware.name())
        .map_err(|error| AgentError::invalid_input(format!("{}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_without_a_record_gets_what_is_asked_or_uefi() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(firmware(folder.path(), None).unwrap(), FirmwareKind::Uefi);
        assert_eq!(
            firmware(folder.path(), Some(FirmwareKind::Bios)).unwrap(),
            FirmwareKind::Bios
        );
    }

    #[test]
    fn a_later_command_without_the_option_uses_the_recorded_firmware() {
        let folder = tempfile::tempdir().unwrap();
        remember_firmware(folder.path(), FirmwareKind::Bios).unwrap();
        assert_eq!(firmware(folder.path(), None).unwrap(), FirmwareKind::Bios);
        assert_eq!(
            firmware(folder.path(), Some(FirmwareKind::Bios)).unwrap(),
            FirmwareKind::Bios
        );
    }

    #[test]
    fn another_firmware_than_the_recorded_one_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        remember_firmware(folder.path(), FirmwareKind::Bios).unwrap();
        let error = firmware(folder.path(), Some(FirmwareKind::Uefi))
            .err()
            .unwrap();
        assert_eq!(error.id(), "vm.firmware_mismatch");
        assert_eq!(error.details()["recorded"], "bios");
        assert_eq!(error.details()["asked"], "uefi");
    }

    #[test]
    fn the_record_is_made_once() {
        let folder = tempfile::tempdir().unwrap();
        remember_firmware(folder.path(), FirmwareKind::Bios).unwrap();
        remember_firmware(folder.path(), FirmwareKind::Uefi).unwrap();
        assert_eq!(firmware(folder.path(), None).unwrap(), FirmwareKind::Bios);
    }
}
