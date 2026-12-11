//! `rachi-dbus`: what every privileged service on the system bus shares.
//!
//! Whatever needs root is a D-Bus service named `dev.rachios.<Service>1`:
//! the bus itself tells who is calling, so the polkit check has no race.
//!
//! A skeleton: the modules are declared and empty until their task fills
//! them (see the README).

pub mod error;
pub mod polkit;
