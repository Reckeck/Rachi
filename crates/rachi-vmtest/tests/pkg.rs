//! `rachi pkg` on an installed system: the daemon as a unit of the user,
//! the privileged helper started by the system bus, polkit, and packages
//! from a disk, without a network.
//!
//! Needs a test image, QEMU, OVMF, the disk of `scripts/pkg-fixtures.sh` and
//! the programs built from the working copy, so the scenarios are ignored by
//! default; `scripts/vmtest-pkg.sh` runs them. Nothing of this is a package
//! yet: a scenario puts the programs and their files where a package would.

mod common;

use std::path::{Path, PathBuf};
use std::time::Instant;

use rachi_vmtest::Agent;
use serde_json::{Value, json};

use common::reply::{Reply, run};
use common::{Scenario, USER, ask, boot, installed_machine, power_off, required_path};

const FIXTURES: &str = "/run/rachi-fixtures";
const PROGRAMS: [&str; 3] = ["rachi", "rachi-pkgd", "rachi-pkg-helper"];
/// A file of the repository and where a package would put it.
const FILES: [(&str, &str, u32); 8] = [
    (
        "packaging/pkgd/rachi-pkgd.socket",
        "/usr/lib/systemd/user/rachi-pkgd.socket",
        0o644,
    ),
    (
        "packaging/pkgd/rachi-pkgd.service",
        "/usr/lib/systemd/user/rachi-pkgd.service",
        0o644,
    ),
    (
        "packaging/pkg-helper/rachi-pkg-helper.service",
        "/usr/lib/systemd/system/rachi-pkg-helper.service",
        0o644,
    ),
    (
        "packaging/pkg-helper/dev.rachios.Pkg1.service",
        "/usr/share/dbus-1/system-services/dev.rachios.Pkg1.service",
        0o644,
    ),
    (
        "packaging/pkg-helper/dev.rachios.Pkg1.conf",
        "/usr/share/dbus-1/system.d/dev.rachios.Pkg1.conf",
        0o644,
    ),
    (
        "packaging/pkg-helper/org.rachi.pkg.policy",
        "/usr/share/polkit-1/actions/org.rachi.pkg.policy",
        0o644,
    ),
    (
        "hooks/00-rachi-guard.hook",
        "/usr/share/libalpm/hooks/00-rachi-guard.hook",
        0o644,
    ),
    (
        "hooks/pacman-guard",
        "/usr/share/rachi/hooks/pacman-guard",
        0o755,
    ),
];
/// A person who need not confirm: what a scenario that is not about the
/// question works with.
const RULE: &str = r#"polkit.addRule(function(action, subject) {
    if (action.id == "org.rachi.pkg.system" && subject.user == "rachi") {
        return polkit.Result.YES;
    }
});
"#;
const RULE_FILE: &str = "/etc/polkit-1/rules.d/49-rachi-test.rules";
const PASSWORD: &str = "a-password-of-the-test";

fn distribution_file(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../distributions/arch")
        .join(relative)
}

fn put(agent: &mut Agent, from: &Path, to: &str, mode: u32) {
    let content = std::fs::read(from).unwrap_or_else(|cause| panic!("{}: {cause}", from.display()));
    let directory = Path::new(to).parent().expect("a path with a directory");
    ask(agent, &format!("mkdir -p {}", directory.display()));
    agent
        .write_file(to, &content, mode)
        .unwrap_or_else(|cause| panic!("{to}: {cause}"));
}

/// The package manager knows one repository, on the fixtures disk.
fn use_repository(agent: &mut Agent, name: &str) {
    ask(
        agent,
        &format!(
            "set -e; [ -e /etc/pacman.conf.installed ] || cp /etc/pacman.conf /etc/pacman.conf.installed; \
             {{ sed '/^\\[options\\]/,$!d; /^\\[options\\]/b; /^\\[/,$d' /etc/pacman.conf.installed; \
                printf '\\n[rachi-test]\\nSigLevel = Optional TrustAll\\nServer = file://{FIXTURES}/{name}\\n'; \
             }} > /etc/pacman.conf"
        ),
    );
}

/// The installed system with everything of the packages in it, the fixtures
/// mounted and the user's services running.
fn started() -> (Scenario, Agent) {
    let mut scenario = installed_machine(
        "pkg",
        |spec| spec.read_only_disk = Some(required_path("VMTEST_FIXTURES")),
        |_, _| {},
    );
    let mut agent = boot(&mut scenario);
    let programs = required_path("VMTEST_PROGRAMS");
    for program in PROGRAMS {
        put(
            &mut agent,
            &programs.join(program),
            &format!("/usr/bin/{program}"),
            0o755,
        );
    }
    for (from, to, mode) in FILES {
        put(&mut agent, &distribution_file(from), to, mode);
    }
    use_repository(&mut agent, "repo");
    let state = ask(
        &mut agent,
        &format!(
            "set -e; mkdir -p {FIXTURES}; mount -o ro /dev/disk/by-id/virtio-fixtures {FIXTURES}; \
             systemctl daemon-reload; systemctl reload dbus; \
             systemctl --global enable rachi-pkgd.socket; loginctl enable-linger {USER}; \
             systemctl start user@$(id -u {USER}).service; \
             systemctl --machine={USER}@ --user daemon-reload; \
             systemctl --machine={USER}@ --user start rachi-pkgd.socket; \
             pacman -Sy --noconfirm >/dev/null; \
             timeout 240 systemctl is-system-running --wait || true"
        ),
    );
    println!("the system is {state}");
    (scenario, agent)
}

fn allow(agent: &mut Agent) {
    agent
        .write_file(RULE_FILE, RULE.as_bytes(), 0o644)
        .expect("the polkit rule is written");
    // polkitd notices the file by itself, not at once.
    ask(agent, "chmod 755 /etc/polkit-1/rules.d; sleep 3");
}

/// `rachi pkg` as a program of the user's session asks: a unit of the user.
fn pkg(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let machine = format!("--machine={USER}@");
    let mut argv = vec![
        "systemd-run",
        &machine,
        "--user",
        "--wait",
        "--pipe",
        "--collect",
        "--quiet",
        "--",
        "/usr/bin/rachi",
        "pkg",
    ];
    argv.extend(arguments);
    argv.push("--json");
    let reply = run(agent, &argv);
    println!("rachi pkg {}: {:?}", arguments.join(" "), reply.code);
    reply
}

/// An installation asked for in a terminal of the user, where the password
/// is typed once the question is there: what is typed earlier is dropped.
fn install_in_terminal(agent: &mut Agent, package: &str, password: &str) -> Reply {
    let typed = format!(
        "{{ until grep -q Password: /tmp/terminal; do sleep 0.2; done; sleep 1; \
            echo '{password}'; sleep 5; }} \
         | script --quiet --return --flush --command '/usr/bin/rachi pkg install {package}' /tmp/terminal"
    );
    let machine = format!("--machine={USER}@");
    run(
        agent,
        &[
            "systemd-run",
            &machine,
            "--user",
            "--wait",
            "--pipe",
            "--collect",
            "--quiet",
            "--",
            "sh",
            "-c",
            &format!("rm -f /tmp/terminal; touch /tmp/terminal; {typed}"),
        ],
    )
}

fn version(agent: &mut Agent, package: &str) -> Option<String> {
    let reply = run(agent, &["pacman", "-Q", package]);
    let (_, version) = reply.stdout.trim().split_once(' ')?;
    Some(version.to_owned())
}

fn home_file(agent: &mut Agent, relative: &str) -> String {
    ask(
        agent,
        &format!("cat /home/{USER}/{relative} 2>/dev/null || true"),
    )
}

fn transactions(agent: &mut Agent) -> Vec<Value> {
    run(agent, &["/usr/bin/rachi", "tx", "list", "--json"]).data()["transactions"]
        .as_array()
        .expect("a list")
        .clone()
}

fn assert_settled(agent: &mut Agent) {
    let diff = pkg(agent, &["diff"]).data()["diff"].clone();
    for side in ["missing", "extra", "drift"] {
        assert_eq!(diff[side], json!([]), "{side} in {diff}");
    }
}

/// What the units said, for the log of a failed run.
fn print_units(agent: &mut Agent) {
    let said = ask(
        agent,
        &format!(
            "journalctl --boot --no-pager -o short-monotonic -u rachi-pkg-helper -u polkit | tail -40; \
             journalctl --boot --no-pager -o short-monotonic _SYSTEMD_USER_UNIT=rachi-pkgd.service | tail -20; \
             systemctl --machine={USER}@ --user --no-pager status rachi-pkgd.service rachi-pkgd.socket | head -40; true"
        ),
    );
    println!("== the units\n{said}");
}

fn finish(name: &str, began: Instant, mut scenario: Scenario, mut agent: Agent) {
    print_units(&mut agent);
    power_off(&mut scenario, agent);
    println!("timing: {name} took {} s", began.elapsed().as_secs());
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_pacman_tx() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
    allow(&mut agent);
    let before = transactions(&mut agent).len();

    let planned = pkg(&mut agent, &["install", "rachi-test-b", "--dry-run"]).data();
    assert_eq!(planned["changed"], false, "{planned}");
    assert_eq!(version(&mut agent, "rachi-test-b"), None);
    assert_eq!(transactions(&mut agent).len(), before);
    assert_eq!(home_file(&mut agent, ".config/rachi/packages.toml"), "");

    let installed = pkg(&mut agent, &["install", "rachi-test-b"]);
    print_units(&mut agent);
    let installed = installed.data();
    assert_eq!(installed["changed"], true, "{installed}");
    assert!(version(&mut agent, "rachi-test-b").is_some());
    assert!(
        version(&mut agent, "rachi-test-a").is_some(),
        "the dependency is missing"
    );
    let after = transactions(&mut agent);
    assert_eq!(after.len(), before + 1, "{after:?}");
    assert_eq!(after.last().expect("one")["state"], "committed");
    assert!(home_file(&mut agent, ".config/rachi/packages.toml").contains("rachi-test-b"));
    assert!(
        home_file(&mut agent, ".local/state/rachi/packages.applied.toml").contains("rachi-test-b")
    );
    assert_settled(&mut agent);

    // The repository moves on: an update brings the next version.
    let old = version(&mut agent, "rachi-test-a");
    use_repository(&mut agent, "repo-next");
    let updated = pkg(&mut agent, &["update"]).data();
    assert_eq!(updated["changed"], true, "{updated}");
    assert_ne!(version(&mut agent, "rachi-test-a"), old);

    let removed = pkg(&mut agent, &["remove", "rachi-test-b"]).data();
    assert_eq!(removed["changed"], true, "{removed}");
    assert_eq!(version(&mut agent, "rachi-test-b"), None);
    assert!(!home_file(&mut agent, ".config/rachi/packages.toml").contains("rachi-test-b"));
    assert_settled(&mut agent);
    assert_eq!(transactions(&mut agent).len(), before + 3);

    // Root has no session: a daemon of its own answers, the same helper works.
    let by_root = run(
        &mut agent,
        &["/usr/bin/rachi", "pkg", "install", "rachi-test-a", "--json"],
    );
    assert_eq!(by_root.data()["changed"], true);
    assert!(version(&mut agent, "rachi-test-a").is_some());

    let failed = ask(&mut agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");
    finish("pkg_pacman_tx", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn polkit_pkg_denied() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
    let before = transactions(&mut agent).len();

    // Nobody can be asked: no agent, no terminal.
    let refused = pkg(&mut agent, &["install", "rachi-test-a"]).refused(3);
    assert_eq!(refused["id"], "auth.required", "{refused}");
    assert_eq!(refused["details"]["reason"], "no_agent", "{refused}");
    assert_eq!(version(&mut agent, "rachi-test-a"), None);
    assert_eq!(transactions(&mut agent).len(), before);
    assert_eq!(home_file(&mut agent, ".config/rachi/packages.toml"), "");
    // Reading needs nobody.
    pkg(&mut agent, &["search", "rachi-test"]).data();

    // In a terminal the person is asked, and the password decides.
    ask(
        &mut agent,
        &format!("printf '{USER}:{PASSWORD}' | chpasswd; id -nG {USER} | grep -qw wheel"),
    );
    let wrong = install_in_terminal(&mut agent, "rachi-test-a", "not-the-password");
    println!("a wrong password: {wrong}");
    assert_eq!(wrong.code, Some(3), "{wrong}");
    assert_eq!(version(&mut agent, "rachi-test-a"), None);
    let right = install_in_terminal(&mut agent, "rachi-test-a", PASSWORD);
    println!("the right password: {right}");
    print_units(&mut agent);
    assert_eq!(right.code, Some(0), "{right}");
    assert!(version(&mut agent, "rachi-test-a").is_some());
    finish("polkit_pkg_denied", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_sync_idempotent() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
    allow(&mut agent);
    ask(
        &mut agent,
        &format!(
            "runuser -u {USER} -- sh -c 'mkdir -p ~/.config/rachi; \
             printf \"[pacman]\\npackages = [\\\"rachi-test-b\\\"]\\n\" > ~/.config/rachi/packages.toml'"
        ),
    );
    let explicit = ask(&mut agent, "pacman -Qqe | sort");

    assert_eq!(pkg(&mut agent, &["sync"]).data()["changed"], true);
    assert!(version(&mut agent, "rachi-test-b").is_some());
    let between = transactions(&mut agent).len();
    for arguments in [&["sync"][..], &["sync", "--prune"]] {
        let again = pkg(&mut agent, arguments).data();
        assert_eq!(again["changed"], false, "{again}");
        assert_eq!(again["done"], json!([]), "{again}");
    }
    assert_eq!(transactions(&mut agent).len(), between);

    // Out of the manifest: only `--prune` removes it, and nothing else.
    ask(
        &mut agent,
        &format!("printf '' > /home/{USER}/.config/rachi/packages.toml"),
    );
    assert_eq!(pkg(&mut agent, &["sync"]).data()["changed"], false);
    assert!(version(&mut agent, "rachi-test-b").is_some());
    assert_eq!(
        pkg(&mut agent, &["sync", "--prune"]).data()["changed"],
        true
    );
    assert_eq!(version(&mut agent, "rachi-test-b"), None);
    assert_eq!(ask(&mut agent, "pacman -Qqe | sort"), explicit);
    finish("pkg_sync_idempotent", began, scenario, agent);
}
