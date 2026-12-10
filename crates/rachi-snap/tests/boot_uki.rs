//! The switch of a unified kernel image makes the calls a rollback has
//! always made: its transcript is cut out of the rollback's own.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use rachi_host::{FakeHost, FakeTree, Output};
use rachi_snap::btrfs::boot::{BootSwitch, Build, SwitchState, UkiSwitch};

const ROLLBACK: &str =
    include_str!("snapshots/rollback__a_clean_rollback_makes_its_changes_in_this_order.snap");
const ROOT: &str = "/sysroot";
const IMAGE: &str = "/efi/EFI/Linux/rachios.efi";
const SIDE_IMAGE: &str = "/efi/EFI/Linux/rachios.efi.rollback-6b1a38bb";

fn in_root(inside: &str) -> PathBuf {
    Path::new(ROOT).join(inside.trim_start_matches('/'))
}

fn builder(tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
    let ["chroot", _, "mkinitcpio", "-k", _, "-U", target] = argv else {
        return None;
    };
    tree.put_file(in_root(target), "new image", 0o700);
    Some(Output::ok(""))
}

fn machine() -> RefCell<FakeHost> {
    let host = FakeHost::new()
        .with_file(in_root(IMAGE), "old image")
        .with_dir(in_root("run/rachi"));
    host.handle(Box::new(|tree, argv, _| builder(tree, argv)));
    RefCell::new(host)
}

fn build() -> Build {
    Build {
        copy: in_root("run/rachi/top-level/@.next"),
        chroot: in_root("run/rachi/next-root"),
        boot_mount: in_root("efi"),
        boot_inside: "/efi".to_owned(),
        kernel: "/boot/vmlinuz-linux".to_owned(),
    }
}

fn switch(host: &RefCell<FakeHost>) -> UkiSwitch<'_, FakeHost> {
    UkiSwitch::new(host, Path::new(ROOT), IMAGE, SIDE_IMAGE)
}

fn assert_part_of_the_rollback(calls: &[String], first: &str, last: &str) {
    assert!(
        calls.first().is_some_and(|line| line.starts_with(first)),
        "{calls:?}"
    );
    assert!(
        calls.last().is_some_and(|line| line.starts_with(last)),
        "{calls:?}"
    );
    let fragment = format!("\n{}\n", calls.join("\n"));
    assert!(
        ROLLBACK.contains(&fragment),
        "not in the rollback:{fragment}"
    );
}

#[test]
fn the_calls_of_the_switch_are_the_ones_the_rollback_makes() {
    let host = machine();
    let uki = switch(&host);
    assert_eq!(uki.state().unwrap(), SwitchState::Settled);

    uki.prepare(&build()).unwrap();
    let prepared = host.borrow().transcript();
    assert_eq!(prepared.len(), 15);
    assert_part_of_the_rollback(&prepared, "mkdir:", "sync:");
    assert_eq!(uki.state().unwrap(), SwitchState::Prepared);
    assert_eq!(host.borrow().file(in_root(IMAGE)).unwrap(), b"old image");

    uki.commit().unwrap();
    uki.finish().unwrap();
    let committed = host.borrow().transcript()[prepared.len()..].to_vec();
    assert_eq!(committed.len(), 2);
    assert_part_of_the_rollback(&committed, "rename:", "sync:");
    assert_eq!(uki.state().unwrap(), SwitchState::Settled);
    assert_eq!(host.borrow().file(in_root(IMAGE)).unwrap(), b"new image");

    uki.commit().unwrap();
    uki.finish().unwrap();
    assert_eq!(host.borrow().transcript().len(), prepared.len() + 2);
}

#[test]
fn discarding_removes_the_side_image_and_only_it() {
    let host = machine();
    let uki = switch(&host);
    uki.prepare(&build()).unwrap();
    let from = host.borrow().transcript().len();
    uki.discard().unwrap();
    assert_eq!(
        host.borrow().transcript()[from..],
        [
            format!("remove: {ROOT}{SIDE_IMAGE}"),
            format!("sync: {ROOT}/efi/EFI/Linux")
        ]
    );
    assert_eq!(host.borrow().file(in_root(IMAGE)).unwrap(), b"old image");
    uki.discard().unwrap();
    assert_eq!(host.borrow().transcript().len(), from + 2);
}

#[test]
fn an_image_the_builder_did_not_write_stops_the_switch() {
    let host = RefCell::new(FakeHost::new().with_dir(in_root("run/rachi")));
    let error = switch(&host).prepare(&build()).unwrap_err();
    assert_eq!(error.id(), "internal.error");
    assert!(
        !host
            .borrow()
            .transcript()
            .iter()
            .any(|line| line.starts_with("rename:"))
    );
}
