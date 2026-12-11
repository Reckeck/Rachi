//! The plans of enable and disable, one test for each branch.

mod common;

use common::{host_with, read_both, with_enabled};
use rachi_agent::{AgentError, ExitCode};
use rachi_host::FakeHost;
use rachi_module::enabled::Scope;
use rachi_module::ops::{
    Change, DataFate, DisableOptions, MANAGE_ACTION, Plan, disable, enable, schema,
};

const NONE: &[&str] = &[];

fn enable_in(host: &mut FakeHost, address: &str) -> Result<Plan, AgentError> {
    let (registry, enabled) = read_both(host);
    enable(&registry, &enabled, address)
}

fn disable_in(
    host: &mut FakeHost,
    address: &str,
    options: DisableOptions,
) -> Result<Plan, AgentError> {
    let (registry, enabled) = read_both(host);
    disable(&registry, &enabled, address, options)
}

fn refused(result: Result<Plan, AgentError>, id: &str, code: ExitCode) {
    let error = result.unwrap_err();
    assert_eq!((error.id(), error.code()), (id, code));
}

fn modules(plan: &Plan) -> Vec<&str> {
    plan.steps.iter().map(|step| step.module.as_str()).collect()
}

#[test]
fn the_schema_of_a_plan_is_stable() {
    insta::assert_json_snapshot!(schema());
}

#[test]
fn enabling_a_user_module_is_one_step_without_root() {
    let mut host = host_with(&[("pkg", "box", NONE, NONE)]);
    let plan = enable_in(&mut host, "pkg.box").unwrap();
    assert_eq!(modules(&plan), ["pkg.box"]);
    let step = &plan.steps[0];
    assert_eq!((step.change, step.scope), (Change::Enable, Scope::User));
    assert!(!step.transaction && step.polkit_action.is_none());
    assert!(!plan.needs_system());
}

#[test]
fn enabling_a_system_module_asks_for_a_transaction_and_polkit() {
    let mut host = host_with(&[("wm", "niri", NONE, NONE)]);
    let plan = enable_in(&mut host, "wm.niri").unwrap();
    let step = &plan.steps[0];
    assert_eq!(step.scope, Scope::System);
    assert!(step.transaction);
    assert_eq!(step.polkit_action.as_deref(), Some(MANAGE_ACTION));
    assert!(plan.needs_system());
}

#[test]
fn enabling_lists_the_requirements_first_and_skips_the_enabled() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "base", &["pkg.pacman"], NONE),
            ("pkg", "flatpak", &["pkg.base", "pkg.pacman"], NONE),
        ]),
        &[],
        &[],
    );
    let plan = enable_in(&mut host, "pkg.flatpak").unwrap();
    assert_eq!(modules(&plan), ["pkg.pacman", "pkg.base", "pkg.flatpak"]);
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "flatpak", &["pkg.pacman"], NONE),
        ]),
        &[],
        &["pkg.pacman"],
    );
    assert_eq!(
        modules(&enable_in(&mut host, "pkg.flatpak").unwrap()),
        ["pkg.flatpak"]
    );
}

#[test]
fn a_plan_with_a_system_requirement_of_a_user_module_mixes_the_scopes() {
    let mut host = host_with(&[
        ("wm", "niri", NONE, NONE),
        ("pkg", "box", &["wm.niri"], NONE),
    ]);
    let plan = enable_in(&mut host, "pkg.box").unwrap();
    let scopes: Vec<Scope> = plan.steps.iter().map(|step| step.scope).collect();
    assert_eq!(scopes, [Scope::System, Scope::User]);
    assert!(plan.needs_system());
}

#[test]
fn enabling_what_is_enabled_is_an_empty_plan() {
    let mut host = with_enabled(host_with(&[("pkg", "box", NONE, NONE)]), &[], &["pkg.box"]);
    let plan = enable_in(&mut host, "pkg.box").unwrap();
    assert!(plan.is_empty());
    assert!(!plan.needs_system());
}

#[test]
fn enabling_an_unknown_module_is_refused_with_code_2() {
    let mut host = host_with(&[]);
    refused(
        enable_in(&mut host, "pkg.nothing"),
        "module.not_installed",
        ExitCode::InvalidInput,
    );
}

#[test]
fn enabling_with_a_requirement_that_is_not_installed_names_who_needs_it() {
    let mut host = host_with(&[("pkg", "flatpak", &["pkg.pacman"], NONE)]);
    let error = enable_in(&mut host, "pkg.flatpak").unwrap_err();
    assert_eq!(error.id(), "module.not_installed");
    assert_eq!(error.code(), ExitCode::InvalidInput);
    assert_eq!(error.details()["module"], "pkg.pacman");
    assert_eq!(error.details()["required_by"], "pkg.flatpak");
}

#[test]
fn enabling_a_module_with_findings_is_refused() {
    let mut host = host_with(&[]).with_file(
        common::system().modules_dir().join("pkg/odd.toml"),
        "id = \"odd\"\nkind = \"pkg\"\ncontract = 1\ncaps = [\"pkg.nothing\"]\n",
    );
    let error = enable_in(&mut host, "pkg.odd").unwrap_err();
    assert_eq!(
        (error.id(), error.code()),
        ("module.has_findings", ExitCode::Failure)
    );
    assert_eq!(
        error.details()["findings"][0],
        "module.manifest_unknown_cap"
    );
}

#[test]
fn enabling_with_a_requirement_that_has_findings_is_refused() {
    let mut host = host_with(&[("pkg", "box", &["pkg.odd"], NONE)]).with_file(
        common::system().modules_dir().join("pkg/odd.toml"),
        "id = \"odd\"\nkind = \"pkg\"\ncontract = 1\ncaps = [\"pkg.nothing\"]\n",
    );
    refused(
        enable_in(&mut host, "pkg.box"),
        "module.has_findings",
        ExitCode::Failure,
    );
}

#[test]
fn enabling_a_cycle_is_refused() {
    let mut host = host_with(&[
        ("pkg", "a", &["pkg.b"], NONE),
        ("pkg", "b", &["pkg.a"], NONE),
    ]);
    let error = enable_in(&mut host, "pkg.a").unwrap_err();
    assert_eq!(error.id(), "module.requires_cycle");
    assert_eq!(
        error.details()["cycle"],
        serde_json::json!(["pkg.a", "pkg.b", "pkg.a"])
    );
}

#[test]
fn enabling_a_conflict_is_refused_whichever_side_declares_it() {
    for (first, second) in [("pkg.a", "pkg.b"), ("pkg.b", "pkg.a")] {
        let mut host = with_enabled(
            host_with(&[("pkg", "a", NONE, &["pkg.b"]), ("pkg", "b", NONE, NONE)]),
            &[],
            &[second],
        );
        refused(
            enable_in(&mut host, first),
            "module.conflict",
            ExitCode::Failure,
        );
    }
}

#[test]
fn enabling_refuses_a_requirement_that_conflicts_with_an_enabled_module() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "old", NONE, &["pkg.dep"]),
            ("pkg", "dep", NONE, NONE),
            ("pkg", "new", &["pkg.dep"], NONE),
        ]),
        &[],
        &["pkg.old"],
    );
    let error = enable_in(&mut host, "pkg.new").unwrap_err();
    assert_eq!(error.id(), "module.conflict");
    assert_eq!(error.details()["module"], "pkg.dep");
}

#[test]
fn enabling_refuses_two_modules_of_one_plan_that_conflict() {
    let mut host = host_with(&[
        ("pkg", "left", NONE, &["pkg.right"]),
        ("pkg", "right", NONE, NONE),
        ("pkg", "top", &["pkg.left", "pkg.right"], NONE),
    ]);
    refused(
        enable_in(&mut host, "pkg.top"),
        "module.conflict",
        ExitCode::Failure,
    );
}

#[test]
fn disabling_a_user_module_is_one_step_without_root() {
    let mut host = with_enabled(host_with(&[("pkg", "box", NONE, NONE)]), &[], &["pkg.box"]);
    let plan = disable_in(&mut host, "pkg.box", DisableOptions::default()).unwrap();
    assert_eq!(modules(&plan), ["pkg.box"]);
    assert_eq!(plan.steps[0].change, Change::Disable);
    assert!(!plan.needs_system());
    assert_eq!(plan.data, DataFate::None);
}

#[test]
fn disabling_a_system_module_asks_for_a_transaction_and_polkit() {
    let mut host = with_enabled(
        host_with(&[("wm", "niri", NONE, NONE), ("wm", "hyprland", NONE, NONE)]),
        &["wm.niri", "wm.hyprland"],
        &[],
    );
    let plan = disable_in(&mut host, "wm.hyprland", DisableOptions::default()).unwrap();
    assert!(plan.steps[0].transaction);
    assert_eq!(plan.steps[0].polkit_action.as_deref(), Some(MANAGE_ACTION));
}

#[test]
fn disabling_what_is_not_enabled_is_an_empty_plan_and_an_unknown_one_is_code_2() {
    let mut host = host_with(&[("pkg", "box", NONE, NONE)]);
    assert!(
        disable_in(&mut host, "pkg.box", DisableOptions::default())
            .unwrap()
            .is_empty()
    );
    refused(
        disable_in(&mut host, "pkg.nothing", DisableOptions::default()),
        "module.not_installed",
        ExitCode::InvalidInput,
    );
}

#[test]
fn an_enabled_module_that_is_no_longer_installed_can_still_be_disabled() {
    let mut host = with_enabled(host_with(&[]), &[], &["pkg.gone"]);
    let plan = disable_in(&mut host, "pkg.gone", DisableOptions::default()).unwrap();
    assert_eq!(modules(&plan), ["pkg.gone"]);
}

#[test]
fn disabling_a_module_that_another_enabled_one_requires_is_refused() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "flatpak", &["pkg.pacman"], NONE),
        ]),
        &[],
        &["pkg.pacman", "pkg.flatpak"],
    );
    let error = disable_in(&mut host, "pkg.pacman", DisableOptions::default()).unwrap_err();
    assert_eq!(
        (error.id(), error.code()),
        ("module.required_by", ExitCode::Failure)
    );
    assert_eq!(
        error.details()["required_by"],
        serde_json::json!(["pkg.flatpak"])
    );
    let plan = disable_in(&mut host, "pkg.flatpak", DisableOptions::default()).unwrap();
    assert_eq!(modules(&plan), ["pkg.flatpak"]);
}

#[test]
fn a_requirer_that_is_not_enabled_does_not_hold_a_module() {
    let mut host = with_enabled(
        host_with(&[
            ("pkg", "pacman", NONE, NONE),
            ("pkg", "flatpak", &["pkg.pacman"], NONE),
        ]),
        &[],
        &["pkg.pacman"],
    );
    assert!(disable_in(&mut host, "pkg.pacman", DisableOptions::default()).is_ok());
}

#[test]
fn a_filesystem_module_cannot_be_disabled() {
    let mut host = with_enabled(
        host_with(&[("fs", "btrfs", NONE, NONE)]),
        &["fs.btrfs"],
        &[],
    );
    refused(
        disable_in(&mut host, "fs.btrfs", DisableOptions::default()),
        "module.protected",
        ExitCode::Failure,
    );
}

#[test]
fn the_only_enabled_window_manager_cannot_be_disabled() {
    let mut host = with_enabled(host_with(&[("wm", "niri", NONE, NONE)]), &["wm.niri"], &[]);
    refused(
        disable_in(&mut host, "wm.niri", DisableOptions::default()),
        "module.protected",
        ExitCode::Failure,
    );
}

#[test]
fn data_is_kept_by_default_and_removed_when_asked() {
    let mut host = with_enabled(
        host_with(&[("pkg", "flatpak", NONE, NONE)]),
        &[],
        &["pkg.flatpak"],
    );
    let kept = DisableOptions {
        has_data: true,
        remove_data: false,
    };
    assert_eq!(
        disable_in(&mut host, "pkg.flatpak", kept).unwrap().data,
        DataFate::Kept
    );
    let removed = DisableOptions {
        has_data: true,
        remove_data: true,
    };
    assert_eq!(
        disable_in(&mut host, "pkg.flatpak", removed).unwrap().data,
        DataFate::Removed
    );
    let nothing = DisableOptions {
        has_data: false,
        remove_data: true,
    };
    assert_eq!(
        disable_in(&mut host, "pkg.flatpak", nothing).unwrap().data,
        DataFate::None
    );
}

#[test]
fn a_plan_changes_nothing_on_the_machine() {
    let mut host = with_enabled(host_with(&[("wm", "niri", NONE, NONE)]), &[], &[]);
    enable_in(&mut host, "wm.niri").unwrap();
    assert!(host.transcript().is_empty());
}
