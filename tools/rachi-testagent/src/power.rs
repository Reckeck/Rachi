//! Powering the machine off.

use std::fs;
use std::process::Command;

pub trait Power {
    fn poweroff(&mut self);
}

/// Syncs, then asks for a forced poweroff; falls back to sysrq when no
/// `poweroff` program exists (a minimal initramfs).
pub struct SystemPower;

impl Power for SystemPower {
    fn poweroff(&mut self) {
        let _ = Command::new("sync").status();
        let powered = Command::new("poweroff")
            .arg("-f")
            .status()
            .is_ok_and(|status| status.success());
        if !powered {
            let _ = fs::write("/proc/sysrq-trigger", "o");
        }
    }
}
