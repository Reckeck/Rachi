//! What the tests over a real `pacman` share: a shell, packages made by hand
//! and the repository they are offered in. Included by `#[path]` from the
//! tests that run in the container of `scripts/test-pacman.sh`.

#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

pub const REPOSITORY: &str = "/srv/rachi-test";
pub const DATABASE: &str = "rachi-test.db.tar.gz";
/// A line for every package offered. The database gets a day of its own each
/// time: `pacman -Sy` keeps what it has when the time is the same, and two
/// packages are offered within one second.
const OFFERS: &str = "/tmp/rachi-offers";

/// Refuses to go on outside the throw-away container: the tests change the
/// packages of the machine they run on.
pub fn require_container() {
    assert!(
        Path::new("/run/.containerenv").exists() && shell("id -u").trim() == "0",
        "this test changes the packages of the machine: run scripts/test-pacman.sh"
    );
}

/// Points `pacman` at the repository of the tests and nothing else.
pub fn use_test_repository() {
    fs::write(
        "/etc/pacman.conf",
        format!(
            "[options]\nArchitecture = auto\nCheckSpace\nSigLevel = Never\nLocalFileSigLevel = Never\n\
             [rachi-test]\nServer = file://{REPOSITORY}\n"
        ),
    )
    .unwrap();
}

pub fn shell(script: &str) -> String {
    let output = Command::new("bash")
        .args(["-euo", "pipefail", "-c", script])
        .env("LC_ALL", "C")
        .output()
        .expect("bash runs");
    assert!(
        output.status.success(),
        "{script}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A package made by hand: its description, the files it owns, its archive.
pub struct Recipe {
    pub name: &'static str,
    pub version: &'static str,
    pub needs: &'static str,
    /// Lines of shell that fill the directory of the package.
    pub files: &'static str,
}

impl Recipe {
    pub fn offer(&self) {
        let Self {
            name,
            version,
            needs,
            files,
        } = self;
        shell(&format!(
            r#"stage=$(mktemp -d); cd "$stage"; mkdir -p usr/share/{name}
            {files}
            {{
              echo "pkgname = {name}"; echo "pkgbase = {name}"; echo "xdata = pkgtype=pkg"
              echo "pkgver = {version}"; echo "pkgdesc = a package of a test"
              echo "url = https://example.invalid"; echo "builddate = 1700000000"
              echo "packager = Test <test@example.invalid>"; echo "size = 1000"; echo "arch = any"
              for need in {needs}; do echo "depend = $need"; done
            }} > .PKGINFO
            bsdtar -czf .MTREE --format=mtree \
              --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link' .PKGINFO usr
            mkdir -p {REPOSITORY}; rm -f /var/cache/pacman/pkg/{name}-{version}-any.pkg.tar.zst
            bsdtar --uid 0 --gid 0 -cf - .MTREE .PKGINFO usr | zstd -q -f -o {REPOSITORY}/{name}-{version}-any.pkg.tar.zst
            cd {REPOSITORY}; repo-add -q {DATABASE} {name}-{version}-any.pkg.tar.zst; rm -rf "$stage"
            echo >> {OFFERS}; touch -d "@$((1700000000 + 86400 * $(wc -l < {OFFERS})))" {DATABASE}"#
        ));
    }
}

pub fn offer(name: &'static str, version: &'static str, needs: &'static str) {
    Recipe {
        name,
        version,
        needs,
        files: "echo content > usr/share/$(ls usr/share)/file",
    }
    .offer();
}

/// The exit status and everything the script printed, for a command that is
/// expected to fail.
pub fn try_shell(script: &str) -> (i32, String) {
    let output = Command::new("bash")
        .args(["-c", &format!("{script} 2>&1")])
        .env("LC_ALL", "C")
        .output()
        .expect("bash runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

/// The version of an installed package.
pub fn installed(name: &str) -> Option<String> {
    shell("pacman -Q")
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(known, _)| *known == name)
        .map(|(_, version)| version.to_owned())
}
