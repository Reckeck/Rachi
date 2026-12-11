//! `rachi-ipc`: how a user daemon and its clients talk.
//!
//! One JSON document per line over a unix socket in the user's runtime
//! directory. Nothing that needs root goes here: that is D-Bus (`rachi-dbus`).
//!
//! A skeleton: the modules are declared and empty until their tasks fill
//! them (see the README).

pub mod client;
pub mod codec;
pub mod server;
pub mod types;
