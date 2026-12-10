use serde::Deserialize;

use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const UNITS_FAILED: &str = "units.failed";

const LIST_FAILED: &[&str] = &["systemctl", "--failed", "--output=json", "--no-pager"];

/// Units of the system manager that are in the failed state.
pub struct Units;

#[derive(Deserialize)]
struct ListedUnit {
    unit: String,
    load: String,
    sub: String,
}

impl Check for Units {
    fn id(&self) -> &'static str {
        "units"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let output = context.host.query(LIST_FAILED)?.checked(LIST_FAILED)?;
        let mut listed: Vec<ListedUnit> = serde_json::from_slice(&output.stdout)
            .map_err(|cause| CheckError::new(format!("{}: {cause}", LIST_FAILED.join(" "))))?;
        listed.sort_by(|first, second| first.unit.cmp(&second.unit));
        Ok(listed
            .into_iter()
            .map(|unit| Finding {
                id: UNITS_FAILED,
                severity: Severity::Critical,
                evidence: format!(
                    "{} failed (load: {}, sub: {})",
                    unit.unit, unit.load, unit.sub
                ),
                fix: Some(Fix {
                    hint:
                        "Read the unit's log of this boot, remove the cause, then restart the unit"
                            .to_owned(),
                    command: Some(format!("journalctl -b --no-pager -u {}", unit.unit)),
                    auto: false,
                }),
            })
            .collect())
    }
}
