//! A snapshot of the system for agents.
//!
//! [`collect`] never fails: a part it could not learn is left empty and named
//! in [`SystemState::unavailable`], so an agent always gets one document and
//! sees what is missing from it. Nothing that identifies the machine or its
//! people is taken: no host name, no user names, no device ids.

mod boot;
mod install;
mod packages;
mod probe;

use rachi_host::Host;
use rachi_paths::{SystemPaths, UserPaths};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

pub use boot::{Boot, InstalledBoot, installed_boot};
pub use install::Install;
pub use packages::{BackendPackages, EnabledModule, Modules, Packages};

/// The version of this document's shape; it grows only when a field is
/// renamed, removed or changes its type.
pub const SCHEMA: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SystemState {
    pub schema: u32,
    pub versions: Versions,
    pub hardware: Hardware,
    /// How the machine was installed; `null` when RachiOS's installer left no
    /// record here.
    pub install: Option<Install>,
    /// How the installed system starts; `null` on a machine RachiOS's
    /// installer did not set up, and when its record and the kernel preset
    /// do not agree (then `unavailable` says why). What started the machine
    /// this time is `hardware.firmware`.
    pub boot: Option<Boot>,
    pub root: Root,
    /// `null` when the service manager could not be asked.
    pub units: Option<Units>,
    /// The modules that are enabled; `null` when a list cannot be read or
    /// no home directory is known to look for the user's list.
    pub modules: Option<Modules>,
    /// How many packages the manifest wants and the record says were applied,
    /// per backend; `null` for the same reasons as `modules`.
    pub packages: Option<Packages>,
    /// The parts that could not be learned, each with the reason.
    pub unavailable: Vec<Unavailable>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Versions {
    /// The version of the rachi tools that took this snapshot.
    pub rachi: String,
    pub os: Option<OsRelease>,
    pub kernel: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct OsRelease {
    pub id: String,
    pub name: Option<String>,
    pub version_id: Option<String>,
    pub build_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Hardware {
    /// `null` for a processor whose maker ships no microcode package.
    pub cpu_vendor: Option<CpuVendor>,
    /// Makers of the display adapters, each once; `null` when the devices
    /// could not be listed.
    pub gpu_vendors: Option<Vec<GpuVendor>>,
    pub memory_bytes: Option<u64>,
    pub firmware: Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CpuVendor {
    Intel,
    Amd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GpuVendor {
    Intel,
    Amd,
    Nvidia,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Firmware {
    Uefi,
    Bios,
}

/// The file system mounted as the root, and what forbids changing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Root {
    pub fstype: Option<String>,
    /// The subvolume mounted as the root, without the leading slash: `@` on
    /// an installed system, the path of a snapshot when booted from one.
    pub subvolume: Option<String>,
    pub read_only: Option<bool>,
    /// The system is booted from a snapshot: changes are refused (exit code 5).
    pub snapshot_boot: bool,
    /// The root was rolled back and the reboot that completes it is pending.
    pub reboot_pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Units {
    /// Units of the system manager in the failed state, sorted by name.
    pub failed: Vec<FailedUnit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct FailedUnit {
    pub unit: String,
    pub load: String,
    pub active: String,
    pub sub: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Unavailable {
    /// The field of this document that is empty, in dotted form.
    pub part: String,
    /// Why, in the words of the system; not localised.
    pub reason: String,
}

/// Looks at the system under `paths` through `host`, and at the files of
/// `user` when there is one. Only reads: no backend and no package manager
/// is started.
pub fn collect(host: &mut dyn Host, paths: &SystemPaths, user: Option<&UserPaths>) -> SystemState {
    let mut probe = probe::Probe::new(host, paths);
    let versions = Versions {
        rachi: env!("CARGO_PKG_VERSION").to_owned(),
        os: probe.os_release(),
        kernel: probe.kernel(),
    };
    let hardware = Hardware {
        cpu_vendor: probe.cpu_vendor(),
        memory_bytes: probe.memory_bytes(),
        gpu_vendors: probe.gpu_vendors(),
        firmware: probe.firmware(),
    };
    let install = probe.install();
    let boot = probe.boot();
    let root = probe.root();
    let units = probe.units();
    let modules = probe.learn("modules", |host, system| {
        packages::modules(host, system, user)
    });
    let packages = probe.learn("packages", |host, _| packages::packages(host, user));
    SystemState {
        schema: SCHEMA,
        versions,
        hardware,
        install,
        boot,
        root,
        units,
        modules,
        packages,
        unavailable: probe.into_unavailable(),
    }
}

/// JSON Schema of [`SystemState`], as `rachi schema state` prints it.
pub fn schema() -> Value {
    rachi_agent::output_schema::<SystemState>()
}
