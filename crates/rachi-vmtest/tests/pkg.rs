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
use std::time::{Duration, Instant};

use rachi_vmtest::Agent;
use serde::Deserialize;
use serde_json::{Value, json};

use common::reply::{Reply, run};
use common::{Scenario, USER, ask, boot, installed_machine, power_off, required_path, shell};

const FIXTURES: &str = "/mnt/rachi-fixtures";
/// Where the files of the distribution go, kept by the distribution.
const FILES: &str = include_str!("../../../distributions/arch/packaging/files.toml");
const PROGRAMS: [&str; 6] = [
    "rachi",
    "rachi-pkgd",
    "rachi-pkg-helper",
    "rachi-pkg-backend-flatpak",
    "rachi-pkg-backend-mise",
    "rachi-pkg-backend-oci",
];
/// A person who need not confirm: what a scenario that is not about the
/// question works with.
const RULE: &str = r#"polkit.addRule(function(action, subject) {
    if (action.id == "org.rachi.pkg.system" && subject.user == "rachi") {
        return polkit.Result.YES;
    }
});
"#;
const PASSWORD: &str = "a-password-of-the-test";

#[derive(Deserialize)]
struct Files {
    file: Vec<PlacedFile>,
}

#[derive(Deserialize)]
struct PlacedFile {
    from: String,
    to: String,
    mode: String,
}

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
    let files: Files = toml::from_str(FILES).expect("the list of the files is sound");
    for file in files.file {
        let mode = u32::from_str_radix(&file.mode, 8).expect("a mode in octal");
        put(&mut agent, &distribution_file(&file.from), &file.to, mode);
    }
    use_repository(&mut agent, "repo");
    settle(&mut agent);
    ask(&mut agent, "pacman -Sy --noconfirm");
    (scenario, agent)
}

/// What every start needs: the fixtures mounted, the user's services up.
fn settle(agent: &mut Agent) {
    let state = ask(
        agent,
        &format!(
            "set -e; mkdir -p {FIXTURES}; mount -o ro /dev/disk/by-id/virtio-fixtures {FIXTURES}; \
             systemctl daemon-reload; systemctl reload dbus; \
             systemctl --global --quiet enable rachi-pkgd.socket; loginctl enable-linger {USER}; \
             systemctl start user@$(id -u {USER}).service; \
             systemctl --machine={USER}@ --user daemon-reload; \
             systemctl --machine={USER}@ --user start rachi-pkgd.socket; \
             timeout 240 systemctl is-system-running --wait || true"
        ),
    );
    println!("the system is {state}");
}

fn restart(scenario: &mut Scenario, agent: Agent) -> Agent {
    power_off(scenario, agent);
    let mut agent = boot(scenario);
    settle(&mut agent);
    agent
}

fn allow(agent: &mut Agent) {
    // polkitd notices the file by itself, not at once.
    ask(
        agent,
        &format!(
            "cat > /etc/polkit-1/rules.d/49-rachi-test.rules <<'RULE'\n{RULE}RULE\n\
             chmod 755 /etc/polkit-1/rules.d; sleep 3"
        ),
    );
}

/// A command as a program of the user's session: a unit of the user.
fn as_user(agent: &mut Agent, argv: &[&str]) -> Reply {
    let machine = format!("--machine={USER}@");
    let mut whole = vec![
        "systemd-run",
        &machine,
        "--user",
        "--wait",
        "--pipe",
        "--collect",
        "--quiet",
        "--",
    ];
    whole.extend(argv);
    run(agent, &whole)
}

fn user_shell(agent: &mut Agent, script: &str) -> String {
    let reply = as_user(agent, &["sh", "-c", script]);
    assert_eq!(reply.code, Some(0), "{reply}");
    reply.stdout.trim().to_owned()
}

fn pkg(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let mut argv = vec!["/usr/bin/rachi", "pkg"];
    argv.extend(arguments);
    argv.push("--json");
    let began = Instant::now();
    let reply = as_user(agent, &argv);
    println!(
        "rachi pkg {}: {:?}, {} ms",
        arguments.join(" "),
        reply.code,
        began.elapsed().as_millis()
    );
    reply
}

fn enable(agent: &mut Agent, module: &str) {
    as_user(
        agent,
        &["/usr/bin/rachi", "module", "enable", module, "--json"],
    )
    .data();
}

/// An installation asked for in a terminal of the user, where the password
/// is typed once the question is there: what is typed earlier is dropped.
fn install_in_terminal(agent: &mut Agent, package: &str, password: &str) -> Reply {
    let typed = format!(
        "{{ until grep -q Password: /tmp/terminal; do sleep 0.2; done; sleep 1; \
            echo '{password}'; sleep 5; }} \
         | script --quiet --return --flush --command '/usr/bin/rachi pkg install {package}' /tmp/terminal"
    );
    as_user(
        agent,
        &[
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

    // Nobody calls: the helper ends by itself, and at once when it does.
    let (code, _) = shell(
        &mut agent,
        "timeout 90 sh -c 'while systemctl is-active --quiet rachi-pkg-helper; do sleep 1; done' && sleep 3",
        Duration::from_secs(120),
    );
    assert_eq!(code, Some(0), "the helper does not end");
    assert_eq!(
        ask(
            &mut agent,
            "systemctl show --property=ActiveState --value rachi-pkg-helper; \
             systemctl show --property=Result --value rachi-pkg-helper"
        ),
        "inactive\nsuccess"
    );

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

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_backend_crash_mid_install() {
    let began = Instant::now();
    let (mut scenario, mut agent) = started();
    allow(&mut agent);

    // A backend process that dies in the middle: the daemon outlives it.
    put(
        &mut agent,
        &required_path("VMTEST_PROGRAMS").join("rachi-pkg-backend-mem"),
        "/usr/local/lib/rachi-test/mem",
        0o755,
    );
    ask(
        &mut agent,
        "mkdir -p /usr/share/rachi/modules/pkg; \
         printf 'id = \"mem\"\nkind = \"pkg\"\ncontract = 1\ncaps = [\"pkg.search\"]\n' \
             > /usr/share/rachi/modules/pkg/mem.toml",
    );
    let wrapper = "#!/bin/sh\n\
         [ -e /tmp/die-in-install ] && set -- --die-in-install\n\
         exec /usr/local/lib/rachi-test/mem --state /tmp/mem-state --offer first=1 --offer second=1 \"$@\"\n";
    agent
        .write_file("/usr/bin/rachi-pkg-backend-mem", wrapper.as_bytes(), 0o755)
        .expect("the backend of the test is written");
    enable(&mut agent, "pkg.mem");
    let daemon = "systemctl --user show --property=MainPID --value rachi-pkgd.service";
    pkg(&mut agent, &["list"]).data();
    let pid = user_shell(&mut agent, daemon);
    ask(&mut agent, "touch /tmp/die-in-install");
    let refused = pkg(&mut agent, &["install", "first", "second", "--via", "mem"]).refused(1);
    println!("a backend that died: {refused}");
    assert_eq!(refused["details"]["backend"], "mem", "{refused}");
    ask(&mut agent, "rm /tmp/die-in-install");
    pkg(&mut agent, &["install", "first", "second", "--via", "mem"]).data();
    assert_settled(&mut agent);
    assert_eq!(
        user_shell(&mut agent, daemon),
        pid,
        "the daemon was restarted"
    );

    // The package manager killed in the middle: the files are there, the
    // script of the package has not ended.
    let replaced = ask(&mut agent, "findmnt -no FSROOT /");
    user_shell(
        &mut agent,
        "systemd-run --user --collect --quiet --unit=slow-install -- sh -c \
         '/usr/bin/rachi pkg install rachi-test-slow --json > /tmp/slow.json; echo $? > /tmp/slow.code'",
    );
    ask(
        &mut agent,
        "timeout 50 sh -c 'until [ -e /usr/bin/rachi-test-slow ] && pgrep -x sleep; do sleep 0.3; done'; \
         pkill -KILL -x pacman",
    );
    let killed = Instant::now();
    let (code, answer) = shell(
        &mut agent,
        "timeout 900 sh -c 'until [ -s /tmp/slow.code ]; do sleep 1; done'; cat /tmp/slow.code /tmp/slow.json",
        Duration::from_secs(930),
    );
    println!(
        "the answer {} s after the kill: {code:?} {answer}",
        killed.elapsed().as_secs()
    );
    print_units(&mut agent);
    let (code, document) = answer.split_once('\n').expect("a code and a document");
    assert_eq!(code, "1");
    let document: Value = serde_json::from_str(document).expect("a document");
    let details = &document["error"]["details"];
    assert_eq!(details["backend"], "pacman", "{document}");
    assert_eq!(details["rolled_back"], true, "{document}");
    assert_eq!(details["outcome"], "needs_reboot", "{document}");
    assert!(!home_file(&mut agent, ".config/rachi/packages.toml").contains("rachi-test-slow"));
    assert_eq!(replaced, "/@");

    let mut agent = restart(&mut scenario, agent);
    assert_eq!(ask(&mut agent, "findmnt -no FSROOT /"), "/@");
    assert_eq!(version(&mut agent, "rachi-test-slow"), None);
    ask(&mut agent, "test ! -e /usr/bin/rachi-test-slow");
    ask(&mut agent, "test ! -e /var/lib/pacman/db.lck");
    pkg(&mut agent, &["install", "rachi-test-a"]).data();
    finish("pkg_backend_crash_mid_install", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_reboot_guard() {
    let began = Instant::now();
    let (mut scenario, mut agent) = started();
    allow(&mut agent);
    pkg(&mut agent, &["install", "rachi-test-a"]).data();
    let record = transactions(&mut agent).pop().expect("a transaction");
    let id = record["id"].as_str().expect("an id").to_owned();
    let taken = run(
        &mut agent,
        &["/usr/bin/rachi", "tx", "rollback", &id, "--json"],
    )
    .data();
    assert_eq!(taken["outcome"], "needs_reboot", "{taken}");

    // Until the restart: neither past `rachi` nor through it.
    let images = "cd /efi/EFI/Linux && sha256sum *";
    let before = ask(&mut agent, images);
    let direct = run(&mut agent, &["pacman", "-S", "--noconfirm", "rachi-test-b"]);
    println!("pacman past rachi: {direct}");
    assert_eq!(direct.code, Some(1), "{direct}");
    assert!(
        format!("{direct}").contains("a rollback waits for a restart"),
        "{direct}"
    );
    assert_eq!(version(&mut agent, "rachi-test-b"), None);
    let refused = pkg(&mut agent, &["install", "rachi-test-b"]).refused(1);
    assert_eq!(refused["id"], "system.reboot_pending", "{refused}");
    assert_eq!(ask(&mut agent, images), before, "the image was touched");

    let mut agent = restart(&mut scenario, agent);
    assert_eq!(version(&mut agent, "rachi-test-a"), None);
    // The manifest is the user's file, outside the root: it still wants the
    // package, and a sync brings it back.
    let diff = pkg(&mut agent, &["diff"]).data()["diff"].clone();
    println!("after the rollback: {diff}");
    assert_eq!(diff["missing"].as_array().map(Vec::len), Some(1), "{diff}");
    assert_eq!(pkg(&mut agent, &["sync"]).data()["changed"], true);
    assert!(version(&mut agent, "rachi-test-a").is_some());
    let direct = run(&mut agent, &["pacman", "-S", "--noconfirm", "rachi-test-b"]);
    assert_eq!(direct.code, Some(0), "{direct}");
    finish("pkg_reboot_guard", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_module_disabled_sync() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
    user_shell(
        &mut agent,
        "mkdir -p ~/.config/rachi; \
         printf '[flatpak]\\npackages = [\"org.rachi.Test\"]\\n' > ~/.config/rachi/packages.toml",
    );
    let synced = pkg(&mut agent, &["sync"]).data();
    println!("the section of a module that is off: {synced}");
    assert_eq!(synced["changed"], false, "{synced}");
    assert!(
        synced["warnings"].to_string().contains("flatpak"),
        "{synced}"
    );

    let doctor = as_user(&mut agent, &["/usr/bin/rachi", "doctor", "--json"]);
    let findings = doctor.document()["findings"].clone();
    assert!(
        findings
            .as_array()
            .expect("a list")
            .iter()
            .any(|finding| finding["id"] == "pkg.module_disabled_section"),
        "{findings}"
    );
    let off = pkg(
        &mut agent,
        &["install", "org.rachi.Test", "--via", "flatpak"],
    )
    .refused(6);
    let unknown = pkg(&mut agent, &["install", "anything", "--via", "nothing"]).refused(2);
    println!("off: {off}\nunknown: {unknown}");
    finish("pkg_module_disabled_sync", began, scenario, agent);
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn module_enable_tx() {
    let began = Instant::now();
    let (mut scenario, mut agent) = started();
    ask(
        &mut agent,
        "mkdir -p /usr/share/rachi/modules/hw; \
         printf 'id = \"sample\"\nkind = \"hw\"\ncontract = 1\n' > /usr/share/rachi/modules/hw/sample.toml",
    );
    let rachi = |agent: &mut Agent, arguments: &[&str]| {
        let mut argv = vec!["/usr/bin/rachi"];
        argv.extend(arguments);
        argv.push("--json");
        run(agent, &argv)
    };
    let system_list =
        |agent: &mut Agent| ask(agent, "cat /etc/rachi/modules.toml 2>/dev/null || true");

    // The user's module: no root, no transaction.
    let before = transactions(&mut agent).len();
    enable(&mut agent, "pkg.flatpak");
    assert!(home_file(&mut agent, ".config/rachi/modules.toml").contains("pkg.flatpak"));
    as_user(
        &mut agent,
        &[
            "/usr/bin/rachi",
            "module",
            "disable",
            "pkg.flatpak",
            "--json",
        ],
    )
    .data();
    assert!(!home_file(&mut agent, ".config/rachi/modules.toml").contains("pkg.flatpak"));
    assert_eq!(transactions(&mut agent).len(), before);

    // The system's: root only, and a rollback takes it back.
    let refused = as_user(
        &mut agent,
        &["/usr/bin/rachi", "module", "enable", "hw.sample", "--json"],
    )
    .refused(3);
    assert_eq!(refused["id"], "auth.required", "{refused}");
    rachi(&mut agent, &["tx", "begin"]).data();
    rachi(&mut agent, &["module", "enable", "hw.sample"]).data();
    assert!(system_list(&mut agent).contains("hw.sample"));
    rachi(&mut agent, &["tx", "rollback"]).data();
    let mut agent = restart(&mut scenario, agent);
    assert!(!system_list(&mut agent).contains("hw.sample"));
    finish("module_enable_tx", began, scenario, agent);
}

/// The criterion of the milestone: every enabled source installs a package
/// and removes it, and the manifest and the system agree before and after.
#[test]
#[ignore = "needs a test image, QEMU, OVMF and the fixtures: scripts/vmtest-pkg.sh runs it"]
fn pkg_all_backends() {
    let began = Instant::now();
    let (scenario, mut agent) = started();
    allow(&mut agent);
    // The tools the sources work through come from the fixtures too.
    ask(
        &mut agent,
        &format!(
            "printf '\\n[rachi-tools]\\nSigLevel = Optional TrustAll\\nServer = file://{FIXTURES}/tools\\n' \
                 >> /etc/pacman.conf"
        ),
    );
    let (code, printed) = shell(
        &mut agent,
        "pacman -Sy --noconfirm --needed flatpak mise podman 2>&1 | tail -5; \
         pacman -Q flatpak mise podman",
        Duration::from_secs(600),
    );
    assert_eq!(code, Some(0), "{printed}");
    let fixtures: Value =
        serde_json::from_str(&ask(&mut agent, &format!("cat {FIXTURES}/fixtures.json")))
            .expect("the list of the fixtures");
    let text = |group: &str, key: &str| {
        fixtures[group][key]
            .as_str()
            .unwrap_or_else(|| panic!("no {group}.{key}"))
            .to_owned()
    };
    for module in ["pkg.flatpak", "pkg.mise", "pkg.oci"] {
        enable(&mut agent, module);
    }
    user_shell(
        &mut agent,
        &format!(
            "set -e; flatpak remote-add --user --no-gpg-verify {} file://{FIXTURES}/{}; \
             podman load --quiet --input {FIXTURES}/{}",
            text("flatpak", "remote"),
            text("flatpak", "repository"),
            text("oci", "archive"),
        ),
    );
    assert_settled(&mut agent);

    let remote = format!("remote={}", text("flatpak", "remote"));
    let url = format!("url=file://{FIXTURES}/{}", text("mise", "archive"));
    let checksum = format!("checksum=sha256:{}", text("mise", "sha256"));
    let tool = format!("http:{}", text("mise", "tool"));
    let (application, tool_version, image) = (
        text("flatpak", "application"),
        text("mise", "version"),
        text("oci", "image"),
    );
    let sources: [(&str, &str, Vec<&str>); 4] = [
        ("pacman", "rachi-test-a", vec![]),
        ("flatpak", &application, vec!["--set", &remote]),
        (
            "mise",
            &tool,
            vec![
                "--version",
                &tool_version,
                "--set",
                &url,
                "--set",
                &checksum,
            ],
        ),
        ("oci", "web", vec!["--image", &image]),
    ];
    for (source, package, extra) in &sources {
        let mut arguments = vec!["install", package, "--via", source];
        arguments.extend(extra);
        let reply = pkg(&mut agent, &arguments);
        println!("{reply}");
        assert_eq!(reply.data()["changed"], true, "{source}");
    }
    assert_settled(&mut agent);
    let listed = pkg(&mut agent, &["list"]).data().to_string();
    for (source, package, _) in &sources {
        assert!(
            listed.contains(package),
            "{source}: {package} not in {listed}"
        );
    }
    // Not only in a list: each of them works.
    user_shell(
        &mut agent,
        &format!(
            "set -e; rachi-test-a; test \"$(flatpak run --user {application})\" = rachi-test-flatpak; \
             MISE_YES=1 mise exec -- {}; systemctl --user is-active web.service",
            text("mise", "executable")
        ),
    );
    let again = pkg(&mut agent, &["sync"]).data();
    assert_eq!(again["changed"], false, "{again}");

    for (source, package, _) in &sources {
        let removed = pkg(&mut agent, &["remove", package, "--via", source]);
        assert_eq!(removed.data()["changed"], true, "{source}");
    }
    assert_settled(&mut agent);
    let listed = pkg(&mut agent, &["list"]).data().to_string();
    for (source, package, _) in &sources[1..] {
        assert!(!listed.contains(package), "{source}: {package} in {listed}");
    }
    assert_eq!(version(&mut agent, "rachi-test-a"), None);
    finish("pkg_all_backends", began, scenario, agent);
}
