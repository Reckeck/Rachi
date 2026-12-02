//! The harness checking itself on a real VM: QEMU starts, the guest agent
//! answers, commands and files cross the boundary, a screenshot is taken and
//! the guest powers off on request.
//!
//! Needs QEMU and a kernel with the agent in its initramfs, so it is ignored by
//! default; `mise run vmtest` builds both and runs it.

use std::env;
use std::path::PathBuf;
use std::time::Duration;

use rachi_vmtest::{Accel, AgentClient, Boot, ExecRequest, Firmware, MachineConfig, Vm};

fn required_path(variable: &str) -> PathBuf {
    let value = env::var_os(variable).unwrap_or_else(|| {
        panic!("{variable} is not set; run this scenario through `mise run vmtest`")
    });
    PathBuf::from(value)
}

fn boot_selfcheck_vm(work_dir: &std::path::Path, firmware: Firmware) -> Vm {
    let boot = Boot::Kernel {
        kernel: required_path("VMTEST_KERNEL"),
        initrd: required_path("VMTEST_INITRD"),
        cmdline: "quiet panic=-1".to_owned(),
    };
    let mut config = MachineConfig::new(boot, work_dir);
    config.memory_mb = 1024;
    config.firmware = firmware;
    if env::var_os("VMTEST_NO_KVM").is_some() {
        config.accel = Accel::Tcg;
    }
    Vm::start(config).expect("QEMU starts and answers on QMP")
}

fn connect_agent(vm: &mut Vm) -> AgentClient<std::os::unix::net::UnixStream> {
    match vm.agent(Duration::from_secs(90)) {
        Ok(agent) => agent,
        Err(error) => panic!(
            "the guest agent did not answer: {error}\nconsole:\n{}",
            vm.console_log()
        ),
    }
}

#[test]
#[ignore = "needs QEMU and a guest image: mise run vmtest"]
fn vmtest_selfcheck_bios() {
    selfcheck(Firmware::Bios);
}

#[test]
#[ignore = "needs QEMU, OVMF and a guest image: mise run vmtest"]
fn vmtest_selfcheck_uefi() {
    selfcheck(Firmware::Uefi {
        code: required_path("VMTEST_OVMF_CODE"),
        vars_template: required_path("VMTEST_OVMF_VARS"),
    });
}

fn selfcheck(firmware: Firmware) {
    let work_dir = tempfile::tempdir().unwrap();
    let mut vm = boot_selfcheck_vm(work_dir.path(), firmware);
    let mut agent = connect_agent(&mut vm);

    agent.ping().expect("the agent speaks our protocol version");

    let kernel = agent
        .exec(&["cat", "/proc/sys/kernel/osrelease"])
        .unwrap()
        .check()
        .unwrap();
    assert!(!kernel.stdout_text().trim().is_empty());

    let failing = agent
        .exec(&["sh", "-c", "echo out; echo err >&2; exit 3"])
        .unwrap();
    assert_eq!(failing.exit_code, Some(3));
    assert_eq!(failing.stdout_text(), "out\n");
    assert_eq!(failing.stderr_text(), "err\n");

    let mut slow = ExecRequest::new(&["sleep", "30"]);
    slow.timeout = Duration::from_millis(300);
    assert!(agent.exec_with(slow).unwrap().timed_out);

    let payload: Vec<u8> = (0..=255).cycle().take(70_000).collect();
    agent
        .write_file("/tmp/nested/payload.bin", &payload, 0o600)
        .unwrap();
    assert_eq!(agent.read_file("/tmp/nested/payload.bin").unwrap(), payload);
    assert!(agent.read_file("/tmp/absent").is_err());

    let screenshot = work_dir.path().join("screen.png");
    vm.screenshot(&screenshot).expect("QMP takes a screenshot");
    let image = std::fs::read(&screenshot).unwrap();
    assert!(
        image.starts_with(b"\x89PNG"),
        "the screenshot is a PNG file"
    );

    agent
        .poweroff()
        .expect("the agent acknowledges before powering off");
    let status = vm
        .wait_exit(Duration::from_secs(30))
        .expect("the guest powers off");
    assert!(status.success(), "QEMU exited with {status}");
}
