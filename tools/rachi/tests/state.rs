//! `rachi state` and the published schemas, through the binary.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use rachi_agent::ExitCode;
use rachi_agent::testing::assert_json_ok;
use serde_json::{Value, json};
use tempfile::TempDir;

const OS_RELEASE: &str = "NAME=\"RachiOS\"\nID=rachios\nBUILD_ID=2026.12.0\n";
const INSTALL_RECORD: &str = r#"schema = 1
mode = "disk"
locale = "en_US.UTF-8"
keymap = ["us"]
timezone = "UTC"
hostname = "fixture-host"

[disk]
target = "/dev/disk/by-id/virtio-fixture-serial"
scenario = "erase"

[disk.encryption]
password_file = "/tmp/fixture-passphrase"

[[users]]
name = "fixture-user"
password_hash_file = "/tmp/fixture-hash"
admin = true

[storage]
fs = "btrfs"

[session]
wm = ["niri"]
"#;

const KERNEL_PRESET: &str = "ALL_kver=\"/boot/vmlinuz-linux\"\nPRESETS=('default')\n\
     default_image=\"/boot/initramfs-linux.img\"\ndefault_uki=\"/efi/EFI/Linux/rachios.efi\"\n";

fn put(root: &Path, relative: &str, content: &str) {
    let file = root.join(relative);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

fn installed_root() -> TempDir {
    let root = TempDir::new().unwrap();
    put(root.path(), "etc/os-release", OS_RELEASE);
    put(root.path(), "etc/rachi/install.toml", INSTALL_RECORD);
    put(root.path(), "etc/mkinitcpio.d/linux.preset", KERNEL_PRESET);
    put(root.path(), "proc/cpuinfo", "vendor_id\t: GenuineIntel\n");
    put(root.path(), "proc/meminfo", "MemTotal:        8000000 kB\n");
    put(root.path(), "proc/sys/kernel/osrelease", "6.18.1-arch1-1\n");
    root
}

fn rachi(arguments: &[&str], locale: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rachi"))
        .args(arguments)
        .env("LANG", locale)
        .env("LC_ALL", locale)
        .env("LANGUAGE", locale)
        .output()
        .expect("rachi starts")
}

fn state_of(root: &TempDir, locale: &str) -> Output {
    let root = root.path().to_str().unwrap();
    rachi(&["state", "--json", "--root", root], locale)
}

#[test]
fn state_is_one_json_document_that_describes_the_system() {
    let root = installed_root();
    let state = assert_json_ok(&state_of(&root, "C"), ExitCode::Ok);
    assert_eq!(state["schema"], 1);
    assert_eq!(state["versions"]["os"]["id"], "rachios");
    assert_eq!(state["versions"]["kernel"], "6.18.1-arch1-1");
    assert_eq!(state["hardware"]["cpu_vendor"], "intel");
    assert_eq!(state["hardware"]["memory_bytes"], 8_000_000u64 * 1024);
    assert_eq!(state["install"]["mode"], "disk");
    assert_eq!(state["install"]["encrypted"], true);
    assert_eq!(state["root"]["snapshot_boot"], false);
    assert_eq!(state["boot"]["scheme"], "uefi");
    assert_eq!(state["boot"]["caps"][2], "boot.uki");
    assert!(state["unavailable"].is_array());
}

fn state_with_home(root: &TempDir, home: &TempDir, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rachi"))
        .args(["state", "--root", root.path().to_str().unwrap()])
        .args(extra)
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .output()
        .expect("rachi starts")
}

#[test]
fn state_counts_the_modules_and_the_packages_of_the_user() {
    let root = installed_root();
    put(
        root.path(),
        "usr/share/rachi/modules/pkg/flatpak.toml",
        "id = \"flatpak\"\nkind = \"pkg\"\ncontract = 1\n",
    );
    let home = TempDir::new().unwrap();
    put(
        home.path(),
        ".config/rachi/modules.toml",
        "schema = 1\nenabled = [\"pkg.flatpak\"]\n",
    );
    put(
        home.path(),
        ".config/rachi/packages.toml",
        "[pacman]\npackages = [\"git\"]\n",
    );
    put(
        home.path(),
        ".local/state/rachi/packages.applied.toml",
        "[pacman.git]\n[pacman.vim]\n",
    );
    let state = assert_json_ok(&state_with_home(&root, &home, &["--json"]), ExitCode::Ok);
    assert_eq!(
        state["modules"],
        json!({"enabled": [{"address": "pkg.flatpak", "scope": "user", "contract": 1}]})
    );
    assert_eq!(
        state["packages"],
        json!({"backends": [{"backend": "pacman", "wanted": 1, "applied": 2}]})
    );
    let text = state_with_home(&root, &home, &[]).stdout;
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("Modules: pkg.flatpak (contract 1)"), "{text}");
    assert!(
        text.contains("Packages: pacman 1 wanted, 2 applied"),
        "{text}"
    );
}

#[test]
fn state_has_exactly_the_fields_of_its_schema() {
    let root = installed_root();
    let state = assert_json_ok(&state_of(&root, "C"), ExitCode::Ok);
    let schema = assert_json_ok(&rachi(&["schema", "state"], "C"), ExitCode::Ok);
    let mut printed: Vec<&String> = state.as_object().unwrap().keys().collect();
    let mut declared: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
    printed.sort();
    declared.sort();
    assert_eq!(printed, declared);
}

#[test]
fn state_is_the_same_under_any_locale() {
    let root = installed_root();
    let plain = state_of(&root, "C");
    let russian = state_of(&root, "ru_RU.UTF-8");
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(russian.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(plain.stdout).unwrap(),
        String::from_utf8(russian.stdout).unwrap()
    );
}

#[test]
fn state_leaves_out_what_identifies_the_machine_or_its_people() {
    let root = installed_root();
    let output = state_of(&root, "C");
    let printed = String::from_utf8(output.stdout).unwrap();
    for private in [
        "fixture-host",
        "fixture-user",
        "fixture-serial",
        "fixture-hash",
    ] {
        assert!(!printed.contains(private), "{private} leaked: {printed}");
    }
}

#[test]
fn state_writes_nothing() {
    let root = installed_root();
    let before = listing(root.path());
    state_of(&root, "C");
    assert_eq!(listing(root.path()), before);
}

fn listing(directory: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.push(format!("{}/", path.display()));
            found.extend(listing(&path));
        } else {
            found.push(path.display().to_string());
        }
    }
    found.sort();
    found
}

#[test]
fn without_json_state_is_text_for_a_human() {
    let root = installed_root();
    let output = rachi(&["state", "--root", root.path().to_str().unwrap()], "C");
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("System: RachiOS"), "{text}");
    assert!(text.contains("Install: disk"), "{text}");
    assert!(
        text.contains("Boot: uefi (boot.secureboot, boot.tpm, boot.uki)"),
        "{text}"
    );
    assert!(serde_json::from_str::<Value>(&text).is_err());
}

#[test]
fn the_test_root_flag_is_not_advertised() {
    for arguments in [&["--help"][..], &["state", "--help"][..]] {
        let help = String::from_utf8(rachi(arguments, "C").stdout).unwrap();
        assert!(help.contains("--json"), "{help}");
        assert!(!help.contains("--root"), "{help}");
    }
}

#[test]
fn schema_errors() {
    let schema = assert_json_ok(&rachi(&["schema", "errors"], "C"), ExitCode::Ok);
    insta::assert_json_snapshot!(schema);
}

#[test]
fn schema_errors_is_the_same_under_any_locale_and_with_json() {
    let plain = rachi(&["schema", "errors"], "C").stdout;
    assert_eq!(
        rachi(&["schema", "errors", "--json"], "ru_RU.UTF-8").stdout,
        plain
    );
}

#[test]
fn schema_state() {
    let schema = assert_json_ok(&rachi(&["schema", "state"], "C"), ExitCode::Ok);
    assert_eq!(schema, rachi_state::schema());
    insta::assert_json_snapshot!(schema);
}

#[test]
fn every_id_the_configuration_can_raise_is_in_the_catalogue() {
    let schema = assert_json_ok(&rachi(&["schema", "errors"], "C"), ExitCode::Ok);
    let ids: Vec<&str> = schema["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| error["id"].as_str().unwrap())
        .collect();
    for spec in rachi_config::ERRORS {
        assert!(ids.contains(&spec.id), "{} is not published", spec.id);
    }
}

#[test]
fn in_the_sandbox_state_asks_the_sandbox_and_never_the_machine() {
    let root = installed_root();
    let directory = root.path().to_str().unwrap();
    let arguments = ["state", "--json", "--root", directory, "--fs", "mem"];

    let silent = assert_json_ok(&rachi(&arguments, "C"), ExitCode::Ok);
    assert_eq!(silent["hardware"]["gpu_vendors"], Value::Null);
    assert_eq!(silent["units"], Value::Null);
    let gaps: Vec<&str> = silent["unavailable"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|gap| gap["part"].as_str())
        .collect();
    assert!(gaps.contains(&"hardware.gpu_vendors"), "{gaps:?}");

    put(
        root.path(),
        "sandbox/replies/lspci",
        "00:02.0 \"0300\" \"10de\" \"1c82\" \"10de\" \"11bf\"\n",
    );
    let answered = assert_json_ok(&rachi(&arguments, "C"), ExitCode::Ok);
    assert_eq!(
        answered["hardware"]["gpu_vendors"],
        serde_json::json!(["nvidia"])
    );
}
