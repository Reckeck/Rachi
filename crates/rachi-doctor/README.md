# rachi-doctor

Health checks of a RachiOS system. Each check reports findings with a severity, the evidence
and, where there is one, a fix. It is what `rachi doctor` runs.

## What is inside

| Part | For |
|---|---|
| `Finding`, `Severity`, `Fix` | one thing a check found: `{id, severity, evidence, fix: {hint, command, auto}}`; the id is stable and dotted |
| `Check` | the trait: `run` looks and changes nothing, `fix` repairs one finding whose fix is automatic |
| `Context` | what a check may touch: the host seam, the system paths, the snapshot seam and, through `with_user`, the user's paths when a home directory is known; `transactions()` for a check that reads them, `recover()` for the one repair that changes the system |
| `run(checks, context, fix)` | walks the checks and returns one `DoctorReport`; with `fix`, automatic repairs are applied and the check is run again; a finding is listed as fixed only when that second look no longer has it |
| `DoctorReport` | `schema`, `findings` (worst first), `fixed`, `summary`; `has_problems()` is true from a warning up (exit code 4) |
| `checks::all()` | the checks in the order they run |
| `schema()` | the JSON Schema of the report (`rachi schema doctor`) |

## Findings

| Id | Severity | When | Automatic fix |
|---|---|---|---|
| `units.failed` | critical | a unit of the system manager is in the failed state; one finding per unit | no |
| `space.root_low` | warning below 15 % free, critical below 5 % | the root file system is nearly full | no |
| `system.snapshot_boot` | warning | the system is booted from a snapshot and refuses changes | no |
| `system.reboot_pending` | warning | the root was rolled back and the reboot that completes it has not happened | no |
| `snapshots.no_config` | critical | the snapshot layer has no configuration `root`: no transaction, no rollback | no |
| `snapshots.space_low` | warning | the snapshots of `root` take 90 % or more of the limit the file system sets for them; without a limit there is no finding (the root's free space is `space.root_low`) | no |
| `rollback.interrupted` | critical | the snapshot layer says an interrupted rollback of the root waits (`SnapshotFs::unsettled`) | yes: it is settled |
| `rollback.stray_image` | warning | the snapshot layer names a file a rollback left behind that no rollback owns (`SnapshotFs::litter`): on btrfs a kernel image `<image>.rollback-<id>` on the boot partition, or where the boot loader starts a kernel and an initramfs a file `<name>.rollback-<id>` beside either of them or beside its configuration that no configuration names, while no rollback is half done — written by an image builder that outlived a killed `rachi`, or left by a rollback whose record could not be read; one finding per file | yes: the file is removed (`Transactions::sweep`: as root, under the lock of the system, after the snapshot layer has looked again). Automatic because nothing ever reads such a file again, its name is this tool's own, and the room it takes on a small boot partition is what the next rollback needs for its image (`rollback.refused`, reason `boot_space`) |
| `rollback.spare_modules` | info | the snapshot layer names a directory of kernel modules a rollback carried into the root to bridge one start and that nothing needs any more (`SnapshotFs::spare_modules`): not before the first start of the new root, not while the kernel they belong to runs, not while a rollback is half done | yes: the rollback is settled, which removes it (the next transaction does the same) |
| `rollback.done` | info | the rollback record exists: names the snapshot and the backup of the replaced root, read from the record's `snapshot` and `backup` | no |
| `tx.open_stale` | critical | a transaction was opened in another boot and never closed; the user or the agent decides | no |
| `tx.commit_unfinished` | warning | a commit was decided (its post snapshot exists) and its state file is still there | yes: the commit is completed |
| `tx.orphan_snapshot` | info | a pre snapshot of a transaction that is neither open nor committed, and not the one a rollback record names (the record of the running root, or, before the reboot that completes a rollback, the copy of the new root's record in the reboot flag): left by a `begin` that was interrupted or by a rollback; one finding per snapshot | no |
| `boot.loader_config` | critical | the configuration the boot loader reads (`limine.conf`; where, `rachi_boot::BootLayout` says) is not there, cannot be read as one (a file of zeroes), has no entry, or an entry names a file on the boot partition that is not there or, where the entry gives a BLAKE2B checksum, is not the file the checksum was taken of; one finding per problem. A configuration with an entry of a kind the system does not write (another system's loader) is not judged | no |
| `boot.fallback_config` | warning | only where the layout has a spare configuration (BIOS): it is not there, or differs from the main one; not judged while a rollback is half done (`SnapshotFs::unsettled`): its main configuration names side files and settling writes the spare one | no |
| `boot.resume_offset` | warning | the kernel command line of the next start (the `.cmdline` section of the unified kernel image, or the entries of `limine.conf`) has a `resume_offset=` that is not the offset of a swap file in use (`btrfs inspect-internal map-swapfile -r`, as root only); without the argument or without a swap file in use nothing is compared | no |
| `journal.errors` | warning | the journal of this boot holds messages of priority `err` or worse; one finding with the count and the five noisiest sources; messages of `journal.harmless` are not counted | no |
| `journal.harmless` | info | the kernel itself logged, as an error, a message on the short list of those known to mean no problem (`HARMLESS` in `checks/journal.rs`, each with its reason); the whole message has to match | no |
| `pkg.manifest_invalid` | critical | the user's package manifest, or the record of what was applied, is there and cannot be read as one; the evidence is the file and the reason | no |
| `pkg.module_disabled_section` | warning | the package manifest has a section of a backend whose module is not enabled (the system's own backend has no module and is always on); one finding per section | no |
| `pkg.backend_incompatible` | warning | an enabled `pkg` module names another contract version than this system speaks (`rachi_pkg_core::types::CONTRACT_VERSION`) or a capability outside the registry of its kind; an enabled module that is not installed is `module.enabled_missing`, not this | no |
| `pkg.db_locked` | warning | the lock of the package database exists and no process of the package manager runs; while one runs, neither this nor `pkg.db_damaged` is said | no |
| `pkg.db_damaged` | critical | the database check of the package manager reports an entry as damaged (`error: '<entry>': <problem>`, a package recorded as installed whose files are missing, what a killed package manager leaves); one finding per line. Dependency problems it also reports are not damage and not a finding | no |
| `pkg.guard_hook_missing` | info | the hook that stops the package manager while the system waits for a restart, or the script it runs, is not where `rachi-paths` says. Nothing installs them yet, so this is true on every system today; it is `info` and not a warning for that reason, and becomes a warning when a package installs them | no |
| `doctor.check_failed` | warning | a check could not look (its command failed or answered nonsense) | no |
| `doctor.fix_failed` | warning | an automatic repair was tried and did not work; the original finding stays | no |

The checks ask the system through `rachi-host`: `systemctl --failed --output=json --no-pager`,
`df --block-size=1 --output=size,avail <root>` and `journalctl --boot --priority=err --quiet
--no-pager --output=json`; the flags and the rollback record are files `rachi-paths` names;
snapshots and transactions are read through `rachi-snap` and `rachi-tx`. Evidence and hints
are English and do not depend on the locale.

The four `boot.*` findings come from one check, `checks::BootPartition`. It asks `rachi-state`
how the installed system starts (`installed_boot`: the install record and the kernel preset)
and then reads the boot partition of that layout; `if bios` is written nowhere, and the absence
of Secure Boot and of a TPM on a BIOS installation is not a finding. A machine the installer
did not set up has no record: the check looks at nothing and says nothing. A record and a
preset that disagree are a `doctor.check_failed` with the reason. The boot partition is closed
to a normal user: the first refused read ends the check as one `doctor.check_failed` that
names `auth.required`, and nothing is said about what was not seen. Where a normal user can
read the partition, the offset of the swap file is still not computed for them: that step
needs root and is a `doctor.check_failed` of its own saying so, beside the other findings; a
tool that fails to compute it is told the same way. Never run on a real system: the check as
a whole (the reader of the `.cmdline` section was tried on images made by the tests only; a
unified image it cannot read gives no finding about the offset).

The three `pkg.*` findings about the manifest come from `checks::PackageManifest` and need the
user's paths: without a home directory (`Context::with_user`) it says nothing. It reads the
manifest and the record of what was applied with `rachi-pkg-core`, and the enabled modules and
the installed manifests with `rachi-module`; a list of enabled modules that cannot be read is a
`doctor.check_failed`. `checks::PackageDatabase` (`pkg.db_locked`, `pkg.db_damaged`) and
`checks::GuardHook` (`pkg.guard_hook_missing`) look at the system and need no home; both look at
nothing where the system has no package database (`SystemPaths::package_db_dir`). The database
check asks `pgrep -x pacman` for a running manager and runs `pacman -Dk`, which only reads. The
words of the package manager live in `checks/pkg_system.rs`; the parser of `-Dk` here is the
small part this crate needs (the damaged entries) and is a second copy of the one in
`rachi-pkgd`, which cannot be used from a crate.

An interrupted rollback and an unfinished commit are repaired by one call,
`Transactions::recover` of `rachi-tx`, a stray image by `Transactions::sweep`. Each needs root,
takes the lock of the system and decides nothing. Without root, or while another rachi holds
the lock, the repair is `doctor.fix_failed` and the finding stays. Where the snapshots cannot
be read at all (their tool is missing, or the reader may not ask it), each check that needs
them is a `doctor.check_failed`.

## Check

```
cargo test -p rachi-doctor
```

The checks run against `FakeHost` and `MemSnapshotFs`, one test per finding (`tests/checks.rs`; the packages and modules in `tests/pkg.rs`;
the boot partition of a UEFI and of a BIOS installation in `tests/boot.rs`); the schemas of a finding and of the report are snapshots in
`tests/snapshots`.
