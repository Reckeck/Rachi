//! `rachi doctor`: checks of the system's health and, on request, their fixes.

use clap::Args;
use rachi_agent::{AgentError, DryRunFlag, Report, ids};
use rachi_doctor::{Context, DoctorReport, Finding};
use rachi_paths::UserPaths;
use serde::Serialize;
use serde_json::Value;

use crate::Environment;
use crate::config::home_in_user_database;

#[derive(Args)]
pub struct Arguments {
    /// Apply the fixes that are safe to apply without asking
    #[arg(long)]
    pub fix: bool,
    #[command(flatten)]
    pub dry_run: DryRunFlag,
}

fn word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn finding_lines(label: &str, finding: &Finding, lines: &mut Vec<String>) {
    lines.push(format!("{label}  {}  {}", finding.id, finding.evidence));
    if let Some(fix) = &finding.fix {
        lines.push(format!("    {}", fix.hint));
        if let Some(command) = &fix.command {
            lines.push(format!("    $ {command}"));
        }
    }
}

fn render(report: &DoctorReport) -> String {
    let mut lines = Vec::new();
    for finding in &report.fixed {
        lines.push(format!("fixed  {}  {}", finding.id, finding.evidence));
    }
    for finding in &report.findings {
        finding_lines(&word(finding.severity), finding, &mut lines);
    }
    lines.push(format!(
        "{} critical, {} warnings, {} info",
        report.summary.critical, report.summary.warning, report.summary.info
    ));
    lines.join("\n")
}

pub fn run(
    arguments: &Arguments,
    environment: &Environment,
) -> Result<Report<DoctorReport>, AgentError> {
    let snapshots = environment.snapshots()?;
    let mut host = environment.host()?;
    let repair = arguments.fix && !arguments.dry_run.dry_run;
    if repair && host.effective_uid() != 0 {
        return Err(
            AgentError::new(ids::AUTH_REQUIRED, "repairing the system needs root")
                .detail("action", "repair the system"),
        );
    }
    let user = UserPaths::from_env_or_home(|| home_in_user_database(environment));
    let mut context =
        Context::new(&mut *host, &environment.system, &*snapshots).with_user(user.as_ref());
    let report = rachi_doctor::run(&rachi_doctor::checks::all(), &mut context, repair);
    let text = render(&report);
    if report.has_problems() {
        Ok(Report::problems(report, text))
    } else {
        Ok(Report::ok(report, text))
    }
}

pub fn schema() -> Result<Value, AgentError> {
    Ok(rachi_doctor::schema())
}
