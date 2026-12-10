//! The checks of M4 against a model of a system, and the runner around them.

use std::cell::Cell;
use std::path::PathBuf;

use rachi_doctor::checks::{RootSpace, Units};
use rachi_doctor::{Check, CheckError, Context, Finding, Fix, Severity, run};
use rachi_host::{FakeHost, Output};
use rachi_paths::SystemPaths;

const GIB: u64 = 1 << 30;

fn paths() -> SystemPaths {
    SystemPaths::new(PathBuf::from("/fake-root"))
}

fn findings_of(check: &dyn Check, host: &FakeHost) -> Vec<Finding> {
    let system = paths();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system);
    check.run(&mut context).expect("the check ran")
}

fn with_units(listing: &str) -> FakeHost {
    FakeHost::new().with_reply("systemctl --failed", Output::ok(listing))
}

fn with_space(size: u64, available: u64) -> FakeHost {
    FakeHost::new().with_reply(
        "df ",
        Output::ok(format!("1B-blocks       Avail\n{size} {available}\n")),
    )
}

#[test]
fn no_failed_unit_is_no_finding() {
    assert_eq!(findings_of(&Units, &with_units("[]")), []);
}

#[test]
fn every_failed_unit_is_a_critical_finding_that_names_it() {
    let listing = r#"[
        {"unit":"example-sync.service","load":"loaded","active":"failed","sub":"failed","description":"Example"},
        {"unit":"example-data.mount","load":"loaded","active":"failed","sub":"failed","description":"Example"}
    ]"#;
    let findings = findings_of(&Units, &with_units(listing));
    assert_eq!(findings.len(), 2);
    for finding in &findings {
        assert_eq!(finding.id, "units.failed");
        assert_eq!(finding.severity, Severity::Critical);
        assert!(!finding.fix.as_ref().unwrap().auto);
    }
    assert!(findings[0].evidence.starts_with("example-data.mount"));
    assert!(findings[1].evidence.starts_with("example-sync.service"));
    assert_eq!(
        findings[1].fix.as_ref().unwrap().command.as_deref(),
        Some("journalctl -b --no-pager -u example-sync.service")
    );
}

#[test]
fn a_root_with_room_is_no_finding() {
    assert_eq!(
        findings_of(&RootSpace, &with_space(100 * GIB, 50 * GIB)),
        []
    );
    assert_eq!(
        findings_of(&RootSpace, &with_space(100 * GIB, 15 * GIB)),
        []
    );
}

#[test]
fn less_than_fifteen_percent_free_is_a_warning() {
    for available in [14 * GIB, 5 * GIB] {
        let findings = findings_of(&RootSpace, &with_space(100 * GIB, available));
        assert_eq!(findings.len(), 1, "{available}");
        assert_eq!(findings[0].id, "space.root_low");
        assert_eq!(findings[0].severity, Severity::Warning);
    }
}

#[test]
fn less_than_five_percent_free_is_critical_and_the_evidence_gives_the_numbers() {
    let findings = findings_of(&RootSpace, &with_space(100 * GIB, 4 * GIB));
    assert_eq!(findings[0].id, "space.root_low");
    assert_eq!(findings[0].severity, Severity::Critical);
    assert_eq!(
        findings[0].evidence,
        "4% of the root file system is free: 4.0 GiB of 100.0 GiB"
    );
}

#[test]
fn the_space_check_asks_about_the_root_it_was_given() {
    let host = FakeHost::new().with_reply(
        "df --block-size=1 --output=size,avail /fake-root",
        Output::ok("1B-blocks Avail\n1000 900\n"),
    );
    assert_eq!(findings_of(&RootSpace, &host), []);
}

#[test]
fn a_check_that_cannot_run_is_a_warning_of_its_own() {
    let host = FakeHost::new()
        .with_reply("systemctl", Output::failed(1, "no bus\n"))
        .with_reply("df ", Output::ok("nonsense\n"));
    let system = paths();
    let mut handle = host.clone();
    let mut context = Context::new(&mut handle, &system);
    let checks: Vec<Box<dyn Check>> = vec![Box::new(Units), Box::new(RootSpace)];
    let report = run(&checks, &mut context, false);

    assert_eq!(report.findings.len(), 2);
    for finding in &report.findings {
        assert_eq!(finding.id, "doctor.check_failed");
        assert_eq!(finding.severity, Severity::Warning);
    }
    assert!(report.findings[0].evidence.starts_with("units: "));
    assert!(report.findings[0].evidence.contains("no bus"));
    assert!(report.findings[1].evidence.starts_with("space: "));
    assert_eq!(report.worst(), Some(Severity::Warning));
    assert!(report.has_problems());
}

#[test]
fn the_default_checks_on_a_healthy_system_find_nothing_and_change_nothing() {
    let host = with_units("[]");
    host.reply(
        "df ",
        Output::ok(format!("1B-blocks Avail\n{} {}\n", 100 * GIB, 60 * GIB)),
    );
    let system = paths();
    let mut handle = host.clone();
    let mut context = Context::new(&mut handle, &system);
    let report = run(&rachi_doctor::checks::all(), &mut context, true);

    assert_eq!(report.findings, []);
    assert_eq!(report.fixed, []);
    assert_eq!(report.worst(), None);
    assert!(!report.has_problems());
    assert_eq!(host.transcript(), Vec::<String>::new());
}

struct Leftover {
    present: Cell<bool>,
    repairable: bool,
    auto: bool,
}

impl Leftover {
    fn new(repairable: bool, auto: bool) -> Self {
        Self {
            present: Cell::new(true),
            repairable,
            auto,
        }
    }
}

impl Check for Leftover {
    fn id(&self) -> &'static str {
        "example"
    }

    fn run(&self, _context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        if !self.present.get() {
            return Ok(Vec::new());
        }
        Ok(vec![Finding {
            id: "example.leftover",
            severity: Severity::Critical,
            evidence: "a leftover file".to_owned(),
            fix: Some(Fix {
                hint: "Remove it".to_owned(),
                command: None,
                auto: self.auto,
            }),
        }])
    }

    fn fix(&self, _context: &mut Context, _finding: &Finding) -> Result<(), CheckError> {
        if self.repairable {
            self.present.set(false);
            Ok(())
        } else {
            Err(CheckError::new("the file is busy"))
        }
    }
}

fn report_of(check: Leftover, fix: bool) -> rachi_doctor::DoctorReport {
    let system = paths();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system);
    let checks: Vec<Box<dyn Check>> = vec![Box::new(check)];
    run(&checks, &mut context, fix)
}

#[test]
fn without_fix_nothing_is_repaired() {
    let report = report_of(Leftover::new(true, true), false);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.fixed, []);
    assert_eq!(report.summary.critical, 1);
}

#[test]
fn with_fix_an_automatic_repair_is_applied_and_the_finding_moves_to_fixed() {
    let report = report_of(Leftover::new(true, true), true);
    assert_eq!(report.findings, []);
    assert_eq!(report.fixed.len(), 1);
    assert_eq!(report.fixed[0].id, "example.leftover");
    assert!(!report.has_problems());
}

#[test]
fn a_repair_that_is_not_automatic_is_never_applied() {
    let report = report_of(Leftover::new(true, false), true);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.fixed, []);
}

#[test]
fn a_repair_that_fails_leaves_the_finding_and_says_why() {
    let report = report_of(Leftover::new(false, true), true);
    let ids: Vec<&str> = report.findings.iter().map(|finding| finding.id).collect();
    assert_eq!(ids, ["example.leftover", "doctor.fix_failed"]);
    assert_eq!(
        report.findings[1].evidence,
        "example.leftover: the file is busy"
    );
    assert_eq!(report.fixed, []);
}

#[test]
fn findings_are_ordered_by_severity_and_counted() {
    struct Mixed;
    impl Check for Mixed {
        fn id(&self) -> &'static str {
            "mixed"
        }
        fn run(&self, _context: &mut Context) -> Result<Vec<Finding>, CheckError> {
            let finding = |id, severity| Finding {
                id,
                severity,
                evidence: String::new(),
                fix: None,
            };
            Ok(vec![
                finding("mixed.note", Severity::Info),
                finding("mixed.low", Severity::Warning),
                finding("mixed.broken", Severity::Critical),
            ])
        }
    }
    let system = paths();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system);
    let checks: Vec<Box<dyn Check>> = vec![Box::new(Mixed)];
    let report = run(&checks, &mut context, false);
    let ids: Vec<&str> = report.findings.iter().map(|finding| finding.id).collect();
    assert_eq!(ids, ["mixed.broken", "mixed.low", "mixed.note"]);
    assert_eq!(
        (
            report.summary.critical,
            report.summary.warning,
            report.summary.info
        ),
        (1, 1, 1)
    );
    assert_eq!(report.worst(), Some(Severity::Critical));
}

#[test]
fn only_information_is_not_a_problem() {
    struct Note;
    impl Check for Note {
        fn id(&self) -> &'static str {
            "note"
        }
        fn run(&self, _context: &mut Context) -> Result<Vec<Finding>, CheckError> {
            Ok(vec![Finding {
                id: "note.seen",
                severity: Severity::Info,
                evidence: String::new(),
                fix: None,
            }])
        }
    }
    let system = paths();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system);
    let checks: Vec<Box<dyn Check>> = vec![Box::new(Note)];
    assert!(!run(&checks, &mut context, false).has_problems());
}

#[test]
fn a_finding_is_printed_in_the_published_shape() {
    let finding = Finding {
        id: "space.root_low",
        severity: Severity::Warning,
        evidence: "10% free".to_owned(),
        fix: Some(Fix {
            hint: "Free some space".to_owned(),
            command: Some("rachi doctor".to_owned()),
            auto: false,
        }),
    };
    assert_eq!(
        serde_json::to_value(&finding).unwrap(),
        serde_json::json!({
            "id": "space.root_low",
            "severity": "warning",
            "evidence": "10% free",
            "fix": {"hint": "Free some space", "command": "rachi doctor", "auto": false}
        })
    );
}

#[test]
fn finding_schema() {
    insta::assert_json_snapshot!(rachi_agent::output_schema::<Finding>());
}

#[test]
fn doctor_report_schema() {
    insta::assert_json_snapshot!(rachi_doctor::schema());
}
