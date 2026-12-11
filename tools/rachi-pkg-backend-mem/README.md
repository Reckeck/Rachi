# rachi-pkg-backend-mem

The package backend `pkg.mem`: `MemBackend` of `rachi-pkg-core` as a process, for the tests of the
package daemon and of `rachi pkg`. It speaks the backend protocol over stdin and stdout through
`rachi_pkg_core::serve` and declares every `pkg.*` capability.

## State

What the source offers and what is installed lives in the file given by `--state`, as JSON
(`rachi_pkg_core::mem::Snapshot`). Every call starts from the file and every change ends in it, so a
new process sees what the last one did, also one that was killed in the middle of a call. The file
is made on the first start from the `--offer` arguments; later `--offer`s are ignored, and a test
changes what is offered by editing the file.

## Switches

Arguments, or the environment variable beside them (`true` or `1`):

| Argument | Environment | Meaning |
|---|---|---|
| `--state <file>` | `RACHI_PKG_MEM_STATE` | The state file; required. |
| `--id <id>` | `RACHI_PKG_MEM_ID` | The backend id it says in the handshake (default `mem`). |
| `--offer <name=version>` | | A package the source offers; repeatable. |
| `--die-in-install` | `RACHI_PKG_MEM_DIE_IN_INSTALL` | `install` changes the first half of its packages, saves that and ends the process (status 86) without an answer. |
| `--hang` | `RACHI_PKG_MEM_HANG` | Every call after the handshake is heard and never answered; the process ends by itself after five minutes. |
| `--rubbish` | `RACHI_PKG_MEM_RUBBISH` | Every call is answered by a line that is no JSON document first. |

The faults are on for the whole life of the process: a test that wants the next start to be well
behaved starts it without the switch (the daemon starts a backend again after every failure).

## Check

```
cargo test -p rachi-pkg-backend-mem
```

`tests/process.rs` starts the real binary through `ProcessBackend`: the contract `CASES` pass over
it, what a process did is seen by the next, killed in the middle of an installation the next call
works, a hang ends at the `Patience` of the call, rubbish is `pkg.backend_failed` naming the
protocol, the switches work from the environment, and a malformed `--offer` is refused with exit
code 2.
