# rachi-pkg-core

Packages from several sources behind one trait. A backend installs, removes and lists the
packages of one source; the engine compares the manifest of wanted packages with what the
backends report and carries out the difference. The transaction and the privileges are behind
a port: this crate depends neither on `rachi-tx` nor on `rachi-module`.

## What is inside

The types, the trait and the error ids are written; everything that does something is **a
skeleton** still.

| Module | Holds | State |
|---|---|---|
| `types` | `BackendId` (a lowercase word; `module()` is `pkg.<id>`), `PkgRef` (backend, name, wanted version), `PkgInfo`, `PkgUpdate`, `Progress` with its `Phase`, `TxCtx` (transaction id, dry run), `schemas()` | written |
| `backend` | the trait `PkgBackend` and `Job`, one changing call as a backend sees it: its `TxCtx`, where progress goes, whether it was cancelled | written |
| `errors` | `pkg.busy`, `pkg.not_found`, `pkg.failed`, `pkg.backend_failed`, `pkg.db_stale`, `pkg.review_required`; `ALL` for a binary's catalogue | written |
| `manifest` | `packages.toml` and the record of what was applied from it | empty |
| `diff`, `plan` | the manifest, the system and the applied record compared; the steps that follow | empty |
| `protocol`, `serve` | the messages between the daemon and a backend process; the backend's loop | empty |
| `process` | a backend that is another process | empty |
| `mem` | a backend in memory | empty |
| `engine` | the operations over the enabled backends | empty |
| `contract` | the checks every backend passes | empty |

## The trait

`PkgBackend` differs from the sketch in the specification in three ways, each for a reason:

- the methods take `&mut self`: a backend holds a machine to run commands on (`rachi-host`
  takes `&mut`) or the pipes of another process;
- `install`, `remove` and `update` take a `Job` instead of a bare `TxCtx`: progress and
  cancelling are part of the contract every backend is checked against, and a struct can grow
  without touching every implementation;
- `caps()` is part of the trait and `require(cap)` refuses with `module.unsupported` (exit
  code 6) naming `pkg.<id>`: a method that needs `pkg.search` or `pkg.rollback` asks first.

No backend exists in this crate yet; `tests/types.rs` has one of thirty lines to prove the trait
can be implemented and used through `dyn`.

## Check

```
cargo test -p rachi-pkg-core
```

`tests/types.rs`: snapshots of the schemas and of the error ids, the JSON of the types, the
tolerance for fields and phases of a later version, the trait through `dyn`.
