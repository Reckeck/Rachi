//! Health checks of a RachiOS system and their findings.
//!
//! A [`Check`] looks at one thing and returns [`Finding`]s. [`run`] walks a
//! list of checks, applies the repairs marked automatic when asked to, and
//! returns one [`DoctorReport`]. A check that could not look is itself a
//! finding: silence would read as health.

pub mod checks;
mod finding;

use std::fmt;

use rachi_agent::AgentError;
use rachi_host::{Host, HostError};
use rachi_paths::{SystemPaths, UserPaths};
use rachi_snap::SnapshotFs;
use rachi_tx::{Recovered, Transactions};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

pub use finding::{Finding, Fix, Severity, Summary};

/// The version of the report's shape.
pub const SCHEMA: u32 = 1;

/// A check could not look at the system.
pub const CHECK_FAILED: &str = "doctor.check_failed";
/// An automatic repair was tried and did not work.
pub const FIX_FAILED: &str = "doctor.fix_failed";

/// What a check may touch.
pub struct Context<'system> {
    pub host: &'system mut dyn Host,
    pub paths: &'system SystemPaths,
    pub fs: &'system dyn SnapshotFs,
    /// Where the user's files are, when a home directory is known. A check
    /// over those files looks at nothing without it.
    pub user: Option<&'system UserPaths>,
}

impl<'system> Context<'system> {
    pub fn new(
        host: &'system mut dyn Host,
        paths: &'system SystemPaths,
        fs: &'system dyn SnapshotFs,
    ) -> Self {
        Self {
            host,
            paths,
            fs,
            user: None,
        }
    }

    /// The same context with the user's files in reach.
    pub fn with_user(mut self, user: Option<&'system UserPaths>) -> Self {
        self.user = user;
        self
    }

    /// The transactions of the system, for a check that reads them.
    pub fn transactions(&mut self) -> Transactions<'system, &mut dyn Host> {
        Transactions::new(self.fs, &mut *self.host, self.paths)
    }

    /// The one repair of this crate that changes the system: it completes
    /// what an interruption left to do, as root and under the lock of the
    /// system, and decides nothing.
    pub fn recover(&mut self) -> Result<Recovered, CheckError> {
        Ok(self.transactions().recover()?)
    }
}

/// Why a check or a repair did not finish; the text is not localised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckError(String);

impl CheckError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CheckError {}

impl From<HostError> for CheckError {
    fn from(cause: HostError) -> Self {
        Self(cause.to_string())
    }
}

impl From<AgentError> for CheckError {
    fn from(cause: AgentError) -> Self {
        Self(cause.to_string())
    }
}

pub trait Check {
    /// A short name of the check, used when it cannot run.
    fn id(&self) -> &'static str;

    /// Looks and reports. Changes nothing.
    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError>;

    /// Repairs one finding of this check whose fix is marked automatic.
    fn fix(&self, _context: &mut Context, finding: &Finding) -> Result<(), CheckError> {
        Err(CheckError::new(format!(
            "{} has no automatic repair",
            finding.id
        )))
    }
}

/// What `rachi doctor` prints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct DoctorReport {
    pub schema: u32,
    /// What is wrong now, the worst first.
    pub findings: Vec<Finding>,
    /// What was wrong and was repaired by this run.
    pub fixed: Vec<Finding>,
    /// Counts of `findings`.
    pub summary: Summary,
}

impl DoctorReport {
    pub fn worst(&self) -> Option<Severity> {
        self.findings.iter().map(|finding| finding.severity).min()
    }

    /// Whether anything is a warning or worse: the caller exits with code 4.
    pub fn has_problems(&self) -> bool {
        self.worst()
            .is_some_and(|severity| severity <= Severity::Warning)
    }
}

/// Runs `checks` in order. With `fix`, every finding whose fix is automatic
/// is repaired and its check is run again, so the report shows what is left.
/// A finding counts as fixed only when that second look no longer has it.
pub fn run(checks: &[Box<dyn Check>], context: &mut Context, fix: bool) -> DoctorReport {
    let mut findings = Vec::new();
    let mut fixed = Vec::new();
    for check in checks {
        let check = check.as_ref();
        let mut found = look(check, context);
        if fix && found.iter().any(is_automatic) {
            let mut failures = Vec::new();
            let mut repaired = Vec::new();
            for finding in found.iter().filter(|finding| is_automatic(finding)) {
                match check.fix(context, finding) {
                    Ok(()) => repaired.push(finding.clone()),
                    Err(cause) => failures.push(Finding {
                        id: FIX_FAILED,
                        severity: Severity::Warning,
                        evidence: format!("{}: {cause}", finding.id),
                        fix: None,
                    }),
                }
            }
            found = look(check, context);
            fixed.extend(
                repaired
                    .into_iter()
                    .filter(|finding| !found.contains(finding)),
            );
            found.extend(failures);
        }
        findings.extend(found);
    }
    findings.sort_by_key(|finding| finding.severity);
    let count = |severity| {
        findings
            .iter()
            .filter(|finding| finding.severity == severity)
            .count()
    };
    DoctorReport {
        schema: SCHEMA,
        summary: Summary {
            critical: count(Severity::Critical),
            warning: count(Severity::Warning),
            info: count(Severity::Info),
        },
        findings,
        fixed,
    }
}

fn is_automatic(finding: &Finding) -> bool {
    finding.fix.as_ref().is_some_and(|fix| fix.auto)
}

fn look(check: &dyn Check, context: &mut Context) -> Vec<Finding> {
    check.run(context).unwrap_or_else(|cause| {
        vec![Finding {
            id: CHECK_FAILED,
            severity: Severity::Warning,
            evidence: format!("{}: {cause}", check.id()),
            fix: None,
        }]
    })
}

/// JSON Schema of [`DoctorReport`], as `rachi schema doctor` prints it.
pub fn schema() -> Value {
    rachi_agent::output_schema::<DoctorReport>()
}
