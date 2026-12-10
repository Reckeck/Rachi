# rachi

The command line of RachiOS: inspects the system and changes it inside transactions. Wiring
only; the logic lives in the `rachi-*` crates so that other front ends share it.

## What is inside

| Command | Does | State |
|---|---|---|
| `rachi state` | describes the system: versions, hardware, how it was installed, the root, failed units (`rachi-state`) | works; only reads, needs no privileges |
| `rachi schema errors` | prints the exit codes and every error id with the fields of its `details` | works |
| `rachi schema state` | prints the JSON Schema of `rachi state --json` | works |
| `rachi doctor [--fix]` | checks the system's health and applies the safe fixes | answers `module.deferred` (exit code 6) |
| `rachi tx begin\|commit\|rollback\|list` | opens, keeps, takes back and lists transactions | answers `module.deferred` |
| `rachi config get <key>` | prints a key, a table or a whole file as the layers give it (`rachi-config`) | works |
| `rachi config set <key> <value>` | sets a key in the user's layer after checking the result | works; `--dry-run` writes nothing |
| `rachi config reset [<key>]` | drops a key, a file or the whole user's layer | works; `--dry-run` writes nothing |
| `rachi config validate` | checks the user's layer and the `schema` field of the machine's files; exit code 4 with findings | works |
| `rachi config diff` | lists where the user's layer differs from the defaults; exit code 4 when it does | works |
| `rachi schema config` | prints the schema of every configuration file and of each `config` command's output | works |
| `rachi schema doctor\|tx` | prints a JSON Schema | answers `module.deferred` |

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
- Arguments that clap itself refuses still exit with 2 and no envelope.

## Tests

A debug build has a hidden global flag `--root <dir>`: the system paths then hang off that
directory, so a test describes a system in a temporary one. A release build does not have the
flag. The user's layer follows `XDG_CONFIG_HOME`, which the tests point into the same place. Commands the state asks of the system (`findmnt`, `systemctl`, `lspci`) are still the
host's own, so the tests assert on what comes from files and only compare the rest.

## Check

```
cargo test -p rachi
```

The snapshots of `schema errors`, `schema state` and `schema config` are in `tests/snapshots`:
a renamed or lost id or field shows up in review.
