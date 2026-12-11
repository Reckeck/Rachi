//! `rachi-pkg-backend-oci`: container images run as services of the user
//! through quadlet files and rootless `podman`.
//!
//! The library is the backend over a [`rachi_host::Host`]; the binary only
//! serves it on stdin and stdout.

pub mod backend;
mod driver;
mod failure;
mod images;
mod install;
mod quadlet;
mod remove;
mod store;
mod update;
mod validate;
mod volumes;

pub use backend::{BACKEND, KeptVolume, OciBackend, Removal};
pub use images::{full_name, with_tag};
pub use quadlet::{MARK, PULLED, render};
pub use validate::{Spec, check_image, check_name};
pub use volumes::{Volume, declared as declared_volumes, volume_name};
