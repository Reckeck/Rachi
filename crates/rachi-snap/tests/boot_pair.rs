//! The switch of a kernel and initramfs pair on the model of a machine: the
//! order of its changing calls, and a cut before every one of them.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use rachi_boot::{BootLayout, BootScheme, limine};
use rachi_host::{FakeHost, FakeTree, Output};
use rachi_snap::btrfs::boot::{BootSwitch, Build, PairSwitch, SwitchState};

const ROOT: &str = "/sysroot";
const ID: &str = "6b1a38bb";
const OLD_KERNEL: &str = "7.3.7-arch1-1";
const NEW_KERNEL: &str = "7.3.8-arch1-1";
const COMMAND_LINE: &str = "root=/dev/mapper/rachi-root rootflags=subvol=@ rw";
const COPY: &str = "/sysroot/run/rachi/top-level/@.next";
const CHECKSUM_DIGITS: usize = 128;

fn root() -> PathBuf {
    PathBuf::from(ROOT)
}

fn boot() -> PathBuf {
    root().join("boot")
}

fn checksum(content: &[u8]) -> String {
    let folded = content.iter().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{folded:016x}").repeat(CHECKSUM_DIGITS / 16)
}

fn kernel_of(version: &str) -> Vec<u8> {
    format!("kernel {version}").into_bytes()
}

fn initramfs_of(version: &str) -> Vec<u8> {
    format!("initramfs for {version}").into_bytes()
}

fn installed_config() -> String {
    let layout = BootLayout::of(BootScheme::Bios);
    limine::render(&limine::Config {
        timeout: 3,
        serial: false,
        entries: vec![limine::Entry {
            name: "RachiOS".to_owned(),
            boot: layout.entry(COMMAND_LINE),
        }],
    })
}

/// What the tools of the machine do: the initramfs builder writes the file
/// it is told to inside the directory it is confined to, the checksum tool
/// prints the checksum of a file.
fn tools(tree: &mut FakeTree, argv: &[&str]) -> Option<Output> {
    match argv {
        [
            "chroot",
            confined,
            "mkinitcpio",
            "-k",
            version,
            "-g",
            target,
        ] => {
            let kernel = Path::new(COPY)
                .join("usr/lib/modules")
                .join(version)
                .join("vmlinuz");
            if !tree.exists(&kernel) || !tree.is_dir(Path::new(confined)) {
                return Some(Output::failed(1, "no such kernel"));
            }
            let written = root().join(target.trim_start_matches('/'));
            tree.put_file(written, initramfs_of(version), 0o600);
            Some(Output::ok(""))
        }
        ["b2sum", "--", file] => {
            let content = tree.file(Path::new(file))?;
            Some(Output::ok(format!("{}  {file}\n", checksum(content))))
        }
        _ => None,
    }
}

/// A machine installed for BIOS that runs the old kernel, and a copy of a
/// snapshot that holds the new one.
fn machine() -> FakeHost {
    let host = FakeHost::new()
        .with_file(boot().join("vmlinuz-linux"), kernel_of(OLD_KERNEL))
        .with_file(boot().join("initramfs-linux.img"), initramfs_of(OLD_KERNEL))
        .with_file(boot().join("limine/limine.conf"), installed_config())
        .with_file(boot().join("limine.conf"), installed_config())
        .with_file(
            Path::new(COPY)
                .join("usr/lib/modules")
                .join(NEW_KERNEL)
                .join("vmlinuz"),
            kernel_of(NEW_KERNEL),
        )
        .with_dir(root().join("run/rachi"));
    host.handle(Box::new(|tree, argv, _| tools(tree, argv)));
    host
}

fn build() -> Build {
    Build {
        copy: PathBuf::from(COPY),
        chroot: root().join("run/rachi/next-root"),
        boot_mount: boot(),
        boot_inside: "/boot".to_owned(),
        kernel: NEW_KERNEL.to_owned(),
    }
}

fn switch(host: &RefCell<FakeHost>) -> PairSwitch<'_, FakeHost> {
    PairSwitch::new(host, &root(), ID)
}

/// The pair the boot loader would start: the one its configuration names,
/// or the one the spare configuration names when the first is not there.
/// Panics when a named file is missing or is not the file the checksum in
/// the configuration was taken of.
fn started_pair(tree: &FakeTree, context: &str) -> (Vec<u8>, Vec<u8>) {
    let text = tree
        .file(&boot().join("limine/limine.conf"))
        .or_else(|| tree.file(&boot().join("limine.conf")))
        .unwrap_or_else(|| panic!("{context}: no configuration is left"));
    let config = limine::parse(&String::from_utf8_lossy(text))
        .unwrap_or_else(|error| panic!("{context}: {error}"));
    let [entry] = &config.entries[..] else {
        panic!("{context}: {} entries", config.entries.len())
    };
    let limine::EntryBoot::Linux {
        kernel,
        initramfs,
        cmdline,
    } = &entry.boot
    else {
        panic!("{context}: the entry starts no kernel")
    };
    assert_eq!(cmdline, COMMAND_LINE, "{context}");
    let content_of = |file: &limine::FileRef| {
        let below = file
            .path
            .strip_prefix("boot():/")
            .unwrap_or_else(|| panic!("{context}: {} is not on the boot partition", file.path));
        let content = tree
            .file(&boot().join(below))
            .unwrap_or_else(|| panic!("{context}: {} is named and is not there", file.path));
        if let Some(expected) = &file.blake2b {
            assert_eq!(expected, &checksum(content), "{context}: {}", file.path);
        }
        content.to_vec()
    };
    (content_of(kernel), content_of(initramfs))
}

fn side_files(tree: &FakeTree) -> Vec<String> {
    let mut found: Vec<String> = tree
        .paths()
        .filter(|known| known.starts_with(boot()) && tree.file(known).is_some())
        .filter_map(|known| known.to_str())
        .filter(|known| known.contains(".rollback-"))
        .map(str::to_owned)
        .collect();
    found.sort();
    found
}

fn assert_settled_on(host: &FakeHost, version: &str, context: &str) {
    let tree = host.tree();
    assert_eq!(
        started_pair(&tree, context),
        (kernel_of(version), initramfs_of(version)),
        "{context}"
    );
    assert_eq!(side_files(&tree), Vec::<String>::new(), "{context}");
    let main = tree.file(&boot().join("limine/limine.conf"));
    assert_eq!(main, Some(installed_config().as_bytes()), "{context}");
    assert_eq!(main, tree.file(&boot().join("limine.conf")), "{context}");
    assert_eq!(
        tree.file(&boot().join("vmlinuz-linux")),
        Some(&kernel_of(version)[..]),
        "{context}"
    );
}

#[test]
fn a_clean_switch_makes_its_changes_in_this_order() {
    let shared = RefCell::new(machine());
    let pair = switch(&shared);
    assert_eq!(pair.state().unwrap(), SwitchState::Settled);
    pair.prepare(&build()).unwrap();
    assert_eq!(pair.state().unwrap(), SwitchState::Prepared);
    let prepared = shared.borrow().transcript().len();
    pair.commit().unwrap();
    assert_eq!(pair.state().unwrap(), SwitchState::Committed);
    let committed = shared.borrow().transcript().len();
    pair.finish().unwrap();
    assert_eq!(pair.state().unwrap(), SwitchState::Settled);

    let calls = shared.borrow().transcript();
    let text = format!(
        "prepare\n{}\ncommit\n{}\nfinish\n{}",
        calls[..prepared].join("\n"),
        calls[prepared..committed].join("\n"),
        calls[committed..].join("\n")
    );
    insta::assert_snapshot!(text);
    assert_settled_on(&shared.borrow(), NEW_KERNEL, "a clean switch");
}

#[test]
fn the_side_configuration_names_the_side_pair_with_its_checksums() {
    let shared = RefCell::new(machine());
    switch(&shared).prepare(&build()).unwrap();
    let host = shared.borrow();
    let side = host
        .file(boot().join(format!("limine/limine.conf.rollback-{ID}")))
        .expect("the side configuration was written");
    let expected = format!(
        "timeout: 3\n\n/RachiOS\n    protocol: linux\n    \
         path: boot():/vmlinuz-linux.rollback-{ID}#{}\n    \
         module_path: boot():/initramfs-linux.img.rollback-{ID}#{}\n    \
         cmdline: {COMMAND_LINE}\n",
        checksum(&kernel_of(NEW_KERNEL)),
        checksum(&initramfs_of(NEW_KERNEL)),
    );
    assert_eq!(String::from_utf8_lossy(&side), expected);
    assert_eq!(
        started_pair(&host.tree(), "prepared"),
        (kernel_of(OLD_KERNEL), initramfs_of(OLD_KERNEL)),
        "the boot loader starts the old pair until the commit"
    );
}

/// Carries the switch out the way a rollback would: the root is exchanged
/// between `prepare` and `commit`.
fn carry_out(host: &RefCell<FakeHost>, exchanged: &mut bool) -> rachi_snap::Result<()> {
    let pair = switch(host);
    pair.prepare(&build())?;
    *exchanged = true;
    pair.commit()?;
    pair.finish()
}

#[test]
fn a_cut_before_any_changing_call_leaves_a_configuration_that_names_files_which_exist() {
    let clean = RefCell::new(machine());
    carry_out(&clean, &mut false).unwrap();
    let calls = clean.borrow().transcript();
    assert!(calls.len() > 10, "{calls:?}");

    for (cut_at, line) in calls.iter().enumerate() {
        let context = format!("cut before call {cut_at} `{line}`");
        let host = machine();
        host.fail_at(cut_at);
        let shared = RefCell::new(host);
        let mut exchanged = false;
        carry_out(&shared, &mut exchanged).expect_err(&context);
        assert_eq!(shared.borrow().transcript(), calls[..cut_at], "{context}");
        started_pair(&shared.borrow().tree(), &context);

        let pair = switch(&shared);
        let state = pair.state().unwrap();
        if exchanged {
            pair.commit().unwrap();
            started_pair(&shared.borrow().tree(), &format!("{context}, committed"));
            pair.finish().unwrap();
            assert_settled_on(&shared.borrow(), NEW_KERNEL, &context);
        } else {
            assert_ne!(state, SwitchState::Committed, "{context}");
            pair.discard().unwrap();
            assert_settled_on(&shared.borrow(), OLD_KERNEL, &context);
        }
        assert_eq!(pair.state().unwrap(), SwitchState::Settled, "{context}");
    }
}

#[test]
fn a_cut_while_the_switch_is_completed_or_discarded_is_survived_too() {
    for discarded in [false, true] {
        let clean = RefCell::new(machine());
        let before = {
            let pair = switch(&clean);
            pair.prepare(&build()).unwrap();
            let before = clean.borrow().transcript().len();
            if discarded {
                pair.discard().unwrap();
            } else {
                pair.commit().unwrap();
                pair.finish().unwrap();
            }
            before
        };
        let count = clean.borrow().transcript().len() - before;
        for first in 0..count {
            for second in 0..count {
                let context = format!("discarded {discarded}: cut at {first}, then at {second}");
                let shared = RefCell::new(machine());
                let pair = switch(&shared);
                pair.prepare(&build()).unwrap();
                let settle = || {
                    if discarded {
                        return pair.discard();
                    }
                    pair.commit()?;
                    pair.finish()
                };
                shared.borrow().fail_at(before + first);
                settle().expect_err(&context);
                started_pair(&shared.borrow().tree(), &context);
                let done = shared.borrow().transcript().len();
                shared.borrow().fail_at(done + second);
                if settle().is_err() {
                    started_pair(&shared.borrow().tree(), &context);
                }
                shared.borrow().fail_at(usize::MAX);
                settle().unwrap();
                let version = if discarded { OLD_KERNEL } else { NEW_KERNEL };
                assert_settled_on(&shared.borrow(), version, &context);
            }
        }
    }
}

#[test]
fn finishing_twice_changes_nothing_the_second_time() {
    let shared = RefCell::new(machine());
    let pair = switch(&shared);
    pair.prepare(&build()).unwrap();
    pair.commit().unwrap();
    pair.finish().unwrap();
    let (calls, tree) = (shared.borrow().transcript(), shared.borrow().tree());
    pair.commit().unwrap();
    pair.finish().unwrap();
    pair.finish().unwrap();
    assert_eq!(shared.borrow().transcript(), calls);
    assert_eq!(
        shared.borrow().tree().paths().collect::<Vec<_>>(),
        tree.paths().collect::<Vec<_>>()
    );
}

#[test]
fn a_main_configuration_lost_after_the_commit_is_written_again_for_the_new_pair() {
    let shared = RefCell::new(machine());
    let pair = switch(&shared);
    pair.prepare(&build()).unwrap();
    pair.commit().unwrap();
    shared
        .borrow()
        .tree_mut(|tree| tree.remove(&boot().join("limine/limine.conf")));
    started_pair(&shared.borrow().tree(), "the spare configuration is used");
    pair.finish().unwrap();
    assert_settled_on(
        &shared.borrow(),
        NEW_KERNEL,
        "the main configuration was lost",
    );
}

#[test]
fn a_cut_while_a_lost_main_configuration_is_made_up_for_starts_one_generation() {
    let lose_main = |host: &RefCell<FakeHost>| {
        host.borrow()
            .tree_mut(|tree| tree.remove(&boot().join("limine/limine.conf")));
    };
    let clean = RefCell::new(machine());
    let before = {
        let pair = switch(&clean);
        pair.prepare(&build()).unwrap();
        pair.commit().unwrap();
        lose_main(&clean);
        let before = clean.borrow().transcript().len();
        pair.finish().unwrap();
        before
    };
    let calls = clean.borrow().transcript()[before..].to_vec();
    assert!(calls.len() > 4, "{calls:?}");
    let generations = [
        (kernel_of(OLD_KERNEL), initramfs_of(OLD_KERNEL)),
        (kernel_of(NEW_KERNEL), initramfs_of(NEW_KERNEL)),
    ];
    for (cut_at, line) in calls.iter().enumerate() {
        let context = format!("cut before call {cut_at} `{line}`");
        let shared = RefCell::new(machine());
        let pair = switch(&shared);
        pair.prepare(&build()).unwrap();
        pair.commit().unwrap();
        lose_main(&shared);
        shared.borrow().fail_at(before + cut_at);
        pair.finish().expect_err(&context);
        let started = started_pair(&shared.borrow().tree(), &context);
        assert!(generations.contains(&started), "{context}: a mixed pair");
        shared.borrow().fail_at(usize::MAX);
        pair.finish().unwrap();
        assert_settled_on(&shared.borrow(), NEW_KERNEL, &context);
    }
}

#[test]
fn an_initramfs_the_builder_left_half_written_is_never_named_and_is_discarded() {
    let shared = RefCell::new(machine());
    let half = boot().join(format!("initramfs-linux.img.rollback-{ID}"));
    shared
        .borrow()
        .tree_mut(|tree| tree.put_file(&half, "half", 0o600));
    let pair = switch(&shared);
    assert_eq!(pair.state().unwrap(), SwitchState::Leftovers);
    started_pair(&shared.borrow().tree(), "half an initramfs");
    pair.discard().unwrap();
    assert_settled_on(&shared.borrow(), OLD_KERNEL, "half an initramfs");
}

#[test]
fn a_pair_the_boot_loader_already_starts_is_not_discarded() {
    let shared = RefCell::new(machine());
    let pair = switch(&shared);
    pair.prepare(&build()).unwrap();
    pair.commit().unwrap();
    let calls = shared.borrow().transcript();
    let error = pair.discard().unwrap_err();
    assert_eq!(error.id(), "internal.error", "{error:?}");
    assert_eq!(shared.borrow().transcript(), calls);
    started_pair(&shared.borrow().tree(), "a refused discard");
}

#[test]
fn nothing_is_prepared_when_the_configuration_is_not_the_one_the_system_writes() {
    for (what, config) in [
        ("edited by hand", format!("# mine\n{}", installed_config())),
        ("of zeroes", "\0\0\0\0".to_owned()),
        (
            "naming another pair",
            installed_config().replace("vmlinuz-linux", "vmlinuz-linux-lts"),
        ),
    ] {
        let host = machine().with_file(boot().join("limine/limine.conf"), config);
        let shared = RefCell::new(host);
        let error = switch(&shared).prepare(&build()).unwrap_err();
        assert_eq!(error.id(), "internal.error", "{what}: {error:?}");
        assert_eq!(shared.borrow().transcript(), Vec::<String>::new(), "{what}");
    }
    let shared = RefCell::new(machine());
    let other_kernel = Build {
        kernel: "7.0.0-none".to_owned(),
        ..build()
    };
    switch(&shared).prepare(&other_kernel).unwrap_err();
    assert_eq!(shared.borrow().transcript(), Vec::<String>::new());
}
