//! `rachi-ipc`: how a user daemon and its clients talk.
//!
//! One JSON document per line over a unix socket in the user's runtime
//! directory. Nothing that needs root goes here: that is D-Bus (`rachi-dbus`).

pub mod client;
pub mod codec;
pub mod server;
pub mod topics;
pub mod types;
