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

No file means no transaction. A file that cannot be read, or one of another schema number, is
an `internal.error` that names the file: nothing is guessed about a transaction.

## Check

```
cargo test -p rachi-tx
```

`tests/tx_state_schema.rs` is the snapshot of the state file's JSON Schema: a change of the
format shows up in review.
