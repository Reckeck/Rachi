//! The live image boots to a working session, on the firmware named by
//! `VMTEST_FIRMWARE` (UEFI when it is not set).
//!
//! Needs a test image (one built with the guest agent in it), QEMU and OVMF,
//! so it is ignored by default; the `iso` workflow builds the image and runs it.

mod common;

use std::env;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use rachi_vmtest::{Agent, FirmwareKind, Hypervisor, MachineSpec, machine};

use common::{firmware, on_firmware, required_path};

/// UEFI keeps the name the picture always had.
fn screenshot_name(firmware: FirmwareKind) -> String {
    match firmware {
        FirmwareKind::Uefi => "live_boots_rachios.png".to_owned(),
        other => format!("live_boots_rachios_{other}.png"),
    }
}

/// Runs a shell snippet in the guest and returns its trimmed stdout, whatever
/// the exit code.
fn shell(agent: &mut Agent, script: &str) -> String {
    let output = agent
        .exec(&["sh", "-c", script])
        .expect("the agent runs the command");
    output.stdout_text().trim().to_owned()
}

/// Polls `probe` until it yields a non-empty answer.
fn wait_for(agent: &mut Agent, what: &str, probe: &str, limit: Duration) -> String {
    let started = Instant::now();
    loop {
        let answer = shell(agent, probe);
        if !answer.is_empty() {
            return answer;
        }
        assert!(
            started.elapsed() < limit,
            "{what} did not happen within {limit:?}"
        );
        sleep(Duration::from_secs(2));
    }
}

#[test]
#[ignore = "needs a test image, QEMU and OVMF: the iso workflow runs it"]
fn live_boots_rachios() {
    let work_dir = tempfile::tempdir().unwrap();
    let mut spec = MachineSpec::new("live", work_dir.path());
    spec.image = Some(required_path("VMTEST_ISO"));
    // Nothing is installed here: the disk only has to exist.
    spec.disk_gb = 1;
    let firmware = firmware();
    on_firmware(&mut spec, firmware);
    spec.qemu.no_kvm = env::var_os("VMTEST_NO_KVM").is_some();
    let mut vm = machine(Hypervisor::Qemu, spec);
    vm.start().expect("QEMU starts and answers on QMP");

    let mut agent = match vm.agent(Duration::from_secs(300)) {
        Ok(agent) => agent,
        Err(error) => panic!(
            "the guest agent did not answer: {error}\nconsole:\n{}",
            vm.console()
        ),
    };

    let started_by = shell(
        &mut agent,
        "test -d /sys/firmware/efi && echo uefi || echo bios",
    );
    println!("the live system was started by {started_by} firmware");
    assert_eq!(
        started_by == "uefi",
        firmware.is_uefi(),
        "the machine has {firmware} firmware and the system says {started_by}"
    );

    // Evidence first, so a failed assertion below still leaves something to read.
    let report = |agent: &mut Agent| {
        shell(
            agent,
            "echo '== failed units'; systemctl --failed --no-legend; \
             echo '== systemd errors'; journalctl -b -p 3 -t systemd --no-pager -q; \
             echo '== session'; loginctl list-sessions --no-legend; \
             echo '== greetd and niri'; journalctl -b -u greetd --no-pager -q | tail -n 40; \
             journalctl -b --no-pager -q _COMM=niri | tail -n 40",
        )
    };

    let niri = wait_for(
        &mut agent,
        "niri starting",
        "pgrep -u live -x niri | head -n 1",
        Duration::from_secs(120),
    );
    println!("niri is running as pid {niri}");

    // A session that starts and dies at once is not a working session.
    sleep(Duration::from_secs(30));
    let still = shell(&mut agent, "pgrep -u live -x niri | head -n 1");
    let evidence = report(&mut agent);
    println!("{evidence}");
    assert_eq!(still, niri, "niri did not stay up for 30 s");
    let in_session = |command: &str| {
        format!(
            "sudo -u live XDG_RUNTIME_DIR=/run/user/1000 sh -c \
             'NIRI_SOCKET=$(ls /run/user/1000/niri.*.sock | head -n 1) {command}' 2>&1"
        )
    };
    // A running process is not a picture: niri must have an output to draw on.
    let outputs = shell(&mut agent, &in_session("niri msg outputs"));
    println!("== outputs\n{outputs}");
    assert!(
        outputs.contains("Output"),
        "niri has no output to draw on:\n{outputs}"
    );

    // QEMU cannot dump the screen of a 3D card, so the compositor takes the
    // picture and the agent hands the file over.
    let taken = shell(
        &mut agent,
        &in_session("niri msg action screenshot-screen --path /tmp/screen.png"),
    );
    println!("== screenshot\n{taken}");
    wait_for(
        &mut agent,
        "the screenshot file",
        "test -s /tmp/screen.png && echo ready",
        Duration::from_secs(20),
    );
    let picture = agent
        .read_file("/tmp/screen.png")
        .expect("the agent reads the screenshot");
    let screenshot = env::var_os("VMTEST_SCREENSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| work_dir.path().to_owned())
        .join(screenshot_name(firmware));
    std::fs::write(&screenshot, &picture).expect("the screenshot is saved");
    println!(
        "screenshot: {} ({} bytes)",
        screenshot.display(),
        picture.len()
    );

    let failed_units = shell(&mut agent, "systemctl --failed --no-legend");
    assert!(failed_units.is_empty(), "failed units:\n{failed_units}");
    let systemd_errors = shell(&mut agent, "journalctl -b -p 3 -t systemd --no-pager -q");
    assert!(
        systemd_errors.is_empty(),
        "systemd logged errors:\n{systemd_errors}"
    );

    agent
        .poweroff()
        .expect("the agent acknowledges before powering off");
    if let Err(error) = vm.wait_off(Duration::from_secs(90)) {
        let console = vm.console();
        let tail: Vec<&str> = console.lines().rev().take(25).collect();
        panic!(
            "the guest did not power off: {error}\nconsole tail (newest first):\n{}",
            tail.join("\n")
        );
    }
}
