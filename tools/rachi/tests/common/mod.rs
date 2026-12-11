//! A system in a temporary directory for the tests of the binary: the
//! snapshots in memory, the commands answered from files, the uid chosen.

#![allow(dead_code)]

pub mod daemon;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rachi_agent::ErrorCatalog;
use tempfile::TempDir;

pub const ROOT_UID: &str = "0";
pub const USER_UID: &str = "1000";

pub struct Sandbox {
    directory: TempDir,
}

fn collect(directory: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, found);
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
}

impl Sandbox {
    pub fn new() -> Self {
        let sandbox = Self {
            directory: TempDir::new().unwrap(),
        };
        sandbox.reply("systemctl", "[]");
        sandbox.reply("df", "1B-blocks Avail\n1000 900\n");
        sandbox.reply("journalctl", "");
        sandbox
    }

    pub fn root(&self) -> PathBuf {
        self.directory.path().join("root")
    }

    pub fn put(&self, relative: &str, content: &str) {
        let file = self.root().join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    /// What every command named `program` prints from now on.
    pub fn reply(&self, program: &str, stdout: &str) {
        self.put(&format!("sandbox/replies/{program}"), stdout);
    }

    /// The machine was started again.
    pub fn reboot(&self) {
        self.put("sandbox/boot-id", "another-boot\n");
    }

    /// The user database of the system names this sandbox's home directory
    /// as the home of root.
    pub fn name_home_in_user_database(&self) {
        let home = self.directory.path().join("home");
        let line = format!("root:x:0:0::{}:/usr/bin/bash\n", home.display());
        self.put("etc/passwd", &line);
    }

    pub fn write_user_config(&self, text: &str) {
        let file = self
            .directory
            .path()
            .join("home/.config/rachi/snapshots.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// The `modules.toml` of the user's list.
    pub fn write_user_modules(&self, text: &str) {
        let file = self
            .directory
            .path()
            .join("home/.config/rachi/modules.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A file under the home directory the sandbox gives the user.
    pub fn put_in_home(&self, relative: &str, content: &str) {
        let file = self.home().join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    /// The home directory the sandbox gives the user.
    pub fn home(&self) -> PathBuf {
        self.directory.path().join("home")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root().join("var/lib/rachi/tx/current.json")
    }

    /// Every file under the root with its content.
    pub fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        collect(&self.root(), &mut found);
        found
    }

    pub fn command(&self, uid: &str, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rachi"));
        command
            .args(arguments)
            .arg("--root")
            .arg(self.root())
            .args(["--fs", "mem", "--euid", uid])
            .env("HOME", self.directory.path().join("home"))
            .env(
                "XDG_CONFIG_HOME",
                self.directory.path().join("home/.config"),
            )
            .env("LANG", "C")
            .env("LC_ALL", "C");
        command
    }

    pub fn rachi_as(&self, uid: &str, arguments: &[&str]) -> Output {
        self.command(uid, arguments)
            .arg("--json")
            .output()
            .expect("rachi starts")
    }

    /// As root, with the output a person reads.
    pub fn rachi_plain(&self, arguments: &[&str]) -> Output {
        self.command(ROOT_UID, arguments)
            .output()
            .expect("rachi starts")
    }

    /// As root.
    pub fn rachi(&self, arguments: &[&str]) -> Output {
        self.rachi_as(ROOT_UID, arguments)
    }
}

pub fn catalog() -> ErrorCatalog {
    ErrorCatalog::core()
        .with(rachi_config::ERRORS)
        .with(rachi_snap::errors::ALL)
        .with(rachi_tx::errors::ALL)
        .with(rachi_module::errors::ALL)
        .with(rachi_pkg_core::errors::ALL)
}
