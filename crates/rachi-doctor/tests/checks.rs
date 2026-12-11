//! The checks of M4 against a model of a system, and the runner around them.

use std::cell::Cell;
use std::path::PathBuf;

use rachi_doctor::checks::{
    Journal, RootRollback, RootSpace, SnapshotConfig, SnapshotSpace, StrayImage, SystemFlags,
    Transaction, Units,
};
use rachi_doctor::{Check, CheckError, Context, Finding, Fix, Severity, run};
use rachi_host::{FakeHost, Output};
use rachi_paths::SystemPaths;
use rachi_snap::caps::CapSet;
use rachi_snap::{
    Change, ConfigId, MemSnapshotFs, Meta, MountPoint, RollbackOutcome, Settled, SnapKind,
    Snapshot, SnapshotFs, SnapshotId, Usage,
};
use rachi_tx::{NoChecks, Transactions, Who};

const GIB: u64 = 1 << 30;

fn paths() -> SystemPaths {
    SystemPaths::new(PathBuf::from("/fake-root"))
}

fn findings_of(check: &dyn Check, host: &FakeHost) -> Vec<Finding> {
    let system = paths();
    let fs = MemSnapshotFs::new();
    let mut host = host.clone();
    let mut context = Context::new(&mut host, &system, &fs);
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
    let fs = MemSnapshotFs::new();
    let mut handle = host.clone();
    let mut context = Context::new(&mut handle, &system, &fs);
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
    let host = healthy_host();
    let system = paths();
    let fs = MemSnapshotFs::new();
    let mut handle = host.clone();
    let mut context = Context::new(&mut handle, &system, &fs);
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
    let fs = MemSnapshotFs::new();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system, &fs);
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
    let fs = MemSnapshotFs::new();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system, &fs);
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
    let fs = MemSnapshotFs::new();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system, &fs);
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

struct Stubborn;

impl Check for Stubborn {
    fn id(&self) -> &'static str {
        "stubborn"
    }

    fn run(&self, _context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        Ok(vec![Finding {
            id: "example.stubborn",
            severity: Severity::Warning,
            evidence: "still here".to_owned(),
            fix: Some(Fix {
                hint: "Try again".to_owned(),
                command: None,
                auto: true,
            }),
        }])
    }

    fn fix(&self, _context: &mut Context, _finding: &Finding) -> Result<(), CheckError> {
        Ok(())
    }
}

#[test]
fn a_finding_that_is_still_there_after_its_repair_is_not_listed_as_fixed() {
    let system = paths();
    let fs = MemSnapshotFs::new();
    let mut host = FakeHost::new();
    let mut context = Context::new(&mut host, &system, &fs);
    let checks: Vec<Box<dyn Check>> = vec![Box::new(Stubborn)];
    let report = run(&checks, &mut context, true);

    assert_eq!(report.fixed, []);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].id, "example.stubborn");
    assert!(report.has_problems());
}

fn healthy_host() -> FakeHost {
    let host = with_units("[]");
    host.reply(
        "df ",
        Output::ok(format!("1B-blocks Avail\n{} {}\n", 100 * GIB, 60 * GIB)),
    );
    host.reply("journalctl", Output::ok(""));
    host
}

struct System {
    fs: MemSnapshotFs,
    host: FakeHost,
    paths: SystemPaths,
}

impl System {
    fn new() -> Self {
        Self {
            fs: MemSnapshotFs::new(),
            host: healthy_host(),
            paths: paths(),
        }
    }

    fn tx(&self) -> Transactions<'_, FakeHost> {
        Transactions::new(&self.fs, self.host.clone(), &self.paths)
    }

    fn look(&self, check: &dyn Check) -> Vec<Finding> {
        let mut host = self.host.clone();
        let mut context = Context::new(&mut host, &self.paths, &self.fs);
        check.run(&mut context).expect("the check ran")
    }

    fn doctor(&self, fix: bool) -> rachi_doctor::DoctorReport {
        let mut host = self.host.clone();
        let mut context = Context::new(&mut host, &self.paths, &self.fs);
        run(&rachi_doctor::checks::all(), &mut context, fix)
    }

    fn changes(&self) -> (Vec<String>, Vec<String>) {
        (self.host.transcript(), self.fs.transcript())
    }
}

fn only(findings: Vec<Finding>) -> Finding {
    assert_eq!(findings.len(), 1, "{findings:?}");
    findings.into_iter().next().unwrap()
}

#[test]
fn an_open_transaction_of_this_boot_is_no_finding() {
    let system = System::new();
    system.tx().begin(Who::User, "", false).unwrap();
    assert_eq!(system.look(&Transaction), []);
}

#[test]
fn a_transaction_left_open_by_another_boot_is_critical_and_not_repaired_for_the_user() {
    let system = System::new();
    let opened = system.tx().begin(Who::Agent, "", false).unwrap();
    system.host.set_boot_id("boot-0002");
    let before = system.changes();

    let report = system.doctor(true);
    let finding = only(report.findings);
    assert_eq!(finding.id, "tx.open_stale");
    assert_eq!(finding.severity, Severity::Critical);
    assert!(finding.evidence.contains(opened.id.as_str()));
    assert!(finding.evidence.contains("agent"));
    assert!(!finding.fix.unwrap().auto);
    assert_eq!(report.fixed, []);
    assert_eq!(system.changes(), before);
}

#[test]
fn a_commit_that_was_decided_and_interrupted_is_a_warning_that_fix_completes() {
    let system = System::new();
    let opened = system.tx().begin(Who::User, "", false).unwrap();
    system.host.fail_on("remove:");
    system.tx().commit(&NoChecks).unwrap_err();
    system.host.set_boot_id("boot-0002");

    let finding = only(system.look(&Transaction));
    assert_eq!(finding.id, "tx.commit_unfinished");
    assert_eq!(finding.severity, Severity::Warning);
    assert!(finding.evidence.contains(opened.id.as_str()));
    assert!(finding.fix.as_ref().unwrap().auto);
    assert!(system.host.file(system.paths.tx_state_file()).is_some());

    let report = system.doctor(true);
    assert_eq!(report.findings, []);
    assert_eq!(report.fixed, [finding]);
    assert_eq!(system.host.file(system.paths.tx_state_file()), None);
}

#[test]
fn a_repair_needs_root_and_says_so_instead_of_claiming_success() {
    let system = System::new();
    system.tx().begin(Who::User, "", false).unwrap();
    system.host.fail_on("remove:");
    system.tx().commit(&NoChecks).unwrap_err();
    system.host.set_effective_uid(1000);

    let report = system.doctor(true);
    let ids: Vec<&str> = report.findings.iter().map(|finding| finding.id).collect();
    assert_eq!(ids, ["tx.commit_unfinished", "doctor.fix_failed"]);
    assert_eq!(report.fixed, []);
    assert!(system.host.file(system.paths.tx_state_file()).is_some());
}

#[test]
fn a_pre_snapshot_of_a_transaction_that_is_neither_open_nor_committed_is_an_orphan() {
    let system = System::new();
    system.host.fail_on("write:");
    system.tx().begin(Who::User, "", false).unwrap_err();
    system.tx().begin(Who::User, "", false).unwrap();
    system.tx().commit(&NoChecks).unwrap();
    system.tx().begin(Who::User, "", false).unwrap();

    let finding = only(system.look(&Transaction));
    assert_eq!(finding.id, "tx.orphan_snapshot");
    assert_eq!(finding.severity, Severity::Info);
    assert!(finding.evidence.starts_with("snapshot root/1 "));
    assert!(!finding.fix.unwrap().auto);
}

#[test]
fn the_snapshot_the_root_was_rolled_back_to_is_not_an_orphan() {
    let system = System::new();
    system.host.fail_on("write:");
    system.tx().begin(Who::User, "", false).unwrap_err();
    system.host.tree_mut(|tree| {
        tree.put_file(
            system.paths.rollback_record(),
            r#"{"snapshot": 1, "backup": "@backup-20261210T043229Z-0001"}"#,
            0o644,
        );
    });
    assert_eq!(system.look(&Transaction), []);

    let finding = only(system.look(&RootRollback));
    assert_eq!(finding.id, "rollback.done");
    assert_eq!(finding.severity, Severity::Info);
    assert_eq!(
        finding.evidence,
        "the root was rolled back to snapshot 1; the root it replaced is kept as @backup-20261210T043229Z-0001"
    );
    assert_eq!(finding.fix, None);
    assert!(!system.doctor(false).has_problems());
}

#[test]
fn before_the_reboot_the_snapshot_just_rolled_back_to_is_not_an_orphan() {
    let system = System::new();
    system.host.fail_on("write:");
    system.tx().begin(Who::User, "", false).unwrap_err();
    system.tx().begin(Who::User, "", false).unwrap();
    system.tx().rollback(None).unwrap();
    let orphans: Vec<String> = system
        .look(&Transaction)
        .into_iter()
        .map(|finding| finding.evidence[..16].to_owned())
        .collect();
    assert_eq!(orphans, ["snapshot root/1 ", "snapshot root/2 "]);

    system.host.tree_mut(|tree| {
        tree.put_file(
            system.paths.reboot_flag(),
            r#"{"schema":1,"id":"6b1ae3ba","snapshot":"root/2","previous":null}"#,
            0o644,
        );
    });
    let finding = only(system.look(&Transaction));
    assert!(
        finding.evidence.starts_with("snapshot root/1 "),
        "the record of the rollback that waits lies in the root the next start runs; \
         the flag holds its copy: {finding:?}"
    );

    system
        .host
        .tree_mut(|tree| tree.put_file(system.paths.reboot_flag(), "", 0o644));
    assert_eq!(
        system.look(&Transaction).len(),
        2,
        "an empty flag names nothing"
    );
}

#[test]
fn on_btrfs_a_rollback_leaves_no_orphan_before_the_reboot_nor_after_it() {
    let machine = rachi_snap::btrfs::model::Machine::installed();
    let fs = machine.btrfs();
    let look = || {
        let mut host = machine.host();
        let mut context = Context::new(&mut host, machine.paths(), &fs);
        Transaction.run(&mut context).expect("the check ran")
    };
    let tx = Transactions::new(&fs, machine.host(), machine.paths());
    tx.begin(Who::Agent, "", false).unwrap();
    tx.rollback(None).unwrap();
    assert!(machine.host().tree().exists(&machine.paths().reboot_flag()));
    assert_eq!(look(), [], "the old root still runs");
    machine.reboot().unwrap();
    assert_eq!(look(), [], "the new root runs");
}

#[test]
fn an_interrupted_rollback_is_critical_and_fix_settles_it() {
    let system = System::new();
    system.fs.interrupt_rollback();
    let finding = only(system.look(&RootRollback));
    assert_eq!(finding.id, "rollback.interrupted");
    assert_eq!(finding.severity, Severity::Critical);
    assert!(finding.fix.as_ref().unwrap().auto);
    assert!(system.fs.transcript().is_empty());

    let report = system.doctor(true);
    assert_eq!(report.findings, []);
    assert_eq!(report.fixed, [finding]);
    assert_eq!(system.fs.transcript(), ["settle"]);
}

#[test]
fn the_flags_that_refuse_changes_are_warnings() {
    let system = System::new();
    assert_eq!(system.look(&SystemFlags), []);
    system
        .host
        .tree_mut(|tree| tree.put_file(system.paths.reboot_flag(), "", 0o644));
    let finding = only(system.look(&SystemFlags));
    assert_eq!(finding.id, "system.reboot_pending");
    assert_eq!(finding.severity, Severity::Warning);

    system.host.tree_mut(|tree| {
        tree.remove(&system.paths.reboot_flag());
        tree.put_file(system.paths.snapboot_flag(), "", 0o644);
    });
    let finding = only(system.look(&SystemFlags));
    assert_eq!(finding.id, "system.snapshot_boot");
    assert_eq!(finding.severity, Severity::Warning);
}

/// A snapshot store that has what a test gives it and nothing else.
struct Bare {
    caps: CapSet,
    configs: Vec<ConfigId>,
    usage: Usage,
}

impl Bare {
    fn new(configs: Vec<ConfigId>, used: u64, limit: Option<u64>) -> Self {
        Self {
            caps: CapSet::of(&[]),
            configs,
            usage: Usage {
                used,
                free: 0,
                limit,
            },
        }
    }
}

impl SnapshotFs for Bare {
    fn module(&self) -> &'static str {
        "fs.bare"
    }

    fn caps(&self) -> &CapSet {
        &self.caps
    }

    fn configs(&self) -> rachi_snap::Result<Vec<ConfigId>> {
        Ok(self.configs.clone())
    }

    fn create(&self, _: &ConfigId, _: SnapKind, _: &Meta) -> rachi_snap::Result<SnapshotId> {
        unreachable!("a check takes no snapshot")
    }

    fn list(&self, _: &ConfigId) -> rachi_snap::Result<Vec<Snapshot>> {
        Ok(Vec::new())
    }

    fn diff(&self, _: &SnapshotId, _: &SnapshotId) -> rachi_snap::Result<Vec<Change>> {
        Ok(Vec::new())
    }

    fn delete(&self, _: &SnapshotId) -> rachi_snap::Result<()> {
        unreachable!("a check deletes no snapshot")
    }

    fn mount_ro(&self, _: &SnapshotId) -> rachi_snap::Result<MountPoint> {
        unreachable!("a check mounts no snapshot")
    }

    fn rollback(&self, _: &SnapshotId) -> rachi_snap::Result<RollbackOutcome> {
        unreachable!("a check rolls nothing back")
    }

    fn restore_files(&self, _: &SnapshotId, _: &[PathBuf]) -> rachi_snap::Result<()> {
        unreachable!("a check restores no file")
    }

    fn usage(&self, _: &ConfigId) -> rachi_snap::Result<Usage> {
        Ok(self.usage)
    }

    fn descent(&self, _: &ConfigId) -> rachi_snap::Result<rachi_snap::Descent> {
        Ok(rachi_snap::Descent::default())
    }

    fn settle(&self) -> rachi_snap::Result<Settled> {
        Ok(Settled::Nothing)
    }
}

fn look_at(fs: &dyn SnapshotFs, check: &dyn Check) -> Vec<Finding> {
    let system = paths();
    let mut host = healthy_host();
    let mut context = Context::new(&mut host, &system, fs);
    check.run(&mut context).expect("the check ran")
}

#[test]
fn a_root_that_cannot_be_snapshotted_is_critical() {
    let fs = Bare::new(vec![ConfigId::home()], 0, None);
    let finding = only(look_at(&fs, &SnapshotConfig));
    assert_eq!(finding.id, "snapshots.no_config");
    assert_eq!(finding.severity, Severity::Critical);
    assert!(finding.evidence.contains("fs.bare"));
    assert_eq!(look_at(&fs, &SnapshotSpace), []);
    assert_eq!(look_at(&MemSnapshotFs::new(), &SnapshotConfig), []);
}

#[test]
fn snapshots_that_fill_their_limit_are_a_warning_and_no_limit_is_no_finding() {
    let root = || vec![ConfigId::root()];
    assert_eq!(
        look_at(
            &Bare::new(root(), 89 * GIB, Some(100 * GIB)),
            &SnapshotSpace
        ),
        []
    );
    assert_eq!(
        look_at(&Bare::new(root(), 500 * GIB, None), &SnapshotSpace),
        []
    );
    let finding = only(look_at(
        &Bare::new(root(), 90 * GIB, Some(100 * GIB)),
        &SnapshotSpace,
    ));
    assert_eq!(finding.id, "snapshots.space_low");
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(
        finding.evidence,
        "the snapshots of `root` take 90.0 GiB of the 100.0 GiB they may take"
    );
}

#[test]
fn errors_in_the_journal_of_this_boot_are_one_warning_that_names_their_sources() {
    let journal = concat!(
        r#"{"PRIORITY":"3","_SYSTEMD_UNIT":"example.service","MESSAGE":"first"}"#,
        "\n",
        r#"{"PRIORITY":"3","SYSLOG_IDENTIFIER":"kernel","MESSAGE":"second"}"#,
        "\n",
        r#"{"PRIORITY":"2","_SYSTEMD_UNIT":"example.service","MESSAGE":[1,2,3]}"#,
        "\n",
    );
    let system = System::new();
    system.host.reply(
        "journalctl --boot --priority=err --quiet --no-pager --output=json",
        Output::ok(journal),
    );
    let finding = only(system.look(&Journal));
    assert_eq!(finding.id, "journal.errors");
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(
        finding.evidence,
        "3 error messages in the journal since boot: example.service (2), kernel (1)"
    );
    assert!(!finding.fix.unwrap().auto);

    system.host.reply("journalctl", Output::ok(""));
    assert_eq!(system.look(&Journal), []);
}

#[test]
fn a_kernel_message_known_to_be_harmless_is_told_apart_and_only_when_the_kernel_logged_it() {
    const TEXT: &str = "virt/tdx: TDX not supported by the host platform";
    let entry = |transport: &str, message: &str| {
        format!(
            r#"{{"PRIORITY":"3","_TRANSPORT":"{transport}","SYSLOG_IDENTIFIER":"kernel","MESSAGE":"{message}"}}"#
        )
    };
    let system = System::new();
    let look = |lines: &[String]| {
        system
            .host
            .reply("journalctl", Output::ok(lines.join("\n")));
        system.look(&Journal)
    };

    let alone = only(look(&[entry("kernel", TEXT), entry("kernel", TEXT)]));
    assert_eq!(alone.id, "journal.harmless");
    assert_eq!(alone.severity, Severity::Info);
    assert!(alone.evidence.contains(TEXT), "{}", alone.evidence);
    assert_eq!(alone.fix, None);

    let beside = look(&[entry("kernel", TEXT), entry("kernel", "a disk is lost")]);
    let ids: Vec<&str> = beside.iter().map(|finding| finding.id).collect();
    assert_eq!(ids, ["journal.harmless", "journal.errors"]);
    assert_eq!(
        beside[1].evidence,
        "1 error messages in the journal since boot: kernel (1)"
    );

    for other in [
        entry("syslog", TEXT),
        entry("kernel", &format!("{TEXT}, and more")),
    ] {
        assert_eq!(only(look(&[other])).id, "journal.errors");
    }
}

struct OnBtrfs {
    machine: rachi_snap::btrfs::model::Machine,
    fs: rachi_snap::btrfs::Btrfs<FakeHost>,
}

impl OnBtrfs {
    fn with_a_stray_image() -> (Self, PathBuf) {
        let machine = rachi_snap::btrfs::model::Machine::installed();
        let stray = machine
            .image()
            .with_file_name("rachios.efi.rollback-6b1aed43");
        machine
            .host()
            .tree_mut(|tree| tree.put_file(&stray, "built too late", 0o700));
        let fs = machine.btrfs();
        (Self { machine, fs }, stray)
    }

    fn doctor(&self, fix: bool) -> rachi_doctor::DoctorReport {
        let mut host = self.machine.host();
        let mut context = Context::new(&mut host, self.machine.paths(), &self.fs);
        let checks: Vec<Box<dyn Check>> = vec![Box::new(StrayImage)];
        run(&checks, &mut context, fix)
    }
}

#[test]
fn a_side_image_no_rollback_owns_is_a_warning_that_fix_removes() {
    let (system, stray) = OnBtrfs::with_a_stray_image();
    let report = system.doctor(false);
    let finding = only(report.findings.clone());
    assert_eq!(finding.id, "rollback.stray_image");
    assert_eq!(finding.severity, Severity::Warning);
    assert!(finding.evidence.contains("rachios.efi.rollback-6b1aed43"));
    assert!(finding.fix.as_ref().unwrap().auto);
    assert!(system.machine.host().tree().exists(&stray));

    let report = system.doctor(true);
    assert_eq!(report.findings, []);
    assert_eq!(report.fixed, [finding]);
    assert_eq!(system.machine.images(), ["rachios.efi"]);
}

#[test]
fn the_stray_image_stays_while_another_rachi_changes_the_system_and_for_a_normal_user() {
    use rachi_host::Host;
    let (system, stray) = OnBtrfs::with_a_stray_image();
    let held = system
        .machine
        .host()
        .lock(&system.machine.paths().lock_file())
        .unwrap()
        .expect("nobody holds the lock yet");
    let report = system.doctor(true);
    assert_eq!(report.fixed, []);
    let ids: Vec<&str> = report.findings.iter().map(|finding| finding.id).collect();
    assert_eq!(ids, ["rollback.stray_image", "doctor.fix_failed"]);
    assert!(report.findings[1].evidence.contains("another rachi"));
    assert!(system.machine.host().tree().exists(&stray));
    drop(held);

    system.machine.set_normal_user(true);
    let report = system.doctor(true);
    assert_eq!(report.fixed, []);
    assert!(system.machine.host().tree().exists(&stray));
}

#[test]
fn a_healthy_boot_partition_has_no_stray_image() {
    let machine = rachi_snap::btrfs::model::Machine::installed();
    let fs = machine.btrfs();
    let mut host = machine.host();
    let mut context = Context::new(&mut host, machine.paths(), &fs);
    assert_eq!(StrayImage.run(&mut context).unwrap(), []);
    assert_eq!(System::new().look(&StrayImage), []);
}

#[test]
fn modules_a_rollback_carried_over_are_told_once_spare_and_fix_removes_them() {
    use rachi_snap::btrfs::model::Machine;
    const CARRIED: &str = "usr/lib/modules/7.3.8-arch1-1";
    let machine = Machine::installed();
    let fs = machine.btrfs();
    let before = fs
        .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
        .unwrap();
    machine.update_kernel("7.3.8-arch1-1");
    fs.rollback(&before).unwrap();
    let doctor = |fix: bool| {
        let mut host = machine.host();
        let mut context = Context::new(&mut host, machine.paths(), &fs);
        let checks: Vec<Box<dyn Check>> = vec![Box::new(RootRollback)];
        run(&checks, &mut context, fix)
    };
    let ids = |report: &rachi_doctor::DoctorReport| -> Vec<&'static str> {
        report.findings.iter().map(|finding| finding.id).collect()
    };
    let carried = machine.paths().root().join(CARRIED);
    assert_eq!(
        ids(&doctor(false)),
        Vec::<&str>::new(),
        "before the first start of the new root the modules may be needed"
    );

    machine.reboot().unwrap();
    let report = doctor(false);
    assert_eq!(ids(&report), ["rollback.spare_modules", "rollback.done"]);
    let finding = report.findings[0].clone();
    assert_eq!(finding.severity, Severity::Info);
    assert!(finding.evidence.contains(CARRIED), "{}", finding.evidence);
    assert!(finding.fix.as_ref().unwrap().auto);
    assert!(machine.host().tree().exists(&carried));

    let report = doctor(true);
    assert_eq!(report.fixed, [finding]);
    assert_eq!(ids(&report), ["rollback.done"]);
    assert!(!machine.host().tree().exists(&carried));
}
