use rachi_host::Host;

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const DB_LOCKED: &str = "pkg.db_locked";
pub const DB_DAMAGED: &str = "pkg.db_damaged";
pub const GUARD_HOOK_MISSING: &str = "pkg.guard_hook_missing";

const MANAGER_PROCESS: &[&str] = &["pgrep", "-x", "pacman"];
const CHECK_DATABASE: &[&str] = &["pacman", "-Dk"];
const ERROR_PREFIX: &str = "error: ";

/// The database of the package manager: whether a lock was left behind and
/// whether entries it records as installed are damaged. A database is only
/// looked at where the system has one. While the manager runs, both the lock
/// and the entries are in flux and nothing is said.
pub struct PackageDatabase;

/// Whether a process of the package manager exists. `pgrep` prints the ids
/// it found; it exits 1 and prints nothing when there is none.
fn manager_runs(host: &mut dyn Host) -> Result<bool, CheckError> {
    let output = host.query(MANAGER_PROCESS)?;
    match output.status {
        0 => Ok(!output.stdout_text().trim().is_empty()),
        1 if output.stdout.is_empty() => Ok(false),
        _ => Err(CheckError::new(format!(
            "{}: exit status {}",
            MANAGER_PROCESS.join(" "),
            output.status
        ))),
    }
}

/// `entry: problem` for each line `error: '<entry>': <problem>`; the lines
/// about dependencies and anything else the check reports are not damage.
fn damaged_entries(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix(ERROR_PREFIX))
        .filter_map(|text| text.strip_prefix('\'')?.split_once("': "))
        .filter(|(entry, problem)| !entry.is_empty() && !problem.trim().is_empty())
        .map(|(entry, problem)| format!("{entry}: {}", problem.trim()))
        .collect()
}

fn damage(host: &mut dyn Host) -> Result<Vec<Finding>, CheckError> {
    let output = host.query(CHECK_DATABASE)?;
    if output.status != 0 && output.status != 1 {
        return Err(CheckError::new(format!(
            "{}: exit status {}",
            CHECK_DATABASE.join(" "),
            output.status
        )));
    }
    let said = format!(
        "{}\n{}",
        output.stdout_text(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(damaged_entries(&said)
        .into_iter()
        .map(|entry| Finding {
            id: DB_DAMAGED,
            severity: Severity::Critical,
            evidence: format!(
                "a package is recorded as installed and its entry is damaged: {entry}"
            ),
            fix: Some(Fix {
                hint: "Usually a package manager that was killed in the middle of unpacking; the \
                       package is not whole. Take the transaction back with `rachi tx rollback`"
                    .to_owned(),
                command: None,
                auto: false,
            }),
        })
        .collect())
}

fn stale_lock(context: &Context) -> Finding {
    let lock = context.paths.package_db_lock();
    Finding {
        id: DB_LOCKED,
        severity: Severity::Warning,
        evidence: format!(
            "{} exists and no process of the package manager runs",
            lock.display()
        ),
        fix: Some(Fix {
            hint: "Left by a package manager that was killed; every package operation refuses \
                   while it is there. Check the database, then remove the file"
                .to_owned(),
            command: None,
            auto: false,
        }),
    }
}

impl Check for PackageDatabase {
    fn id(&self) -> &'static str {
        "pkg.database"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        if !context.host.exists(&context.paths.package_db_dir())?
            || manager_runs(&mut *context.host)?
        {
            return Ok(Vec::new());
        }
        let mut findings = Vec::new();
        if context.host.exists(&context.paths.package_db_lock())? {
            findings.push(stale_lock(context));
        }
        findings.extend(damage(&mut *context.host)?);
        Ok(findings)
    }
}

/// The hook that stops the package manager while the system waits for a
/// restart, and the script it runs. Nothing installs them yet, so this is
/// `info` and not a warning: a warning would be true on every system today.
pub struct GuardHook;

impl Check for GuardHook {
    fn id(&self) -> &'static str {
        "pkg.guard_hook"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        if !context.host.exists(&context.paths.package_db_dir())? {
            return Ok(Vec::new());
        }
        let mut missing = Vec::new();
        for path in [
            context.paths.package_guard_hook(),
            context.paths.package_guard_script(),
        ] {
            if !context.host.exists(&path)? {
                missing.push(path.display().to_string());
            }
        }
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![Finding {
            id: GUARD_HOOK_MISSING,
            severity: Severity::Info,
            evidence: format!("not there: {}", missing.join(", ")),
            fix: Some(Fix {
                hint: "Without the hook a package manager started outside `rachi` is not refused \
                       while the system waits for a restart after a rollback"
                    .to_owned(),
                command: None,
                auto: false,
            }),
        }])
    }
}
