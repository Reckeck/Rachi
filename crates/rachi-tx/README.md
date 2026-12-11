# rachi-tx

Transactions: a change to the system that is kept or taken back as a whole, built on
snapshots. Written against the snapshot trait, so it names no file system and no tool.

## What is inside

| Part | For |
|---|---|
| `TxState`, `TxConfig` | the content of the state file: schema number, id, who, description, when and in which boot it was opened, and per snapshot configuration the pre snapshot and the files changed |
| `TxId` | the name of a transaction, `20261210-043229-1a2b`: built from the time and a salt on `std` alone, and made only of what any snapshot store keeps |
| `Who` | `user`, `agent` or `app` |
| `TxStore` | the state file at the path `rachi-paths` gives: `load`, `save` (replaced as a whole), `clear`, `condition` |
| `Condition` | `None`, `Open` (opened in this boot) or `Stale` (opened in another boot: left behind by a crash or a reboot) |

| `Transactions` | the operations over a `SnapshotFs`, a `Host` and the paths of a system: `condition`, `guard_mutation`, `begin`, `track`, `commit`, `rollback`, `discard`, `list`, `sweep` (removes, as root and under the lock, the files a rollback left that no rollback owns; the repair of the doctor finding `rollback.stray_image`); for `--dry-run` `plan_begin`, `plan_commit`, `plan_rollback` (read only: the same refusals as the operation, no lock, no snapshot, nothing settled); for a health check `commit_debt` (reads: the transaction whose decided commit is not completed) and `recover` (changes: settles an interrupted rollback and completes a decided commit, under the same root check and lock) |
| `Validate`, `NoChecks` | what a commit asks before its post snapshots; a refusal is passed on as it is and the transaction stays open |
| `Committed`, `RolledBack`, `Discarded`, `Recovered`, `TxRecord` | what the operations answer; all serialisable, with a JSON Schema |
| `errors` | the error ids of the crate for the catalogue of a binary: `tx.busy`, `tx.open`, `tx.none` (1), `tx.unknown` (2), `system.snapshot_boot` (5), `system.reboot_pending` (1), `system.busy` (1: another rachi holds the lock) |

No file means no transaction. A file that cannot be read, or one of another schema number, is
an `internal.error` that names the file: nothing is guessed about a transaction.

## The operations

Every operation that changes something first asks, in this order: root (`auth.required`, 3),
the lock of the system (`system.busy`, 1), not booted from a snapshot (5), no reboot pending
after a rollback, and lets the snapshot layer `settle` an interrupted rollback. A rollback
that `settle` completed is `system.reboot_pending` only when the reboot flag is set, that is
while the replaced root still runs; after a power cut the machine runs the new root already
and the operation goes on.
`guard_mutation` is that same question for the commands outside this crate, plus the refusal
`tx.open` for a transaction left open by another boot.

The lock is an exclusive `flock` on the file `rachi-paths` names (`lock_file`), taken without
waiting and held from the first look at the state file to the last write; it is released when
the operation returns or the process ends. Without it two `begin` at once could both see "no
transaction" and the second state file would replace the first. It is taken **once**, here:
`SnapshotFs::rollback` and `settle` run inside it and must not take it again (a second `flock`
on the same file from the same process is refused like anybody else's). `guard_mutation` gives
the lock back when it returns, so it does not cover what its caller changes afterwards.
`condition` and `list` only read: they take no lock and need no root.

| Operation | Steps, in order | Interrupted |
|---|---|---|
| `begin` | pre snapshot of `root` (and of `home` when asked), then the state file | no state file, so no transaction; the pre snapshot is an orphan and `list` shows it as rolled back |
| `track` | pre snapshot of a configuration that joins on its first file, then the state file with the files added | the state file is as before |
| `commit` | the checks, a post snapshot per configuration, then the state file is removed | before the first post snapshot: still open. After it the commit is decided: `commit` again, or any other changing operation, takes the missing post snapshots and removes the file |
| `rollback` | the tracked files of the other configurations (needs `snapshot.file_restore`, refused with 6 before any change), the rollback of `root`, then the state file is removed | still open; repeating it ends the same |
| `discard` | the state file is removed, then the pre snapshots | before the file is gone: still open; after it: snapshots without a transaction, shown as rolled back |

`discard` is for the program that opened the transaction and knows that nothing changed in it,
such as an installation whose download failed. It takes the id, works only on a transaction of
this boot and undoes nothing: the snapshots it deletes were the only way back.

`rollback` with the id of a closed transaction rolls `root` back to that transaction's pre
snapshot and is allowed only while none is open. `list` reads the history from the snapshots
(`rachi-tx=<id>` and `who=<…>` kept with each): a pre alone is open when the state file names
it and `rolled_back` otherwise. A pre with a post was committed; what it is now depends on the
rollbacks of the root since, which the snapshot store tells (`SnapshotFs::descent` of the post
snapshot of `root`): `committed` while the root descends from it, `rolled_back` when a later
rollback — to this transaction's pre snapshot or to an older one — took it out (a rollback after
that can bring it back: the pre snapshot of a later transaction holds the changes of the earlier
ones), `unknown` when the store cannot tell (see "What a rollback took out" in
[`rachi-snap`](../rachi-snap/README.md)). While a rollback waits for its reboot the answer is
already that of the root the next start runs. `tests/undone_by_a_rollback.rs` tells one story of
commits and rollbacks on `MemSnapshotFs` and on the btrfs model and requires the same answers. Home files of a closed transaction
are not known any more: their list lived in the state file.

## Check

```
cargo test -p rachi-tx
```

`tests/tx_state_schema.rs` is the snapshot of the state file's JSON Schema: a change of the
format shows up in review.
`tests/model.rs` runs the operations on `MemSnapshotFs` and `FakeHost`, and interrupts each of
them before every one of its changing steps.
