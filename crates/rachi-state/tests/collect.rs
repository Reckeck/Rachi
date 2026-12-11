//! The snapshot of a system, taken from a model of one.

use std::path::PathBuf;

use rachi_boot::{BootImage, BootScheme};
use rachi_host::{FakeHost, Output};
use rachi_paths::{SystemPaths, UserPaths};
use rachi_state::{
    CpuVendor, Firmware, GpuVendor, InstalledBoot, SystemState, collect, installed_boot,
};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name))
    };
}

fn root() -> PathBuf {
    PathBuf::from("/fake-root")
}

fn paths() -> SystemPaths {
    SystemPaths::new(root())
}

fn user() -> UserPaths {
    UserPaths::from_lookup(|name| (name == "HOME").then(|| "/fake-home".into())).unwrap()
}

fn installed_machine() -> FakeHost {
    let system = paths();
    FakeHost::new()
        .with_file(system.os_release(), fixture!("os-release"))
        .with_file(system.install_record(), fixture!("install.toml"))
        .with_file(system.kernel_preset(), fixture!("preset-uefi"))
        .with_file(root().join("proc/cpuinfo"), fixture!("cpuinfo"))
        .with_file(root().join("proc/meminfo"), fixture!("meminfo"))
        .with_file(root().join("proc/sys/kernel/osrelease"), "6.18.1-arch1-1\n")
        .with_dir(root().join("sys/firmware/efi"))
        .with_reply("findmnt", Output::ok(fixture!("findmnt.json")))
        .with_reply("systemctl", Output::ok(fixture!("systemctl-clean.json")))
        .with_reply("lspci", Output::ok(fixture!("lspci.txt")))
}

fn state_of(host: &FakeHost) -> SystemState {
    collect(&mut host.clone(), &paths(), Some(&user()))
}

#[test]
fn an_installed_machine_is_described_in_full() {
    let host = installed_machine();
    let state = state_of(&host);

    assert_eq!(state.schema, 1);
    assert_eq!(state.unavailable, []);

    let system = state.versions.os.expect("os-release was read");
    assert_eq!(system.id, "rachios");
    assert_eq!(system.name.as_deref(), Some("RachiOS"));
    assert_eq!(system.build_id.as_deref(), Some("2026.12.0"));
    assert_eq!(system.version_id, None);
    assert_eq!(state.versions.kernel.as_deref(), Some("6.18.1-arch1-1"));
    assert!(!state.versions.rachi.is_empty());

    assert_eq!(state.hardware.cpu_vendor, Some(CpuVendor::Amd));
    assert_eq!(
        state.hardware.gpu_vendors,
        Some(vec![GpuVendor::Amd, GpuVendor::Nvidia])
    );
    assert_eq!(state.hardware.memory_bytes, Some(16_303_428 * 1024));
    assert_eq!(state.hardware.firmware, Firmware::Uefi);

    let install = state.install.expect("the install record was read");
    assert_eq!(install.schema, 1);
    assert_eq!(install.mode, "disk");
    assert_eq!(install.scenario.as_deref(), Some("erase"));
    assert_eq!(install.source.as_deref(), Some("offline"));
    assert!(install.encrypted);
    assert_eq!(install.fs.as_deref(), Some("btrfs"));
    assert_eq!(install.wm, ["niri"]);
    assert_eq!(install.locale.as_deref(), Some("en_US.UTF-8"));
    assert_eq!(install.keymap, ["us", "de"]);

    assert_eq!(state.root.fstype.as_deref(), Some("btrfs"));
    assert_eq!(state.root.subvolume.as_deref(), Some("@"));
    assert_eq!(state.root.read_only, Some(false));
    assert!(!state.root.snapshot_boot);
    assert!(!state.root.reboot_pending);

    assert_eq!(state.units.expect("units were asked").failed, []);
    assert_eq!(host.transcript(), Vec::<String>::new());
}

#[test]
fn what_identifies_the_machine_or_its_people_is_left_out() {
    let rendered = serde_json::to_string(&state_of(&installed_machine())).unwrap();
    for private in [
        "fixture-host",
        "fixture-user",
        "fixture-serial",
        "fixture-passphrase",
        "fixture-hash",
        "Example Processor",
    ] {
        assert!(!rendered.contains(private), "{private} leaked: {rendered}");
    }
}

#[test]
fn failed_units_are_listed_by_name_and_state() {
    let host =
        installed_machine().with_reply("systemctl", Output::ok(fixture!("systemctl-failed.json")));
    let failed = state_of(&host).units.unwrap().failed;
    let names: Vec<&str> = failed.iter().map(|unit| unit.unit.as_str()).collect();
    assert_eq!(names, ["example-mount.mount", "example-sync.service"]);
    assert_eq!(failed[0].active, "failed");
    assert_eq!(failed[0].load, "loaded");
}

#[test]
fn a_machine_installed_by_something_else_has_no_install_record() {
    let host = installed_machine();
    host.tree_mut(|tree| tree.remove(&paths().install_record()));
    let state = state_of(&host);
    assert_eq!(state.install, None);
    assert_eq!(state.unavailable, []);
}

#[test]
fn a_record_that_does_not_parse_is_named_and_the_rest_is_still_told() {
    let host = installed_machine().with_file(paths().install_record(), "mode = [broken");
    let state = state_of(&host);
    assert_eq!(state.install, None);
    assert_eq!(state.unavailable.len(), 1);
    assert_eq!(state.unavailable[0].part, "install");
    assert_eq!(state.boot, None, "one cause is named once");
    assert_eq!(state.root.subvolume.as_deref(), Some("@"));
}

#[test]
fn a_record_of_a_newer_schema_keeps_what_is_still_understood() {
    let newer = fixture!("install.toml").replace("schema = 1", "schema = 7\nsurprise = true");
    let host = installed_machine().with_file(paths().install_record(), newer);
    let install = state_of(&host).install.unwrap();
    assert_eq!(install.schema, 7);
    assert_eq!(install.mode, "disk");
}

#[test]
fn a_system_that_answers_nothing_gives_a_snapshot_that_says_so() {
    let state = collect(&mut FakeHost::new(), &paths(), Some(&user()));
    let parts: Vec<&str> = state
        .unavailable
        .iter()
        .map(|gap| gap.part.as_str())
        .collect();
    assert_eq!(
        parts,
        [
            "versions.os",
            "versions.kernel",
            "hardware.cpu_vendor",
            "hardware.memory_bytes",
            "hardware.gpu_vendors",
            "root",
            "units"
        ]
    );
    assert_eq!(state.units, None);
    assert_eq!(state.hardware.gpu_vendors, None);
    assert_eq!(state.hardware.firmware, Firmware::Bios);
    assert_eq!(state.root.fstype, None);
}

#[test]
fn a_command_that_fails_is_a_gap_and_not_an_error() {
    let host = installed_machine().with_reply("systemctl", Output::failed(1, "no bus\n"));
    let state = state_of(&host);
    assert_eq!(state.units, None);
    assert_eq!(state.unavailable.len(), 1);
    assert_eq!(state.unavailable[0].part, "units");
    assert!(state.unavailable[0].reason.contains("no bus"));
}

#[test]
fn the_flags_of_a_snapshot_boot_and_of_a_pending_reboot_are_told() {
    let host = installed_machine()
        .with_file(paths().snapboot_flag(), "")
        .with_file(paths().reboot_flag(), "");
    let state = state_of(&host);
    assert!(state.root.snapshot_boot);
    assert!(state.root.reboot_pending);
}

#[test]
fn a_root_mounted_read_only_from_a_snapshot_is_told_as_it_is() {
    let listing = r#"{"filesystems":[{"fstype":"btrfs","options":"ro,subvolid=300,subvol=/@snapshots/12/snapshot"}]}"#;
    let host = installed_machine().with_reply("findmnt", Output::ok(listing));
    let root = state_of(&host).root;
    assert_eq!(root.subvolume.as_deref(), Some("@snapshots/12/snapshot"));
    assert_eq!(root.read_only, Some(true));
}

fn bios_machine() -> FakeHost {
    let record = fixture!("install.toml").replace("firmware = \"uefi\"", "firmware = \"bios\"");
    let host = installed_machine()
        .with_file(paths().install_record(), record)
        .with_file(paths().kernel_preset(), fixture!("preset-bios"));
    host.tree_mut(|tree| tree.remove(&root().join("sys/firmware/efi")));
    host
}

fn boot_of(host: &FakeHost) -> serde_json::Value {
    let state = state_of(host);
    assert_eq!(state.unavailable, [], "{:?}", state.boot);
    serde_json::to_value(state.boot).unwrap()
}

#[test]
fn a_system_installed_for_uefi_starts_one_image_and_can_do_what_that_allows() {
    let boot = boot_of(&installed_machine());
    let expected = serde_json::json!({
        "scheme": "uefi",
        "caps": ["boot.secureboot", "boot.tpm", "boot.uki"],
    });
    assert_eq!(boot, expected);
}

#[test]
fn a_system_installed_for_bios_starts_a_pair_and_has_neither_secure_boot_nor_a_tpm() {
    let host = bios_machine();
    assert_eq!(
        boot_of(&host),
        serde_json::json!({"scheme": "bios", "caps": ["boot.bios"]})
    );
    assert_eq!(state_of(&host).hardware.firmware, Firmware::Bios);
    let InstalledBoot::Known(layout) = installed_boot(&mut host.clone(), &paths()) else {
        panic!("the layout of a BIOS installation is known")
    };
    assert_eq!(layout.scheme, BootScheme::Bios);
    assert!(matches!(layout.image, BootImage::Pair { .. }));
}

#[test]
fn a_record_that_does_not_name_its_firmware_leaves_the_layout_to_the_preset() {
    for unnamed in ["", "firmware = \"auto\"\n"] {
        let record = fixture!("install.toml").replace("firmware = \"uefi\"\n", unnamed);
        let uefi = installed_machine().with_file(paths().install_record(), &*record);
        assert_eq!(boot_of(&uefi)["scheme"], "uefi", "{unnamed}");
        let bios = bios_machine().with_file(paths().install_record(), &*record);
        assert_eq!(boot_of(&bios)["scheme"], "bios", "{unnamed}");
    }
}

#[test]
fn a_machine_the_installer_did_not_set_up_is_unknown_and_never_bios() {
    let host = installed_machine().with_file(paths().kernel_preset(), fixture!("preset-stock"));
    host.tree_mut(|tree| {
        tree.remove(&paths().install_record());
        tree.remove(&root().join("sys/firmware/efi"));
    });
    assert_eq!(boot_of(&host), serde_json::Value::Null);
    assert_eq!(
        installed_boot(&mut host.clone(), &paths()),
        InstalledBoot::NotOurs
    );
}

#[test]
fn a_record_and_a_preset_that_disagree_decide_nothing_and_are_named() {
    let stock = installed_machine().with_file(paths().kernel_preset(), fixture!("preset-stock"));
    let without_preset = installed_machine();
    without_preset.tree_mut(|tree| tree.remove(&paths().kernel_preset()));
    let other_firmware = installed_machine().with_file(
        paths().install_record(),
        fixture!("install.toml").replace("\"uefi\"", "\"coreboot\""),
    );
    let bios_record_uefi_preset =
        bios_machine().with_file(paths().kernel_preset(), fixture!("preset-uefi"));
    let nothing_built = installed_machine().with_file(paths().kernel_preset(), "PRESETS=()\n");
    for (what, host) in [
        ("a UEFI record with a stock preset", stock),
        ("no preset", without_preset),
        ("a firmware nobody installs for", other_firmware),
        ("a BIOS record with a UEFI preset", bios_record_uefi_preset),
        ("a preset that builds nothing", nothing_built),
    ] {
        let state = state_of(&host);
        assert_eq!(state.boot, None, "{what}");
        let parts: Vec<&str> = state
            .unavailable
            .iter()
            .map(|gap| gap.part.as_str())
            .collect();
        assert_eq!(parts, ["boot"], "{what}");
        assert!(state.install.is_some(), "{what}");
        assert!(
            matches!(
                installed_boot(&mut host.clone(), &paths()),
                InstalledBoot::Unclear(_)
            ),
            "{what}"
        );
    }
}

#[test]
fn state_schema() {
    insta::assert_json_snapshot!(rachi_state::schema());
}
