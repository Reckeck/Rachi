//! `rachi` on an installed system: what it says of a fresh installation,
//! and a transaction taken back with the root.
//!
//! Needs a test image, QEMU, OVMF and `rachi` built from the working copy
//! (`VMTEST_RACHI`), so the scenarios are ignored by default;
//! `scripts/vmtest-core.sh` runs them. The system is installed once for a
//! run and each scenario starts from the saved state of that installation
//! (`VMTEST_INSTALLED`). `rachi` is no package yet: a scenario puts the
//! binary into the started system itself, as the guest agent is put there.

mod common;

use std::time::{Duration, Instant};

use rachi_vmtest::{Agent, ExecRequest};
use serde_json::Value;

use common::{Scenario, ask, boot, installed_machine, power_off, required_path};

const RACHI: &str = "/usr/local/bin/rachi";

/// A rollback builds a kernel image on the way.
const RACHI_LIMIT: Duration = Duration::from_secs(900);

/// What one call of `rachi` gave.
struct Reply {
    command: String,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Reply {
    /// The one JSON object `--json` promises on stdout, data or error.
    fn document(&self) -> Value {
        let parsed: Value = serde_json::from_str(self.stdout.trim()).unwrap_or_else(|cause| {
            panic!(
                "`{}` did not print one JSON document ({cause}): {self}",
                self.command
            )
        });
        assert!(parsed.is_object(), "not an object: {self}");
        parsed
    }

    /// The data of a call that must have succeeded.
    fn data(&self) -> Value {
        assert_eq!(self.code, Some(0), "{self}");
        self.document()
    }
}

impl std::fmt::Display for Reply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "`{}` exited with {:?}\nstdout: {}\nstderr: {}",
            self.command,
            self.code,
            self.stdout.trim(),
            self.stderr.trim()
        )
    }
}

/// Runs `rachi` as root with a home directory, as `sudo rachi` has one;
/// the guest agent is a service and has none.
fn rachi(agent: &mut Agent, arguments: &[&str]) -> Reply {
    let mut argv = vec![RACHI];
    argv.extend(arguments);
    let mut request = ExecRequest::new(&argv);
    request.env.push(("HOME".to_owned(), "/root".to_owned()));
    request.timeout = RACHI_LIMIT;
    let output = agent.exec_with(request).expect("the agent runs rachi");
    Reply {
        command: argv.join(" "),
        code: output.exit_code,
        stdout: output.stdout_text(),
        stderr: output.stderr_text(),
    }
}

/// The started system gets `rachi` from the working copy.
fn plant_rachi(agent: &mut Agent) {
    let binary =
        std::fs::read(required_path("VMTEST_RACHI")).expect("the rachi binary is readable");
    agent
        .write_file(RACHI, &binary, 0o755)
        .expect("rachi is put into the installed system");
    ask(agent, &format!("{RACHI} --version"));
}

/// The installed system, started, with `rachi` in it and its start finished.
fn started(name: &str) -> (Scenario, Agent) {
    let mut scenario = installed_machine(name, |_| {}, |_, _| {});
    let agent = ready(&mut scenario);
    (scenario, agent)
}

fn ready(scenario: &mut Scenario) -> Agent {
    let mut agent = boot(scenario);
    plant_rachi(&mut agent);
    let state = ask(
        &mut agent,
        "timeout 240 systemctl is-system-running --wait; true",
    );
    println!("the system is {state}");
    agent
}

fn assert_no_failed_units(agent: &mut Agent) {
    let failed = ask(agent, "systemctl --failed --no-legend");
    assert!(failed.is_empty(), "failed units:\n{failed}");
}

/// The findings of `rachi doctor`; none may be critical but the named ones.
fn doctor_findings(agent: &mut Agent, expected_critical: &[&str]) -> Vec<String> {
    let reply = rachi(agent, &["doctor", "--json"]);
    assert!(matches!(reply.code, Some(0 | 4)), "{reply}");
    let report = reply.document();
    let findings = report["findings"].as_array().expect("a list of findings");
    for finding in findings {
        let id = finding["id"].as_str().expect("a finding has an id");
        assert!(
            finding["severity"] != "critical" || expected_critical.contains(&id),
            "a critical finding: {finding}"
        );
    }
    println!("doctor: {}", report["findings"]);
    findings
        .iter()
        .map(|finding| finding["id"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn finish(name: &str, started: Instant, mut scenario: Scenario, agent: Agent) {
    power_off(&mut scenario, agent);
    println!("timing: {name} took {} s", started.elapsed().as_secs());
}

#[test]
#[ignore = "needs a test image, QEMU, OVMF and rachi: scripts/vmtest-core.sh runs it"]
fn doctor_clean() {
    let began = Instant::now();
    let (scenario, mut agent) = started("core");

    doctor_findings(&mut agent, &[]);
    let state = rachi(&mut agent, &["state", "--json"]).data();
    println!("state: {state}");
    assert_eq!(state["root"]["subvolume"], "@", "the root is not @");
    assert_eq!(state["root"]["snapshot_boot"], false);
    assert_eq!(state["root"]["reboot_pending"], false);
    assert_eq!(state["install"]["mode"], "disk");
    assert_eq!(state["install"]["encrypted"], true);
    assert_eq!(
        state["units"]["failed"],
        Value::Array(Vec::new()),
        "rachi state names failed units"
    );
    assert_no_failed_units(&mut agent);
    finish("doctor_clean", began, scenario, agent);
}
