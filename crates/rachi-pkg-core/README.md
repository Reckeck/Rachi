# rachi-pkg-core

Packages from several sources behind one trait. A backend installs, removes and lists the
packages of one source; the engine compares the manifest of wanted packages with what the
backends report and carries out the difference. The transaction and the privileges are behind
a port: this crate depends neither on `rachi-tx` nor on `rachi-module`.

## What is inside

The types, the trait, the error ids, the protocol with both its sides, the backend in memory and
the contract are written; the manifest, the comparison and the engine are **a skeleton** still.

| Module | Holds | State |
|---|---|---|
| `types` | `BackendId` (a lowercase word; `module()` is `pkg.<id>`), `PkgRef` (backend, name, wanted version), `PkgInfo`, `PkgUpdate`, `Progress` with its `Phase`, `TxCtx` (transaction id, dry run), `schemas()` | written |
| `backend` | the trait `PkgBackend` and `Job`, one changing call as a backend sees it: its `TxCtx`, where progress goes, whether it was cancelled | written |
| `errors` | `pkg.busy`, `pkg.not_found`, `pkg.failed`, `pkg.backend_failed`, `pkg.db_stale`, `pkg.review_required`; `ALL` for a binary's catalogue | written |
| `manifest` | `packages.toml` and the record of what was applied from it | empty |
| `diff`, `plan` | the manifest, the system and the applied record compared; the steps that follow | empty |
| `protocol` | `Handshake`, `Call` with `Method`, `Answer` with `Event`, `error_of`, `schemas()`: JSON lines over the standard streams, with the codec of `rachi-ipc` | written |
| `serve` | the loop of a backend process: one call after the other, a cancel heard during a call | written |
| `process` | `ProcessBackend`: a backend that is another process, with `Patience` (the limits of waiting) | written |
| `mem` | `MemBackend`: a source and a machine in memory, with failures and delays on order | written |
| `engine` | the operations over the enabled backends | empty |
| `contract` | `Fixture` and `CASES`: what every backend passes | written |

## The trait

`PkgBackend` differs from the sketch in the specification in three ways, each for a reason:

- the methods take `&mut self`: a backend holds a machine to run commands on (`rachi-host`
  takes `&mut`) or the pipes of another process;
- `install`, `remove` and `update` take a `Job` instead of a bare `TxCtx`: progress and
  cancelling are part of the contract every backend is checked against, and a struct can grow
  without touching every implementation;
- `caps()` is part of the trait and `require(cap)` refuses with `module.unsupported` (exit
  code 6) naming `pkg.<id>`: a method that needs `pkg.search` or `pkg.rollback` asks first.

The packages of one `install` are installed together or not at all when one of them is unknown.
Installing what is there is a success that does not update it. A call cancelled before it began
fails with `pkg.failed`.

## A backend in another process

- The backend speaks first: `{"protocol":1,"backend":"flatpak","caps":["pkg.search"]}`. Another
  version, another backend or a capability outside the registry of `rachi-caps`, and it is not
  used at all.
- `{"id":1,"method":"install","params":{"packages":[…],"tx":null,"dry_run":false}}` is answered
  by any number of `{"id":1,"event":"progress","data":{…}}` and one `{"id":1,"result":…}` or
  `{"id":1,"error":{code,id,message,details}}`. `cancel` with a `target` has no answer of its own.
- Unknown fields and events are ignored; a line that is no answer, the end of the stream, a
  result of another shape or silence beyond `Patience` is `pkg.backend_failed`. The process is
  ended then and the next call starts it again; what it did until then stays and is seen by
  `list_installed`.
- A call that only reads has a limit for the whole; one that changes something has a limit for
  the silence between two messages, so a backend whose tool says nothing for minutes must repeat
  its last progress.
- When the daemon goes away the backend cancels the call under way and ends.

Not here: how a process is started and killed (`Starter` is given by the daemon), and the
request of the `aur` backend for a step with privileges; its message comes with that backend.

## Check

```
cargo test -p rachi-pkg-core
```

`tests/types.rs`: snapshots of the schemas and of the error ids, the JSON of the types, the
tolerance for fields and phases of a later version, the trait through `dyn`.
`tests/contract_mem.rs`: the contract over `MemBackend` with every set of capabilities.
`tests/mem.rs`: the failures, delays and cancels on order. `tests/process.rs`: the contract
through the protocol over pipes, and backends that lie, hang, die and print garbage.
