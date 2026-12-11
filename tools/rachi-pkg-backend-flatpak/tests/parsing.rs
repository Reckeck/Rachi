//! The parsers over the recordings of experiment E3.

use rachi_pkg_backend_flatpak::failure::{self, Failure};
use rachi_pkg_backend_flatpak::listing::{self, Kind};
use rachi_pkg_backend_flatpak::progress::step_of;
use rachi_pkg_core::types::{Phase, Progress};

mod common;
use common::{recorded, text};

#[test]
fn list_tells_applications_from_runtimes() {
    let listed = listing::parse_list(&text("list-all")).unwrap();
    insta::assert_debug_snapshot!(listed);
    assert_eq!(listed[0].kind, Kind::Application);
    assert_eq!(listed[1].kind, Kind::Runtime);
}

#[test]
fn an_empty_list_is_no_package() {
    assert_eq!(listing::parse_list("").unwrap(), Vec::new());
}

#[test]
fn a_line_of_another_shape_is_refused() {
    let error = listing::parse_list("only\ttwo\n").unwrap_err();
    assert_eq!(error.id(), "pkg.failed");
    assert_eq!(error.details()["changed"], false);
}

#[test]
fn remotes_offers_and_updates_are_read_by_column() {
    assert_eq!(
        listing::parse_remotes(&text("remotes")).unwrap(),
        ["rachi-test"]
    );
    insta::assert_debug_snapshot!(listing::parse_offered(&text("remote-ls")).unwrap());
    insta::assert_debug_snapshot!(listing::parse_offered(&text("remote-ls-updates")).unwrap());
}

#[test]
fn a_search_without_hits_is_empty() {
    assert_eq!(listing::parse_search(&text("search")).unwrap(), Vec::new());
    let found = listing::parse_search("org.a.B\tstable\tflathub,other\n").unwrap();
    assert_eq!(found[0].remote.as_deref(), Some("flathub"));
}

#[test]
fn the_installed_size_is_read_in_bytes() {
    assert_eq!(listing::parse_size(&text("info")), Some(1500));
    assert_eq!(
        listing::parse_size("Installed Size: 12.5 MB\n"),
        Some(12_500_000)
    );
    assert_eq!(listing::parse_size("no size here"), None);
}

#[test]
fn every_recorded_failure_is_told_apart() {
    let kind = |name: &str| failure::kind_of(&recorded(name, 1));
    assert_eq!(
        kind("install-unknown"),
        Failure::NotFound("org.rachi.test.Nothing".to_owned())
    );
    assert_eq!(
        kind("uninstall-again"),
        Failure::NotInstalled("org.rachi.test.Hello".to_owned())
    );
    assert_eq!(kind("install-runtime-missing"), Failure::RuntimeMissing);
    assert_eq!(kind("info-unknown"), Failure::Other);
}

#[test]
fn the_last_lines_leave_out_the_noise_of_bwrap() {
    let noisy = recorded("install", 1);
    assert_eq!(
        failure::last_lines(&noisy),
        "Installing runtime/org.rachi.test.Platform/x86_64/1\nInstalling app/org.rachi.test.Hello/x86_64/1"
    );
    assert_eq!(
        failure::last_lines(&recorded("install-runtime-missing", 1)),
        "error: The application org.rachi.test.Lonely/x86_64/1 requires the runtime org.rachi.test.Missing/x86_64/1 which was not found"
    );
}

#[test]
fn one_step_per_line_of_a_change() {
    let steps = |name: &str| -> Vec<Progress> { text(name).lines().filter_map(step_of).collect() };
    insta::assert_debug_snapshot!("install_steps", steps("install"));
    assert_eq!(
        steps("update"),
        [Progress::of(Phase::Install).package("org.rachi.test.Hello")]
    );
    assert_eq!(
        steps("uninstall-unused"),
        [Progress::of(Phase::Remove).package("org.rachi.test.Platform")]
    );
    assert_eq!(steps("update-nothing"), Vec::new());
}
