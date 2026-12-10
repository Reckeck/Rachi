# rachi-snap

Snapshots behind one trait. Callers are written against the trait and tested against the
in-memory implementation; only the `btrfs` module knows the tools of one file system. This is a
platform crate: system paths and tool names may appear here.

## What is inside

| Part | For |
|---|---|
| `SnapshotFs` | the trait: `module` (`fs.<id>`), `caps`, `configs`, `create`, `list`, `diff`, `delete`, `mount_ro`, `rollback`, `restore_files`, `usage`, `settle` |
| `ConfigId`, `SnapshotId` | what is snapshotted together (`root`, `home`) and one snapshot of it; an id is `<config>/<key>` in text and its key means something to the implementation only |
| `SnapKind`, `Snapshot`, `Meta` | single, pre or post; a listed snapshot with the other half of its pair; the text pairs kept with it (keys and values without `,` and `=`, so any implementation can store them) |
| `Change`, `Usage`, `MountPoint` | one difference between two snapshots, space in bytes, where a snapshot can be read |
| `RollbackOutcome`, `Settled` | `Applied` or `NeedsReboot`; what `settle` did with an interrupted rollback |
| `Timestamp` | a moment in UTC to the second, `2026-12-10T04:32:29Z` in text; built on `std` alone |
| `caps` | the `rachi-caps` crate, re-exported for callers that ask about one capability |
| `errors` | the error ids of the crate (`snapshot.unknown`, exit code 2) for the catalogue of a binary |
| `MemSnapshotFs` | snapshots of file trees kept in memory, for the tests of every caller |
| `contract` | the cases every implementation must pass: `CASES` by name, `run_all`, and the `Fixture` an implementation is put behind |
| `btrfs` | the implementation on btrfs (empty so far): `snapper` talks to snapper, `rollback` rolls the root back, `model` is a model of both for tests |

## The implementation in memory

`MemSnapshotFs::new()` has one configuration, `root`; `with_config` adds another. A test writes
the live tree with `write` and `remove` and looks at it with `read`. It differs from an
implementation on a disk on purpose: it declares neither `snapshot.send` nor
`snapshot.file_restore`, and its rollback is `Applied` at once. `with_caps` declares another set,
for callers with a branch for each answer.

Every changing call adds a line to `transcript()` (`create root pre`, `create root post of
root/1`, `delete root/1`, `rollback root/1`, `restore_files home/1: 2 files`). `fail_on(prefix)`
makes the next changing call whose line starts with the prefix fail without effect, once: the
caller was interrupted just before that call.

## The contract

`contract::CASES` are the cases of the trait: listing, pairs of pre and post, `meta` kept or
refused whole, `diff`, `delete`, unknown ids and configurations (`snapshot.unknown`), `mount_ro`,
`restore_files` in both branches of `caps`, `usage`, `settle` twice, and the rollback last. A
`Fixture` gives a case the implementation, the configuration to snapshot, a directory of live
files of its own, the rollback outcome this implementation is expected to give and a `reboot`
for the outcome that needs one. A case does not assume an empty list, looks only at its own
files and deletes its snapshots, so the same cases can run on an installed system.

`tests/contract_mem.rs` runs them on `MemSnapshotFs`: without file restore, with every
capability, on a second configuration, and all in a row on a system that already has a snapshot.

## Check

```
cargo test -p rachi-snap
```
