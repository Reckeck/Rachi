//! An installation from an answer file, against whatever system it is given.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use install_engine::{EngineError, Event, run as walk};
use install_jobs::{Context, Job, Secrets, jobs};
use install_model::{InstallConfig, IssueKind, Modules, validate};
use install_plan::{Facts, InstallPlan, PlanError, booted_scheme, plan};
use install_sys::{
    Fake, FakeDisk, FirmwareKeys, FirmwareKind, LivePaths, Secret, SysError, System,
};
use rachi_agent::{AgentError, Report, ids};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::errors;

pub const STATE_SCHEMA: u32 = 1;

/// What the engine works from. Written before the first step and never
/// updated: what is done is read from the machine, not from here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct State {
    pub schema: u32,
    pub config: InstallConfig,
    pub plan: InstallPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// The step did its work.
    Ran,
    /// The step's result was already in place.
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StepReport {
    pub id: String,
    pub what: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct InstallOutput {
    pub disk: String,
    /// True when nothing was written: the steps ran against a model of the machine.
    pub dry_run: bool,
    pub steps: Vec<StepReport>,
    /// What is left for the user to do, said by the steps that left it.
    pub notes: Vec<String>,
    /// With `--dry-run`: every changing call the installation would make.
    pub transcript: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub answers: Option<String>,
    pub yes: bool,
    pub dry_run: bool,
    pub resume: bool,
    pub repository: Option<String>,
    pub target: Option<String>,
    pub kernel_args: Vec<String>,
}

fn probe_failed(error: SysError) -> AgentError {
    AgentError::new(errors::PROBE_FAILED, error.to_string())
        .detail("operation", error.operation.clone())
        .detail("cause", error.message)
}

fn read_text(system: &mut dyn System, path: &str) -> Result<Option<String>, AgentError> {
    let content = system.read(path).map_err(probe_failed)?;
    Ok(content.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

fn load_answers(system: &mut dyn System, path: &str) -> Result<InstallConfig, AgentError> {
    let invalid =
        |message: String| AgentError::new(errors::ANSWERS_INVALID, message).detail("file", path);
    let text = read_text(system, path)?
        .ok_or_else(|| invalid(format!("there is no answer file at {path}")))?;
    let config = InstallConfig::from_toml(&text).map_err(|error| invalid(error.to_string()))?;

    let issues = validate(&config, &Modules::v1());
    if let Some(deferred) = issues
        .iter()
        .find(|issue| issue.kind == IssueKind::Deferred)
    {
        return Err(
            AgentError::new(ids::MODULE_DEFERRED, deferred.message.clone())
                .detail("module", deferred.field.clone()),
        );
    }
    if !issues.is_empty() {
        let summary: Vec<String> = issues
            .iter()
            .map(|issue| format!("{}: {}", issue.field, issue.message))
            .collect();
        return Err(invalid(format!(
            "the answer file has {} problem(s): {}",
            issues.len(),
            summary.join("; ")
        ))
        .detail("issues", json!(issues)));
    }
    Ok(config)
}

fn read_secret(system: &mut dyn System, path: &str) -> Result<Secret, AgentError> {
    let missing = || {
        AgentError::new(
            errors::SECRET_MISSING,
            format!("{path} is missing or empty"),
        )
        .detail("file", path)
    };
    let text = read_text(system, path)?.ok_or_else(missing)?;
    let value = text.trim_end_matches(['\n', '\r']);
    if value.is_empty() {
        return Err(missing());
    }
    Ok(Secret::new(value))
}

fn load_secrets(system: &mut dyn System, config: &InstallConfig) -> Result<Secrets, AgentError> {
    let mut secrets = Secrets {
        disk_passphrase: Some(read_secret(
            system,
            &config.disk.encryption.password_file.to_string_lossy(),
        )?),
        ..Secrets::default()
    };
    for user in &config.users {
        let hash = read_secret(system, &user.password_hash_file.to_string_lossy())?;
        secrets.password_hashes.insert(user.name.clone(), hash);
    }
    Ok(secrets)
}

struct Machine {
    firmware: FirmwareKind,
    firmware_keys: FirmwareKeys,
    facts: Facts,
}

fn probe(
    system: &mut dyn System,
    config: &InstallConfig,
    repository: &str,
    kernel_args: &[String],
) -> Result<Machine, AgentError> {
    let disk = &config.disk.target;
    let firmware = system.firmware().map_err(probe_failed)?;
    let firmware_keys = system.firmware_keys().map_err(probe_failed)?;
    let facts = Facts {
        disk_bytes: system.disk_size(disk).map_err(probe_failed)?,
        rotational: system.is_rotational(disk).map_err(probe_failed)?,
        memory_bytes: system.memory_bytes().map_err(probe_failed)?,
        uefi: firmware == FirmwareKind::Uefi,
        setup_mode: firmware_keys.setup_mode,
        secure_boot: firmware_keys.secure_boot,
        repository: repository.to_owned(),
        kernel_args: kernel_args.to_vec(),
        hardware: system.hardware().map_err(probe_failed)?,
    };
    Ok(Machine {
        firmware,
        firmware_keys,
        facts,
    })
}

fn make_plan(config: &InstallConfig, facts: &Facts) -> Result<InstallPlan, AgentError> {
    plan(config, facts).map_err(|error| match error {
        PlanError::SecureBootForeignKeys => {
            AgentError::new(errors::SECURE_BOOT_FOREIGN_KEYS, error.to_string())
        }
        PlanError::FirmwareMismatch { .. } | PlanError::Layout(_) => {
            AgentError::new(errors::PLAN_REFUSED, error.to_string())
                .detail("cause", error.to_string())
        }
    })
}

fn load_state(system: &mut dyn System) -> Result<State, AgentError> {
    let file = LivePaths::state_file();
    let missing = |cause: String| {
        AgentError::new(
            errors::STATE_MISSING,
            format!("no installation to resume: {cause}"),
        )
        .detail("file", file)
        .detail("cause", cause)
    };
    let text =
        read_text(system, file)?.ok_or_else(|| missing("there is no state file".to_owned()))?;
    let probe: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| missing(error.to_string()))?;
    let schema = probe
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if schema > u64::from(STATE_SCHEMA) {
        return Err(missing(format!(
            "its schema {schema} is newer than {STATE_SCHEMA}, the newest this installer reads"
        )));
    }
    serde_json::from_value(probe).map_err(|error| missing(error.to_string()))
}

fn log_line(event: &Event) -> serde_json::Value {
    match event {
        Event::Skipped { id, index, total } => {
            json!({"event": "skipped", "step": id, "index": index, "total": total})
        }
        Event::Started {
            id,
            index,
            total,
            what,
        } => {
            json!({"event": "started", "step": id, "index": index, "total": total, "what": what})
        }
        Event::Finished { id } => json!({"event": "finished", "step": id}),
        Event::Failed { id, error } => {
            json!({"event": "failed", "step": id, "operation": error.operation, "cause": error.message})
        }
        Event::Released { id } => json!({"event": "released", "step": id}),
        Event::ReleaseFailed { id, error } => {
            json!({"event": "release-failed", "step": id, "operation": error.operation, "cause": error.message})
        }
    }
}

/// Walks the plan on `system`. Returns what each step did.
fn carry_out(
    steps: &[Box<dyn Job>],
    system: &mut dyn System,
    secrets: &Secrets,
    target: &str,
    cancel: &AtomicBool,
    log: &mut dyn Write,
) -> Result<Vec<StepReport>, AgentError> {
    let descriptions: Vec<String> = steps.iter().map(|step| step.describe()).collect();
    let mut reports = Vec::new();
    let mut context = Context {
        system,
        secrets,
        target,
    };
    let outcome = walk(steps, &mut context, cancel, &mut |event| {
        let _ = writeln!(log, "{}", log_line(&event));
        match event {
            Event::Skipped { id, index, .. } => {
                reports.push(StepReport {
                    id: id.to_owned(),
                    what: descriptions[index].clone(),
                    outcome: Outcome::Skipped,
                });
            }
            Event::Finished { id } => {
                let what = steps
                    .iter()
                    .position(|step| step.id() == id)
                    .map(|index| descriptions[index].clone());
                reports.push(StepReport {
                    id: id.to_owned(),
                    what: what.unwrap_or_default(),
                    outcome: Outcome::Ran,
                });
            }
            _ => {}
        }
    });
    match outcome {
        Ok(_) => Ok(reports),
        // A step that fails after a request to stop failed because of it:
        // Ctrl-C reaches the tool the step was running as well.
        Err(EngineError::Step { id, .. }) if cancel.load(Ordering::SeqCst) => Err(AgentError::new(
            errors::CANCELLED,
            format!("stopped during step `{id}`; run again with --resume to go on"),
        )
        .detail("before", id)),
        Err(EngineError::Step { id, error }) => Err(AgentError::new(
            errors::STEP_FAILED,
            format!("step `{id}` failed: {error}. Fix the cause and run again with --resume"),
        )
        .detail("step", id)
        .detail("operation", error.operation)
        .detail("cause", error.message)),
        Err(EngineError::Cancelled { before }) => Err(AgentError::new(
            errors::CANCELLED,
            format!("stopped before step `{before}`; run again with --resume to go on"),
        )
        .detail("before", before)),
    }
}

fn render(output: &InstallOutput) -> String {
    let mut lines = Vec::new();
    for step in &output.steps {
        let mark = match (output.dry_run, step.outcome) {
            (_, Outcome::Skipped) => "skip",
            (true, Outcome::Ran) => "plan",
            (false, Outcome::Ran) => "done",
        };
        lines.push(format!("{mark}  {:<11} {}", step.id, step.what));
    }
    if output.dry_run {
        lines.push(String::new());
        lines.push("Calls the installation would make:".to_owned());
        lines.extend(
            output
                .transcript
                .iter()
                .map(|line| format!("  {}", line.replace('\n', "\n    "))),
        );
        lines.push(String::new());
        lines.push(format!("Dry run: nothing was written to {}.", output.disk));
    } else {
        lines.push(String::new());
        lines.push(format!(
            "Installed on {}. Remove the live medium and reboot.",
            output.disk
        ));
    }
    for note in &output.notes {
        lines.push(String::new());
        lines.push(format!("Note: {note}"));
    }
    lines.join("\n")
}

pub fn run(
    request: &Request,
    system: &mut dyn System,
    cancel: &AtomicBool,
    log: &mut dyn Write,
) -> Result<Report<InstallOutput>, AgentError> {
    let answers = match &request.answers {
        Some(path) => Some(load_answers(system, path)?),
        None => None,
    };
    let repository = request
        .repository
        .as_deref()
        .unwrap_or(LivePaths::repository());
    let target = request.target.as_deref().unwrap_or(LivePaths::target());

    let (state, machine) = if request.resume {
        let state = load_state(system)?;
        if answers.as_ref().is_some_and(|given| *given != state.config) {
            return Err(AgentError::new(
                errors::STATE_MISMATCH,
                "the answer file differs from the one the interrupted installation was started with; \
                 resume without --answers, or start over without --resume",
            )
            .detail("file", LivePaths::state_file()));
        }
        let machine = probe(system, &state.config, repository, &request.kernel_args)?;
        // The plan was made for the firmware of the session that started
        // it. What it puts on the disk does not start under the other one.
        let (planned, booted) = (state.plan.scheme(), booted_scheme(&machine.facts));
        if planned != booted {
            return Err(AgentError::new(
                errors::STATE_OTHER_FIRMWARE,
                format!(
                    "the interrupted installation was planned for {planned} firmware, and the \
                     machine was started with {booted} now; start the live medium the way it \
                     was started then, or start over without --resume"
                ),
            )
            .detail("file", LivePaths::state_file())
            .detail("planned", planned.to_string())
            .detail("booted", booted.to_string()));
        }
        (state, machine)
    } else {
        let config = answers.ok_or_else(|| {
            AgentError::invalid_input("give --answers <file>, or --resume")
                .detail("argument", "--answers")
        })?;
        let machine = probe(system, &config, repository, &request.kernel_args)?;
        let plan = make_plan(&config, &machine.facts)?;
        (
            State {
                schema: STATE_SCHEMA,
                config,
                plan,
            },
            machine,
        )
    };

    let disk = state.config.disk.target.clone();
    let secrets = load_secrets(system, &state.config)?;
    let steps = jobs(&state.plan);
    let notes: Vec<String> = steps.iter().filter_map(|step| step.note()).collect();

    if request.dry_run {
        let mut model = Fake::new(machine.firmware, machine.facts.memory_bytes)
            .with_firmware_keys(machine.firmware_keys)
            .with_disk(&disk, FakeDisk::new(machine.facts.disk_bytes));
        let reports = carry_out(
            &steps,
            &mut model,
            &secrets,
            target,
            cancel,
            &mut std::io::sink(),
        )?;
        let output = InstallOutput {
            disk,
            dry_run: true,
            steps: reports,
            notes,
            transcript: model.transcript().to_vec(),
        };
        let text = render(&output);
        return Ok(Report::ok(output, text));
    }

    if !request.yes {
        return Err(AgentError::new(
            errors::CONFIRMATION_REQUIRED,
            format!("this erases everything on {disk}; look at the plan with --dry-run, then confirm with --yes"),
        )
        .detail("disk", disk));
    }
    if !request.resume {
        let text = serde_json::to_vec_pretty(&state).map_err(AgentError::internal)?;
        system
            .write(LivePaths::state_file(), &text, 0o600)
            .map_err(probe_failed)?;
    }
    let reports = carry_out(&steps, system, &secrets, target, cancel, log)?;
    let output = InstallOutput {
        disk,
        dry_run: false,
        steps: reports,
        notes,
        transcript: Vec::new(),
    };
    let text = render(&output);
    Ok(Report::ok(output, text))
}

#[cfg(test)]
mod tests {
    use install_sys::Files;
    use rachi_agent::ExitCode;

    use super::*;

    const DISK: &str = "/dev/disk/by-id/virtio-target";
    const ANSWERS_FILE: &str = "/tmp/answers.toml";
    const GIB: u64 = 1 << 30;

    const ANSWERS: &str = r#"
schema = 1
mode = "disk"
locale = "en_US.UTF-8"
keymap = ["us"]
timezone = "UTC"
hostname = "rachi"

[disk]
target = "/dev/disk/by-id/virtio-target"
scenario = "erase"
[disk.encryption]
password_file = "/tmp/luks"

[[users]]
name = "user"
password_hash_file = "/tmp/user-hash"
admin = true
"#;

    const SETUP_MODE: FirmwareKeys = FirmwareKeys {
        setup_mode: true,
        secure_boot: false,
    };

    fn machine_with(answers: &str) -> Fake {
        let mut fake = Fake::new(FirmwareKind::Uefi, 8 * GIB)
            .with_firmware_keys(SETUP_MODE)
            .with_disk(DISK, FakeDisk::new(64 * GIB));
        fake.write(ANSWERS_FILE, answers.as_bytes(), 0o600).unwrap();
        fake.write("/tmp/luks", b"correct horse\n", 0o600).unwrap();
        fake.write("/tmp/user-hash", b"$y$j9T$fake$hash\n", 0o600)
            .unwrap();
        fake.clear_transcript();
        fake
    }

    fn machine() -> Fake {
        machine_with(ANSWERS)
    }

    fn request() -> Request {
        Request {
            answers: Some(ANSWERS_FILE.to_owned()),
            target: Some("/mnt".to_owned()),
            ..Request::default()
        }
    }

    fn go(
        request: &Request,
        fake: &mut Fake,
    ) -> (Result<Report<InstallOutput>, AgentError>, String) {
        let mut log = Vec::new();
        let result = run(request, fake, &AtomicBool::new(false), &mut log);
        (result, String::from_utf8(log).unwrap())
    }

    fn count(fake: &Fake, prefix: &str) -> usize {
        fake.transcript()
            .iter()
            .filter(|line| line.starts_with(prefix))
            .count()
    }

    #[test]
    fn a_dry_run_shows_everything_and_writes_nothing() {
        let mut fake = machine();
        let (result, log) = go(
            &Request {
                dry_run: true,
                ..request()
            },
            &mut fake,
        );
        let report = result.unwrap();
        assert_eq!(report.code, ExitCode::Ok);
        assert!(
            fake.transcript().is_empty(),
            "the machine was touched: {:?}",
            fake.transcript()
        );
        assert!(log.is_empty());
        assert_eq!(report.data.steps.len(), 20);
        assert!(
            report
                .data
                .transcript
                .iter()
                .any(|line| line.starts_with("luks-format "))
        );
        assert!(report.text.contains("plan  partition"));
        assert!(report.text.contains("Dry run: nothing was written"));
        assert!(!report.text.contains("correct horse"));
    }

    #[test]
    fn an_installation_needs_an_explicit_yes() {
        let mut fake = machine();
        let (result, _) = go(&request(), &mut fake);
        let error = result.unwrap_err();
        assert_eq!(error.id(), "install.confirmation_required");
        assert_eq!(error.code(), ExitCode::InvalidInput);
        assert!(fake.transcript().is_empty());
    }

    #[test]
    fn a_confirmed_installation_records_its_state_and_logs_every_step() {
        let mut fake = machine();
        let (result, log) = go(
            &Request {
                yes: true,
                ..request()
            },
            &mut fake,
        );
        let report = result.unwrap();
        assert!(report.text.ends_with("Remove the live medium and reboot."));
        assert!(fake.transcript()[0].starts_with("write /run/rachi-install/state.json mode=600"));
        let state: State =
            serde_json::from_slice(&fake.read(LivePaths::state_file()).unwrap().unwrap()).unwrap();
        assert_eq!(state.schema, STATE_SCHEMA);
        assert_eq!(state.plan.jobs.len(), 20);
        let events: Vec<serde_json::Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[0]["event"], "started");
        assert_eq!(events[0]["step"], "partition");
        assert!(
            events
                .iter()
                .any(|event| event["event"] == "released" && event["step"] == "mount")
        );
        assert!(!log.contains("correct horse") && !log.contains("$y$j9T"));
    }

    #[test]
    fn a_failed_installation_is_resumed_without_repeating_what_is_done() {
        let mut fake = machine();
        fake.fail_on("packages ");
        let (result, log) = go(
            &Request {
                yes: true,
                ..request()
            },
            &mut fake,
        );
        let error = result.unwrap_err();
        assert_eq!(error.id(), "install.step_failed");
        assert_eq!(error.details()["step"], "unpack");
        assert!(log.contains("\"event\":\"failed\""));

        fake.clear_transcript();
        let resume = Request {
            resume: true,
            yes: true,
            answers: None,
            ..request()
        };
        let (result, _) = go(&resume, &mut fake);
        result.unwrap();
        assert_eq!(count(&fake, "partition "), 0);
        assert_eq!(count(&fake, "luks-format "), 0);
        assert_eq!(count(&fake, "packages "), 1);
        assert_eq!(count(&fake, "write /run/rachi-install/state.json"), 0);
    }

    #[test]
    fn a_stop_request_during_a_step_is_reported_as_a_stop_and_can_be_resumed() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let mut fake = machine();
        // Ctrl-C reaches the tool a step is running too: the tool dies, the
        // step fails, and the request to stop is already noted.
        fake.on_chroot(|_, _, _| {
            STOP.store(true, Ordering::SeqCst);
            Err(install_sys::SysError {
                operation: "arch-chroot".into(),
                message: "interrupted".into(),
            })
        });
        let mut log = Vec::new();
        let asked = Request {
            yes: true,
            ..request()
        };
        let error = run(&asked, &mut fake, &STOP, &mut log).unwrap_err();
        assert_eq!(error.id(), "install.cancelled");
        assert!(error.message().contains("stopped during step"));
        // Nothing stays mounted or open behind a stopped installation.
        let log = String::from_utf8(log).unwrap();
        assert!(log.contains("\"event\":\"released\""));

        fake.on_chroot(|_, _, _| Ok(String::new()));
        let resume = Request {
            resume: true,
            yes: true,
            answers: None,
            ..request()
        };
        go(&resume, &mut fake).0.unwrap();
    }

    #[test]
    fn the_log_goes_with_the_installed_system() {
        let mut fake = machine();
        fake.write(LivePaths::log_file(), b"{\"event\":\"started\"}\n", 0o644)
            .unwrap();
        let asked = Request {
            yes: true,
            ..request()
        };
        go(&asked, &mut fake).0.unwrap();
        // The target is unmounted by the end, so the write is what shows it,
        // and it comes before the record that marks the last step as done.
        let written = |path: &str| {
            let prefix = format!("write {path} ");
            fake.transcript()
                .iter()
                .position(|line| line.starts_with(&prefix))
        };
        let log = written("/mnt/var/log/rachi-install.jsonl").expect("the log is copied");
        let record = written("/mnt/etc/rachi/install.toml").expect("the record is written");
        assert!(log < record);
    }

    #[test]
    fn resuming_is_refused_without_a_state_or_with_other_answers() {
        let mut fake = machine();
        let resume = Request {
            resume: true,
            yes: true,
            ..request()
        };
        assert_eq!(
            go(&resume, &mut fake).0.unwrap_err().id(),
            "install.state_missing"
        );

        go(
            &Request {
                yes: true,
                ..request()
            },
            &mut fake,
        )
        .0
        .unwrap();
        fake.write(
            ANSWERS_FILE,
            ANSWERS.replace("\"rachi\"", "\"other\"").as_bytes(),
            0o600,
        )
        .unwrap();
        assert_eq!(
            go(&resume, &mut fake).0.unwrap_err().id(),
            "install.state_mismatch"
        );
    }

    #[test]
    fn a_state_from_a_newer_installer_is_refused() {
        let mut fake = machine();
        fake.write(
            LivePaths::state_file(),
            br#"{"schema": 2, "later": true}"#,
            0o600,
        )
        .unwrap();
        let error = go(
            &Request {
                resume: true,
                yes: true,
                answers: None,
                ..request()
            },
            &mut fake,
        )
        .0
        .unwrap_err();
        assert_eq!(error.id(), "install.state_missing");
        assert!(error.message().contains("newer"));
    }

    #[test]
    fn wrong_answers_never_reach_the_disk() {
        let cases = [
            (
                ANSWERS.replace("schema = 1", "schema = 1\nsurprise = true"),
                "install.answers_invalid",
            ),
            (
                ANSWERS.replace("hostname = \"rachi\"", "hostname = \"not a host name\""),
                "install.answers_invalid",
            ),
            (
                ANSWERS.replace("mode = \"disk\"", "mode = \"disk\"\nfirmware = \"bios\""),
                "install.plan_refused",
            ),
        ];
        for (answers, id) in cases {
            let mut fake = machine_with(&answers);
            let error = go(
                &Request {
                    yes: true,
                    ..request()
                },
                &mut fake,
            )
            .0
            .unwrap_err();
            assert_eq!(error.id(), id, "{}", error.message());
            assert!(error.missing_details().is_empty());
            assert!(fake.transcript().is_empty());
        }

        let mut fake = machine();
        let absent = Request {
            answers: Some("/tmp/absent.toml".to_owned()),
            yes: true,
            ..request()
        };
        assert_eq!(
            go(&absent, &mut fake).0.unwrap_err().id(),
            "install.answers_invalid"
        );
    }

    #[test]
    fn a_missing_secret_stops_the_installation_before_it_starts() {
        let mut fake = machine();
        fake.write("/tmp/luks", b"\n", 0o600).unwrap();
        fake.clear_transcript();
        let error = go(
            &Request {
                yes: true,
                ..request()
            },
            &mut fake,
        )
        .0
        .unwrap_err();
        assert_eq!(error.id(), "install.secret_missing");
        assert_eq!(error.details()["file"], "/tmp/luks");
        assert!(fake.transcript().is_empty());
    }

    #[test]
    fn secure_boot_under_keys_of_others_is_refused_before_the_disk_is_touched() {
        let mut fake = machine();
        fake.set_firmware_keys(FirmwareKeys {
            setup_mode: false,
            secure_boot: true,
        });
        for dry_run in [false, true] {
            let asked = Request {
                yes: true,
                dry_run,
                ..request()
            };
            let error = go(&asked, &mut fake).0.unwrap_err();
            assert_eq!(error.id(), "install.secure_boot_foreign_keys");
            assert_eq!(error.code(), ExitCode::Unsupported);
            assert!(error.message().contains("Setup Mode"));
            assert!(error.missing_details().is_empty());
            assert!(fake.transcript().is_empty());
        }
    }

    #[test]
    fn firmware_outside_setup_mode_is_installed_on_with_a_note_about_secure_boot() {
        let mut fake = machine();
        fake.set_firmware_keys(FirmwareKeys::default());
        for dry_run in [true, false] {
            let asked = Request {
                yes: true,
                dry_run,
                ..request()
            };
            let report = go(&asked, &mut fake).0.unwrap();
            let step = report
                .data
                .steps
                .iter()
                .find(|step| step.id == "secureboot")
                .expect("the step is reported");
            assert_eq!(step.outcome, Outcome::Skipped);
            assert!(step.what.contains("not in Setup Mode"), "{}", step.what);
            assert_eq!(report.data.notes.len(), 1);
            assert!(report.text.contains("Note: Secure Boot was not set up"));
            assert!(report.text.contains("skip  secureboot"));
            assert!(
                !report
                    .data
                    .transcript
                    .iter()
                    .chain(fake.transcript())
                    .any(|line| line.starts_with("enroll-keys") || line.starts_with("sign"))
            );
        }
    }

    #[test]
    fn resuming_after_the_keys_were_enrolled_goes_on_instead_of_skipping_or_refusing() {
        let mut fake = machine();
        fake.fail_on("write /mnt/etc/snapper/configs/root ");
        let asked = Request {
            yes: true,
            ..request()
        };
        let (result, log) = go(&asked, &mut fake);
        assert_eq!(result.unwrap_err().details()["step"], "snapper");
        assert_eq!(count(&fake, "enroll-keys "), 1);
        assert!(!log.contains("not a key"));

        fake.clear_transcript();
        let resume = Request {
            resume: true,
            yes: true,
            answers: None,
            ..request()
        };
        let report = go(&resume, &mut fake).0.unwrap();
        assert!(report.data.notes.is_empty());
        assert!(
            report
                .text
                .contains("skip  secureboot  create the machine's")
        );
        assert_eq!(count(&fake, "enroll-keys "), 0);
        assert_eq!(count(&fake, "signing-keys "), 0);
    }

    fn bios_machine() -> Fake {
        let mut fake =
            Fake::new(FirmwareKind::Bios, 8 * GIB).with_disk(DISK, FakeDisk::new(64 * GIB));
        fake.write(ANSWERS_FILE, ANSWERS.as_bytes(), 0o600).unwrap();
        fake.write("/tmp/luks", b"correct horse\n", 0o600).unwrap();
        fake.write("/tmp/user-hash", b"$y$j9T$fake$hash\n", 0o600)
            .unwrap();
        fake.clear_transcript();
        fake
    }

    fn confirmed() -> Request {
        Request {
            yes: true,
            ..request()
        }
    }

    fn resumed() -> Request {
        Request {
            resume: true,
            yes: true,
            answers: None,
            ..request()
        }
    }

    fn saved_state(fake: &mut Fake) -> State {
        serde_json::from_slice(&fake.read(LivePaths::state_file()).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn a_bios_machine_is_installed_on_and_its_records_name_the_firmware() {
        let mut fake = bios_machine();
        let report = go(&confirmed(), &mut fake).0.unwrap();
        assert_eq!(report.data.steps.len(), 20);
        assert!(report.data.notes.is_empty());
        assert!(report.text.contains("done  bootloader"));
        assert!(report.text.contains("skip  secureboot"));
        assert_eq!(
            count(&fake, &format!("bootloader-bios /mnt/boot {DISK}")),
            1
        );
        assert_eq!(count(&fake, "replace /mnt/boot/limine/limine.conf "), 1);
        assert_eq!(count(&fake, "replace /mnt/boot/limine.conf "), 1);
        for call in [
            "bootloader /mnt",
            "sign",
            "enroll-keys ",
            "policy-keys ",
            "loader-config-checksum ",
        ] {
            assert_eq!(count(&fake, call), 0, "`{call}` on BIOS");
        }

        let state = saved_state(&mut fake);
        assert_eq!(state.plan.scheme(), rachi_boot::BootScheme::Bios);
        assert!(
            serde_json::to_string(&state)
                .unwrap()
                .contains("\"scheme\":\"bios\"")
        );
        let Some(install_plan::Step::Finish { record }) = state.plan.jobs.last() else {
            panic!("finish is the last step")
        };
        assert!(record.contains("firmware = \"bios\"\n"), "{record}");
    }

    #[test]
    fn a_dry_run_on_a_bios_machine_shows_the_bios_plan_and_writes_nothing() {
        let mut fake = bios_machine();
        let asked = Request {
            dry_run: true,
            ..request()
        };
        let report = go(&asked, &mut fake).0.unwrap();
        assert!(fake.transcript().is_empty());
        let shown = report.data.transcript.join("\n");
        assert!(shown.contains("type=21686148-6449-6E6F-744E-656564454649"));
        assert!(shown.contains(&format!("bootloader-bios /mnt/boot {DISK}")));
        assert!(shown.contains("replace /mnt/boot/limine/limine.conf "));
        assert!(
            report
                .text
                .contains("plan  initramfs   build the initramfs and write the boot loader's menu")
        );
        assert!(
            report
                .text
                .contains("skip  secureboot  this machine starts without Secure Boot")
        );
    }

    #[test]
    fn a_bios_installation_that_failed_at_the_loader_or_the_menu_is_resumed() {
        for call in [
            "bootloader-bios ",
            "chroot /mnt: mkinitcpio ",
            "replace /mnt/boot/limine/limine.conf ",
            "replace /mnt/boot/limine.conf ",
        ] {
            let mut fake = bios_machine();
            fake.fail_on(call);
            let error = go(&confirmed(), &mut fake).0.unwrap_err();
            assert_eq!(error.id(), "install.step_failed", "{call}");

            fake.clear_transcript();
            go(&resumed(), &mut fake).0.unwrap();
            assert_eq!(count(&fake, "partition "), 0, "{call}");
            assert_eq!(count(&fake, "packages "), 0, "{call}");
            assert_eq!(count(&fake, "replace /mnt/boot/limine/limine.conf "), 1);
            assert_eq!(count(&fake, "replace /mnt/boot/limine.conf "), 1);

            // Nothing is left to do but mounting.
            fake.clear_transcript();
            let again = go(&resumed(), &mut fake).0.unwrap();
            let ran: Vec<&str> = again
                .data
                .steps
                .iter()
                .filter(|step| step.outcome == Outcome::Ran)
                .map(|step| step.id.as_str())
                .collect();
            assert_eq!(ran, ["mount"], "{call}");
        }
    }

    #[test]
    fn an_installation_is_not_resumed_on_a_machine_started_by_other_firmware() {
        let machines: [fn() -> Fake; 2] = [bios_machine, machine];
        let firmware = ["BIOS", "UEFI"];
        for started in 0..machines.len() {
            let resumed_on = 1 - started;
            let (planned, booted) = (firmware[started], firmware[resumed_on]);
            let mut first = machines[started]();
            fake_failure(&mut first);
            let state = first.read(LivePaths::state_file()).unwrap().unwrap();

            // The same live session cannot change its firmware; a state
            // file carried to another start of the medium can meet one.
            let other = machines[resumed_on];
            let mut second = other();
            second
                .write(LivePaths::state_file(), &state, 0o600)
                .unwrap();
            second.clear_transcript();
            for dry_run in [false, true] {
                let asked = Request {
                    dry_run,
                    ..resumed()
                };
                let error = go(&asked, &mut second).0.unwrap_err();
                assert_eq!(error.id(), "install.state_other_firmware");
                assert_eq!(error.code(), ExitCode::InvalidInput);
                assert_eq!(error.details()["planned"], planned);
                assert_eq!(error.details()["booted"], booted);
                assert!(error.missing_details().is_empty());
                assert!(second.transcript().is_empty());
            }
        }
    }

    fn fake_failure(fake: &mut Fake) {
        fake.fail_on("packages ");
        let error = go(&confirmed(), fake).0.unwrap_err();
        assert_eq!(error.id(), "install.step_failed");
    }
}
