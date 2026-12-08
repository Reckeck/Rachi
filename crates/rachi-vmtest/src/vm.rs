//! A running QEMU process and the channels into it.

use std::fs::{self, File};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::agent::AgentClient;
use crate::error::{Result, VmError};
use crate::qemu::{Firmware, MachineConfig};
use crate::qmp::Qmp;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const QMP_ATTEMPT: Duration = Duration::from_millis(100);
const TAIL_BYTES: usize = 2000;

pub struct Vm {
    child: Child,
    qmp: Qmp<UnixStream>,
    config: MachineConfig,
}

impl Vm {
    /// Spawns QEMU and waits until its QMP socket answers.
    pub fn start(config: MachineConfig) -> Result<Self> {
        fs::create_dir_all(&config.work_dir).map_err(VmError::io(format!(
            "creating {}",
            config.work_dir.display()
        )))?;
        let fresh_vars = !(config.keep_uefi_vars && config.uefi_vars().exists());
        if let Firmware::Uefi { vars_template, .. } = &config.firmware
            && fresh_vars
        {
            fs::copy(vars_template, config.uefi_vars()).map_err(VmError::io(format!(
                "copying UEFI variables from {}",
                vars_template.display()
            )))?;
        }
        let mut child = spawn(&config)?;
        match connect_qmp(&mut child, &config) {
            Ok(qmp) => Ok(Self { child, qmp, config }),
            Err(error) => {
                terminate(&mut child);
                Err(error)
            }
        }
    }

    /// Connects to the guest agent, waiting for it to come up.
    pub fn agent(&mut self, timeout: Duration) -> Result<AgentClient<UnixStream>> {
        AgentClient::connect(&self.config.agent_socket(), timeout)
    }

    pub fn qmp(&mut self) -> &mut Qmp<UnixStream> {
        &mut self.qmp
    }

    pub fn screenshot(&mut self, path: &Path) -> Result<()> {
        self.qmp.screendump(path)
    }

    /// Waits for the machine to power off.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().map_err(VmError::io("polling QEMU"))? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(VmError::Timeout {
                    what: "QEMU to exit".into(),
                    after: timeout,
                });
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    /// The guest's serial console so far.
    pub fn console_log(&self) -> String {
        read_lossy(&self.config.console_log())
    }

    pub fn kill(&mut self) {
        terminate(&mut self.child);
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        terminate(&mut self.child);
    }
}

fn stderr_log(config: &MachineConfig) -> PathBuf {
    config.work_dir.join("qemu.stderr.log")
}

fn spawn(config: &MachineConfig) -> Result<Child> {
    let create = |name: &str| {
        let path = config.work_dir.join(name);
        File::create(&path).map_err(VmError::io(format!("creating {}", path.display())))
    };
    Command::new(&config.qemu_binary)
        .args(config.arguments())
        .stdin(Stdio::null())
        .stdout(create("qemu.stdout.log")?)
        .stderr(create("qemu.stderr.log")?)
        .spawn()
        .map_err(VmError::io(format!(
            "starting {}",
            config.qemu_binary.display()
        )))
}

fn connect_qmp(child: &mut Child, config: &MachineConfig) -> Result<Qmp<UnixStream>> {
    let deadline = Instant::now() + config.qmp_connect_timeout;
    loop {
        let attempt = Qmp::connect(&config.qmp_socket(), QMP_ATTEMPT);
        if let Some(status) = child.try_wait().map_err(VmError::io("polling QEMU"))? {
            return Err(exited(status, config));
        }
        match attempt {
            Ok(qmp) => return Ok(qmp),
            Err(VmError::Timeout { .. }) if Instant::now() < deadline => {}
            Err(VmError::Timeout { .. }) => {
                return Err(VmError::Timeout {
                    what: "the QMP socket".into(),
                    after: config.qmp_connect_timeout,
                });
            }
            Err(error) => {
                thread::sleep(POLL_INTERVAL);
                return match child.try_wait() {
                    Ok(Some(status)) => Err(exited(status, config)),
                    _ => Err(error),
                };
            }
        }
    }
}

fn exited(status: ExitStatus, config: &MachineConfig) -> VmError {
    let console_tail = format!(
        "stderr:\n{}\nconsole:\n{}",
        tail(&read_lossy(&stderr_log(config))),
        tail(&read_lossy(&config.console_log()))
    );
    VmError::QemuExited {
        status: status.to_string(),
        console_tail,
    }
}

fn tail(text: &str) -> &str {
    let start = text.len().saturating_sub(TAIL_BYTES);
    let start = (start..=text.len())
        .find(|index| text.is_char_boundary(*index))
        .unwrap_or(text.len());
    &text[start..]
}

fn read_lossy(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// Kills and reaps; errors mean the child is already gone.
fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;
    use crate::qemu::Boot;

    fn fake_qemu(directory: &Path, body: &str) -> PathBuf {
        let path = directory.join("fake-qemu.sh");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn config(directory: &TempDir, body: &str) -> MachineConfig {
        let mut config = MachineConfig::new(Boot::Disk("disk.qcow2".into()), directory.path());
        config.qemu_binary = fake_qemu(directory.path(), body);
        config.qmp_connect_timeout = Duration::from_millis(300);
        config
    }

    fn process_alive(pid: &str) -> bool {
        Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn immediate_exit_reports_qemu_exited_with_stderr() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(&directory, "echo 'no kvm here' >&2\nexit 3");
        match Vm::start(config) {
            Err(VmError::QemuExited {
                status,
                console_tail,
            }) => {
                assert!(status.contains('3'), "{status}");
                assert!(console_tail.contains("no kvm here"), "{console_tail}");
            }
            other => panic!("unexpected {:?}", other.err()),
        }
    }

    #[test]
    fn silent_qemu_times_out_and_is_killed() {
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("pid");
        let body = format!("echo $$ > '{}'\nexec sleep 30", pid_file.display());
        let result = Vm::start(config(&directory, &body));
        assert!(matches!(result, Err(VmError::Timeout { .. })));
        let pid = fs::read_to_string(&pid_file).unwrap();
        assert!(!process_alive(pid.trim()));
    }

    #[test]
    fn started_vm_talks_qmp_and_dies_with_its_handle() {
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("pid");
        let body = format!("echo $$ > '{}'\nexec sleep 30", pid_file.display());
        let config = config(&directory, &body);
        let listener = UnixListener::bind(config.qmp_socket()).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            writeln!(writer, r#"{{"QMP":{{}}}}"#).unwrap();
            for _ in BufReader::new(stream).lines() {
                writeln!(writer, r#"{{"return":{{"status":"running"}}}}"#).unwrap();
            }
        });
        let mut vm = Vm::start(config).unwrap();
        assert_eq!(vm.qmp().status().unwrap(), "running");
        vm.screenshot(Path::new("shot.png")).unwrap();
        assert!(vm.wait_exit(Duration::from_millis(100)).is_err());
        assert_eq!(vm.console_log(), "");
        let pid = fs::read_to_string(&pid_file).unwrap();
        assert!(process_alive(pid.trim()));
        drop(vm);
        assert!(!process_alive(pid.trim()));
        server.join().unwrap();
    }
}
