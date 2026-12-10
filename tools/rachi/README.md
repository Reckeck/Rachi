# rachi

The command line of RachiOS: inspects the system and changes it inside transactions. Wiring
only; the logic lives in the `rachi-*` crates so that other front ends share it.

## What is inside

| Command | Does | State |
|---|---|---|
| `rachi state` | describes the system: versions, hardware, how it was installed, the root, failed units (`rachi-state`) | works; only reads, needs no privileges |
| `rachi schema errors` | prints the exit codes and every error id with the fields of its `details` | works |
| `rachi schema state` | prints the JSON Schema of `rachi state --json` | works |
| `rachi doctor` | runs the checks of `rachi-doctor` and prints the findings, the worst first; exit code 4 when one is a warning or worse, 0 when there are none or only `info` | works; only reads |
| `rachi doctor --fix` | also applies the repairs marked automatic (an interrupted rollback is settled, a decided commit is completed) and lists under `fixed` what is gone afterwards | works; needs root (`auth.required`, 3); `--fix --dry-run` repairs nothing and prints what `rachi doctor` prints: a finding's `fix.auto` says what would be repaired |
| `rachi tx begin [--who user\|agent\|app] [--description <text>] [--home]` | opens a transaction: a pre snapshot of the root (and of the home directories), then the state file (`rachi-tx`) | works; needs root |
| `rachi tx commit` | checks the configuration (`rachi config validate`: findings refuse with `config.invalid`, 4, and the transaction stays open), takes the post snapshots, closes the transaction | works; needs root |
| `rachi tx rollback [<id>]` | takes back the open transaction, or a closed one by its id; prints `outcome`: `applied` or `needs_reboot` | works in the model; on btrfs the rollback of the root answers `module.deferred` (6) until it is written in `rachi-snap` |
| `rachi tx list` | lists the transactions the snapshots remember and the open one | works; reads only, needs whatever reading the snapshots needs |
| `rachi config get <key>` | prints a key, a table or a whole file as the layers give it (`rachi-config`) | works |
| `rachi config set <key> <value>` | sets a key in the user's layer after checking the result | works; `--dry-run` writes nothing |
| `rachi config reset [<key>]` | drops a key, a file or the whole user's layer | works; `--dry-run` writes nothing |
| `rachi config validate` | checks the user's layer and the `schema` field of the machine's files; exit code 4 with findings | works |
| `rachi config diff` | lists where the user's layer differs from the defaults; exit code 4 when it does | works |
| `rachi schema config` | prints the schema of every configuration file and of each `config` command's output | works |
| `rachi schema tx` | prints the schema of the state file and of each `tx` command's output | works |
| `rachi schema doctor` | prints the JSON Schema of the doctor's report | works |

All take `--json`; the changing ones take `--dry-run`.

## The contract

- Under `--json` stdout is exactly one JSON document: the data on success, the envelope
  `{"error":{code,id,message,details}}` on failure, and the process exits with `error.code`.
  The codes, the envelope and the schemas come from `rachi-agent`.
- An error id is declared in the crate that raises it; `src/errors.rs` gathers them into the
  catalogue that `rachi schema errors` prints. Ids are added, never renamed.
- The output does not depend on the locale. `rachi state` leaves out what identifies the
  machine or its people.
- A key is `<file>.<path>`, as in `snapshots.snapboot.home`. A key nobody knows is
  `config.unknown_key`, a value the schema refuses is `input.invalid`: both exit code 2.
  `config validate` and `config diff` that find something print their data and exit with 4;
  a user file that cannot be trusted refuses `get` and `diff` with `config.invalid` (4).
- `rachi config` works on the layer of the user who runs it and needs no privileges.
- A command that changes the system needs root (`auth.required`, 3) and holds the lock of the
  system while it works: a second one at the same moment is refused with `system.busy` (1).
  A second `tx begin` while a transaction is open is `tx.busy` (1); after a crash or a reboot
  the transaction left open is `tx.open` (1) for everything but `tx commit` and `tx rollback`.
- `--dry-run` of `tx begin|commit|rollback` gives the same refusals as the command, takes no
  snapshot, no lock and writes nothing; what it prints has `dry_run: true` and `null` (or an
  empty list) where the result would be.
- `tx commit` validates the configuration layer of the user who runs it, which under `sudo` is
  root's, and the machine's files.
- Arguments that clap itself refuses still exit with 2 and no envelope.

## Tests

A debug build has a hidden global flag `--root <dir>`: the system paths then hang off that
directory, so a test describes a system in a temporary one. A release build does not have the
flag. The user's layer follows `XDG_CONFIG_HOME`, which the tests point into the same place.
Commands the state asks of the system (`findmnt`, `systemctl`, `lspci`) are still the host's
own, so the tests assert on what comes from files and only compare the rest.

`--root` moves files only. `rachi tx` and `rachi doctor` would still ask the machine's own
snapshot tool and services, so with `--root` they also want the second hidden flag of a debug
build, `--fs mem` (`src/sandbox.rs`), and refuse with `input.invalid` without it:

- snapshots are `MemSnapshotFs`, kept between two runs in `<root>/sandbox/snapshots.json`;
- no command of the machine is run: a reading command is answered with the content of
  `<root>/sandbox/replies/<program>`, a changing one is an error;
- `<root>/sandbox/boot-id`, when present, is the id of the boot (a test "reboots" by writing it);
- `--euid <uid>` (needs `--fs`) is the uid the permission checks see.

`tests/common` builds such a system; `tests/tx.rs` runs the full circle on it, the refusals,
`--dry-run`, and eight `tx begin` at once of which exactly one may win; `tests/doctor.rs` the
clean system, a transaction left open by another boot, and the two repairs of `--fix`.

## Check

```
cargo test -p rachi
```

The snapshots of `schema errors`, `schema state`, `schema config`, `schema tx` and `schema
doctor` are in `tests/snapshots`:
a renamed or lost id or field shows up in review.
