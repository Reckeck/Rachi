//! `rachi-dbus`: what every privileged service on the system bus shares.
//!
//! Whatever needs root is a D-Bus service named `dev.rachios.<Service>1`:
//! the bus itself tells who is calling, so the polkit check has no race.
//! [`polkit`] asks whether the caller may do an action; [`error`] carries the
//! error envelope of `rachi-agent` across the bus.

pub mod error;
pub mod polkit;
