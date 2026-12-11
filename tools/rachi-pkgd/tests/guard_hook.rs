//! The guard hook of `distributions/arch/hooks` under a real `pacman`: while
//! a restart is awaited, a package manager started without `rachi` is
//! refused. It changes the packages of the machine it runs on:
//! `scripts/test-pacman.sh` runs it as root in a container of its own.

#[path = "common/container.rs"]
mod container;
use container::{installed, offer, require_container, shell, try_shell, use_test_repository};

const HOOK: &str = include_str!("../../../distributions/arch/hooks/00-rachi-guard.hook");
const GUARD: &str = include_str!("../../../distributions/arch/hooks/pacman-guard");
const FLAGS: &str = "/run/rachi";
const HOOK_HOME: &str = "/usr/share/libalpm/hooks/00-rachi-guard.hook";
const GUARD_HOME: &str = "/usr/share/rachi/hooks/pacman-guard";

/// The files put where the README of the hooks says.
fn install_guard() {
    shell("mkdir -p /usr/share/libalpm/hooks /usr/share/rachi/hooks");
    std::fs::write(HOOK_HOME, HOOK).unwrap();
    std::fs::write(GUARD_HOME, GUARD).unwrap();
    shell(&format!("chmod 755 {GUARD_HOME}"));
}

fn raise(flag: &str) {
    shell(&format!("mkdir -p {FLAGS} && touch {FLAGS}/{flag}"));
}

fn lower(flag: &str) {
    shell(&format!("rm -f {FLAGS}/{flag}"));
}

fn refused_while(flag: &str, reason: &str) {
    raise(flag);
    let (status, output) = try_shell("pacman -S --noconfirm rt-guarded");
    lower(flag);
    println!("{flag}: {status}\n{output}");
    assert_ne!(status, 0, "{output}");
    assert!(output.contains(reason), "{output}");
    assert_eq!(installed("rt-guarded"), None, "the package was installed");
}

#[test]
#[ignore = "changes the packages of the machine: scripts/test-pacman.sh"]
fn the_guard_refuses_a_direct_pacman_while_a_restart_is_awaited() {
    require_container();
    use_test_repository();
    install_guard();
    offer("rt-guarded", "1.0-1", "");
    shell("pacman -Sy");

    refused_while("reboot-pending", "a rollback waits for a restart");
    refused_while("snapboot", "booted from a snapshot");

    let (status, output) = try_shell("pacman -S --noconfirm rt-guarded");
    println!("no flag: {status}\n{output}");
    assert_eq!(status, 0, "{output}");
    assert!(installed("rt-guarded").is_some());

    raise("reboot-pending");
    let (status, output) = try_shell("pacman -R --noconfirm rt-guarded");
    lower("reboot-pending");
    assert_ne!(status, 0, "a removal is refused too: {output}");
    assert!(installed("rt-guarded").is_some());
    shell("pacman -R --noconfirm rt-guarded");
}

/// Recorded in the README of the hooks: `--dbonly` runs no hook, so the guard
/// does not stop it. If a later pacman changes that, this test says so.
#[test]
#[ignore = "changes the packages of the machine: scripts/test-pacman.sh"]
fn dbonly_and_the_guard() {
    require_container();
    use_test_repository();
    install_guard();
    offer("rt-guarded", "1.0-1", "");
    shell("pacman -Sy");

    raise("reboot-pending");
    let (status, output) = try_shell("pacman -S --dbonly --noconfirm rt-guarded");
    lower("reboot-pending");
    println!("dbonly: {status}\n{output}");
    assert_eq!(status, 0, "{output}");
    assert!(
        !output.contains("a rollback waits for a restart"),
        "--dbonly now runs the hooks; update distributions/arch/hooks/README.md: {output}"
    );
    shell("pacman -R --dbonly --noconfirm rt-guarded");
}
