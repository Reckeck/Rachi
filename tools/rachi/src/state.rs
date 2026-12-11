//! `rachi state`: what the system is, for an agent that is about to change it.

use rachi_agent::{AgentError, Report};
use rachi_paths::UserPaths;
use rachi_state::{Boot, Hardware, Install, Modules, Packages, Root, SystemState, Units, Versions};
use serde::Serialize;
use serde_json::Value;

use crate::Environment;
use crate::config::home_in_user_database;

pub fn run(environment: &Environment) -> Result<Report<SystemState>, AgentError> {
    let user = UserPaths::from_env_or_home(|| home_in_user_database(environment));
    let state = rachi_state::collect(
        &mut *environment.reader(),
        &environment.system,
        user.as_ref(),
    );
    let text = render(&state);
    Ok(Report::ok(state, text))
}

pub fn schema() -> Result<Value, AgentError> {
    Ok(rachi_state::schema())
}

/// The word a value is printed with under `--json`.
fn word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn or_unknown(value: Option<String>) -> String {
    value.unwrap_or_else(|| "unknown".to_owned())
}

fn render(state: &SystemState) -> String {
    let mut lines = vec![
        versions_line(&state.versions),
        hardware_line(&state.hardware),
        install_line(state.install.as_ref()),
        boot_line(state.boot.as_ref()),
        root_line(&state.root),
        units_line(state.units.as_ref()),
        modules_line(state.modules.as_ref()),
        packages_line(state.packages.as_ref()),
    ];
    for gap in &state.unavailable {
        lines.push(format!("Unavailable: {} ({})", gap.part, gap.reason));
    }
    lines.join("\n")
}

fn versions_line(versions: &Versions) -> String {
    let system = match &versions.os {
        Some(system) => {
            let name = system.name.as_deref().unwrap_or(&system.id);
            let release = system.version_id.as_ref().or(system.build_id.as_ref());
            match release {
                Some(release) => format!("{name} {release}"),
                None => name.to_owned(),
            }
        }
        None => "unknown".to_owned(),
    };
    format!(
        "System: {system}, kernel {}, rachi {}",
        or_unknown(versions.kernel.clone()),
        versions.rachi
    )
}

fn hardware_line(hardware: &Hardware) -> String {
    let adapters = match &hardware.gpu_vendors {
        Some(vendors) if vendors.is_empty() => "none known".to_owned(),
        Some(vendors) => vendors.iter().map(word).collect::<Vec<_>>().join(", "),
        None => "unknown".to_owned(),
    };
    let memory = hardware
        .memory_bytes
        .map(|bytes| format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64));
    format!(
        "Hardware: processor {}, display adapters {adapters}, memory {}, firmware {}",
        or_unknown(hardware.cpu_vendor.map(word)),
        or_unknown(memory),
        word(hardware.firmware)
    )
}

fn install_line(install: Option<&Install>) -> String {
    let Some(install) = install else {
        return "Install: no record of the RachiOS installer".to_owned();
    };
    let mut parts = vec![install.mode.clone()];
    parts.extend(install.scenario.clone());
    parts.push(
        if install.encrypted {
            "encrypted"
        } else {
            "not encrypted"
        }
        .to_owned(),
    );
    parts.extend(install.fs.as_ref().map(|fs| format!("file system {fs}")));
    if !install.wm.is_empty() {
        parts.push(format!("session {}", install.wm.join(", ")));
    }
    format!("Install: {}", parts.join(", "))
}

fn boot_line(boot: Option<&Boot>) -> String {
    match boot {
        Some(boot) => format!("Boot: {} ({})", word(boot.scheme), boot.caps.join(", ")),
        None => "Boot: unknown".to_owned(),
    }
}

fn root_line(root: &Root) -> String {
    let mut parts = vec![or_unknown(root.fstype.clone())];
    parts.extend(
        root.subvolume
            .as_ref()
            .map(|subvolume| format!("subvolume {subvolume}")),
    );
    parts.extend(
        root.read_only
            .map(|read_only| if read_only { "read-only" } else { "read-write" }.to_owned()),
    );
    if root.snapshot_boot {
        parts.push("booted from a snapshot, changes are refused".to_owned());
    }
    if root.reboot_pending {
        parts.push("rolled back, reboot pending".to_owned());
    }
    format!("Root: {}", parts.join(", "))
}

fn units_line(units: Option<&Units>) -> String {
    match units {
        None => "Units: unknown".to_owned(),
        Some(units) if units.failed.is_empty() => "Units: none failed".to_owned(),
        Some(units) => {
            let names: Vec<&str> = units.failed.iter().map(|unit| unit.unit.as_str()).collect();
            format!("Units: {} failed: {}", names.len(), names.join(", "))
        }
    }
}

fn modules_line(modules: Option<&Modules>) -> String {
    match modules {
        None => "Modules: unknown".to_owned(),
        Some(modules) if modules.enabled.is_empty() => "Modules: none enabled".to_owned(),
        Some(modules) => {
            let named: Vec<String> = modules
                .enabled
                .iter()
                .map(|module| match module.contract {
                    Some(contract) => format!("{} (contract {contract})", module.address),
                    None => format!("{} (not installed)", module.address),
                })
                .collect();
            format!("Modules: {}", named.join(", "))
        }
    }
}

fn packages_line(packages: Option<&Packages>) -> String {
    match packages {
        None => "Packages: unknown".to_owned(),
        Some(packages) if packages.backends.is_empty() => "Packages: none wanted".to_owned(),
        Some(packages) => {
            let counted: Vec<String> = packages
                .backends
                .iter()
                .map(|counts| {
                    format!(
                        "{} {} wanted, {} applied",
                        counts.backend, counts.wanted, counts.applied
                    )
                })
                .collect();
            format!("Packages: {}", counted.join("; "))
        }
    }
}
