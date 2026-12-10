# rachi-doctor

Health checks of a RachiOS system. Each check reports findings with a severity, the evidence
and, where there is one, a fix. It is what `rachi doctor` runs.

## What is inside

| Part | For |
|---|---|
| `Finding`, `Severity`, `Fix` | one thing a check found: `{id, severity, evidence, fix: {hint, command, auto}}`; the id is stable and dotted |
| `Check` | the trait: `run` looks and changes nothing, `fix` repairs one finding whose fix is automatic |
| `Context` | what a check may touch: the host seam, the system paths and the snapshot seam; `transactions()` for a check that reads them, `recover()` for the one repair that changes the system |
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
| `rollback.stray_image` | warning | the snapshot layer names a file a rollback left behind that no rollback owns (`SnapshotFs::litter`): on btrfs a kernel image `<image>.rollback-<id>` on the boot partition while no rollback is half done — written by an image builder that outlived a killed `rachi`, or left by a rollback whose record could not be read; one finding per file | yes: the file is removed (`Transactions::sweep`: as root, under the lock of the system, after the snapshot layer has looked again). Automatic because nothing ever reads such a file again, its name is this tool's own, and the room it takes on a small boot partition is what the next rollback needs for its image (`rollback.refused`, reason `boot_space`) |
| `rollback.done` | info | the rollback record exists: names the snapshot and the backup of the replaced root, read from the record's `snapshot` and `backup` | no |
| `tx.open_stale` | critical | a transaction was opened in another boot and never closed; the user or the agent decides | no |
| `tx.commit_unfinished` | warning | a commit was decided (its post snapshot exists) and its state file is still there | yes: the commit is completed |
| `tx.orphan_snapshot` | info | a pre snapshot of a transaction that is neither open nor committed, and not the one a rollback record names (the record of the running root, or, before the reboot that completes a rollback, the copy of the new root's record in the reboot flag): left by a `begin` that was interrupted or by a rollback; one finding per snapshot | no |
| `journal.errors` | warning | the journal of this boot holds messages of priority `err` or worse; one finding with the count and the five noisiest sources | no |
| `doctor.check_failed` | warning | a check could not look (its command failed or answered nonsense) | no |
| `doctor.fix_failed` | warning | an automatic repair was tried and did not work; the original finding stays | no |

The checks ask the system through `rachi-host`: `systemctl --failed --output=json --no-pager`,
`df --block-size=1 --output=size,avail <root>` and `journalctl --boot --priority=err --quiet
--no-pager --output=json`; the flags and the rollback record are files `rachi-paths` names;
snapshots and transactions are read through `rachi-snap` and `rachi-tx`. Evidence and hints
are English and do not depend on the locale.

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

The checks run against `FakeHost` and `MemSnapshotFs`, one test per finding; the schemas of a finding and of the report are snapshots in
`tests/snapshots`.
