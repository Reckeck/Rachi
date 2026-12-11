# rachi-pkg-core

Packages from several sources behind one trait. A backend installs, removes and lists the
packages of one source; the engine compares the manifest of wanted packages with what the
backends report and carries out the difference. The transaction and the privileges are behind
a port: this crate depends neither on `rachi-tx` nor on `rachi-module`.

## What is inside

The types, the trait, the error ids, the protocol with both its sides, the backend in memory and
the contract are written; the manifest and the record of what was applied are written; the comparison and the plan are written too; so is the
engine.

| Module | Holds | State |
|---|---|---|
| `types` | `BackendId` (a lowercase word; `module()` is `pkg.<id>`, `is_system()` tells the always-on backend `SYSTEM_BACKEND`), `CONTRACT_VERSION` (the contract of kind `pkg` this code speaks), `PkgRef` (backend, name, wanted version, `settings`: what the manifest says beyond them, in the words of the backend), `PkgInfo` (with `requested`: the version as it was asked for, when the source remembers it), `PkgUpdate`, `Progress` with its `Phase`, `TxCtx` (transaction id, dry run), `schemas()` | written |
| `backend` | the trait `PkgBackend` and `Job`, one changing call as a backend sees it: its `TxCtx`, where progress goes, whether it was cancelled | written |
| `errors` | `pkg.busy`, `pkg.not_found`, `pkg.failed`, `pkg.backend_failed`, `pkg.db_stale`, `pkg.review_required`, `pkg.manifest_invalid`, `pkg.applied_invalid`; `ALL` for a binary's catalogue | written |
| `manifest` | `Manifest` over `packages.toml` (`sections`, `wanted`, `add`, `remove` edit the text in place; `Finding`s with `pkg.manifest_invalid`), `Applied` over `packages.applied.toml` (`pkg.applied_invalid`) | written |
| `diff` | `compare(manifest, installed, applied, enabled) -> Diff`: `missing`, `extra`, `unmanaged`, `drift`, `skipped`, in the order of priority then name; `is_settled()`; `schema()` | written |
| `plan` | `sync(&Diff, prune) -> Plan` (steps per backend, installs and drift before removals, `extra` only with prune, `unmanaged` never, warnings), `choose(name, hits)`; `schema()` | written |
| `protocol` | `Handshake`, `Call` with `Method`, `Answer` with `Event`, `error_of`, `schemas()`: JSON lines over the standard streams, with the codec of `rachi-ipc` | written |
| `serve` | the loop of a backend process: one call after the other, a cancel heard during a call | written |
| `service` | `Daemon`: the topics `pkg.*` over the engine as a service of `rachi-ipc`, the one place for a change, the events; the types of the requests, which a client uses too; the port `Sources` (which backends are on) | written |
| `process` | `ProcessBackend`: a backend that is another process, with `Patience` (the limits of waiting) | written |
| `mem` | `MemBackend`: a source and a machine in memory, with failures and delays on order; `Snapshot` of both as data | written |
| `engine` | `Engine`: reads and changes over the enabled backends; `Control`, the results (`Change`, `Answered`, `Compared`, `Planned`, `EngineError`), `schemas()`; the port `SystemSteps` with `SystemOp` and `SystemOutcome` | written |
| `contract` | `Fixture` and `CASES`: what every backend passes | written |

## The manifest

A section of `packages.toml` is `[<backend id>]` or `[[<backend id>]]`, and its **shape** decides
how it is read, whatever the id:

- `packages = ["a", "b"]`: names; every other key of the section (`remote`) is a setting of each
  of them; no version;
- `tools = { rust = "stable", other = { version = "1", url = "…" } }`: name to version, or a table
  whose `version` is the version and the rest settings (a tool written without a version is
  `latest`);
- an array of tables with a `name`: `image` is the version, the rest settings.

`Manifest::add(package, shape)` and `remove` edit the text in place: comments, order, unknown keys
and other sections stay byte for byte. A section that is not there is made in the `shape` given
(by the backend when none is: `mise` is `tools`, `box` and `oci` are tables, the others `packages`); one that is there keeps its own. Adding what is there with another version
replaces the version; settings are merged. In a `packages` section the settings belong to the
section and are written only when it is made. A file that is not valid (not UTF-8, bad TOML, a
section of no known shape, a wrong type, a name twice) gives every finding at once as
`pkg.manifest_invalid` (exit code 4) and is never written over. A missing file is an empty manifest.

`Applied` is the record of what rachi installed by the manifest: per backend and name, the version
asked and the settings. A record that cannot be read is `pkg.applied_invalid`; its message says
that deleting the file is safe and what is lost (what was removed from the manifest is then no
longer recognised as ours).

## The comparison and the plan

Three sides: the manifest `M`, the system `S` (what the enabled backends list as installed) and
the record `A` of what rachi applied. `missing` is `M` without `S`; `extra` is `A` without `M`
that is still installed; `unmanaged` is `S` outside `M` and `A` (the base system: never a
difference, never in a plan, not even with prune); `drift` is a package in both with another
version or other settings. The wanted version is compared with what the backend says was
**asked for** (`PkgInfo::requested`) or, when it does not say, with the installed version; when
neither is known there is no drift. The settings are compared with those in `A`; a package that has
no record has none to differ from. A section of a backend that is not enabled is `skipped` with a
reason, and its packages are neither missing nor extra. The diff is settled when `missing`, `extra`
and `drift` are empty.

`choose` picks the source of a name when there is no `--via`: of the backends with a package of
exactly that name the first by priority `pacman > flatpak > aur > box`, the others after them by
id. Two of that name in one backend, or hits without an exact name, are `Ambiguous` with the
candidates; no hits at all is `NotFound`.

## The engine

`Engine::new(host, manifest_path, applied_path)`, then `enable(reader, changer)` per backend (or
`enable_shared` for one whose clones are one machine). Every operation takes `&self`.

- **Two handles per backend.** The trait takes `&mut self`, so a call to a backend holds it. A
  read must not wait for a change that takes minutes, so a backend is given as a *reader* and a
  *changer* over the same source, each behind its own lock. The host is locked only while a file
  is read or written. The daemon starts two processes per backend for it.
- **Reads** (`search`, `info`, `list_installed`, `list_updates`, `diff`, `plan`) go over all
  backends or `via` one. A backend that fails is an `Unavailable` (its id and its error) next to
  the others' answers; when every one fails the first error is returned. A backend that does not
  know a package is no warning for `info` while another knows it. A `via` that is not enabled is
  `input.invalid`.
- **Changes** (`install`, `remove`, `sync`, `update`) run one at a time: a second is `pkg.busy` at
  once, and the cell is given back on an error and on a panic. The order is always the action,
  then the manifest, then the record (`Applied`), each written when its turn has come; a failure
  leaves the system ahead of the files and a repeat ends the same. A manifest that is not valid
  (code 4) or a record that cannot be read refuses the operation before any call.
- `install` takes the source by `plan::choose` without `via`; all names are resolved before
  anything changes (`pkg.not_found`, or `input.invalid` whose `expected` lists the candidates).
  One call per backend in priority order. Settings that differ from those of an existing
  `packages` section are refused before any change (`expected` holds the section's); none given
  means the section's. `remove` takes the backend whose section or record names the package,
  else the one that reports it installed; two are refused with the candidates. `sync` never writes
  the manifest, records after each step and calls no backend for an empty plan. `update` writes
  neither the manifest nor the record; a backend updates everything it has, so names only choose
  the backends.
- At every changing operation a record that is neither in the manifest nor installed is
  forgotten, so that a package put there by hand later is not `extra`.
- Progress arrives as `Event { backend, progress }`; `Control` carries the transaction context
  (or a dry run: nothing is written), the sink and the cancel flag, which is looked at between
  backends too. A failure is an `EngineError`: the backend's error untouched (its `pkg.failed`
  details such as `changed`, `rolled_back`, `outcome`, `tx` included) and the `Done` steps that
  succeeded before it.
- `SystemSteps` is the port to the steps that need root (`plan(op)`, `apply(op, progress,
  cancel)`); only its words are here.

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

`tests/manifest.rs`: the example of the specification read by shape, one test per finding, edits that
leave the rest of the text byte for byte, "written is read back" as proptest, the record.
`tests/diff_plan.rs`: one test per row of the comparison, the plan, `choose`, the schemas, and a
proptest over a model of a system with four backends: the plan applied to it leaves nothing
missing or drifting (and nothing extra with prune), a second plan is empty, `unmanaged` is never
touched.
`tests/types.rs`: snapshots of the schemas and of the error ids, the JSON of the types, the
tolerance for fields and phases of a later version, the trait through `dyn`.
`tests/contract_mem.rs`: the contract over `MemBackend` with every set of capabilities.
`tests/engine.rs`: the engine over `MemBackend` and `FakeHost`, one test per rule (the failure
table for user backends, the order, `pkg.busy` across threads, cancel, the schemas).
`tests/mem.rs`: the failures, delays and cancels on order. `tests/process.rs`: the contract
through the protocol over pipes, and backends that lie, hang, die and print garbage.
