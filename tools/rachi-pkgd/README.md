# rachi-pkgd

One package, two binaries:

| Binary | Runs as | Will be |
|---|---|---|
| `rachi-pkgd` | the user | the package daemon: serves `rachi-ipc`, drives the engine of `rachi-pkg-core`, reads the system package manager, starts the backend processes |
| `rachi-pkg-helper` | root, started by the system bus | the only process that changes system packages: D-Bus `dev.rachios.Pkg1`, a polkit check, the change inside a transaction of `rachi-tx` |

This is a platform crate: it may name system paths and the system package manager
(`rachi-dev lint` exempts it).

## What is inside

**A skeleton.** Both binaries parse `--json`, `--help` and `--version`, answer
`module.deferred` (exit code 6) and exit: no socket, no bus name, no command of the package
manager.

| Module | Will hold | State |
|---|---|---|
| `pacman::query` | the output of the reading commands, parsed, and the command lines that ask for it | written |
| `pacman::change` | package names checked, command lines built, output turned into progress, failures told apart, the verdict after a failure | written |
| `pacman::backend` | the backend of the system package manager | empty |
| `helper::core` | the steps of one privileged operation and what a failure leaves | written, not called by the binary yet |
| `helper::service` | the D-Bus interface over the core | empty |
| `daemon::topics` | the topics the daemon answers | empty |

`pacman::query` runs nothing: a builder returns an argument list (`env LC_ALL=C pacman …`, names
after `--`), a parser takes the `Output` of a command somebody ran. It reads `-Qqe`, `-Qqm`, `-Q`,
`-Qi`, `-Si`, `-Ss`, `-Qu`, `--print` of `-S`, `-R` and `-Su`, and `-Dk` (damaged entries, dependency problems, other `error:` lines). A name that is empty,
starts with `-` or has a character outside `[A-Za-z0-9@._+-]` is `input.invalid` before any
command line exists. An empty list (exit code 1, nothing printed) is an empty list; any other
failure is `pkg.not_found` for an unknown name and `pkg.failed` with `changed: false` and the
tool's text for the rest, as is text of an unexpected shape. Its tests read the recordings in
`tests/fixtures/pacman` (from the experiment on a real pacman 7.1, unchanged).

`pacman::change` builds `-S --needed`, `-Rs`, `-Syu` and `-U` lines (names after `--`, `-U` only absolute
`*.pkg.tar.*` paths) and runs them through `Host::follow` after a `-Q` and `-Dk` snapshot: a failure is
classified from both streams (`pkg.busy`, `pkg.not_found`, `pkg.db_stale`, the rest `pkg.failed` with the
tool's text in `reason`), and `changed` is true when the list of packages, which of them were asked for, or
`-Dk` differs afterwards; an error that left changes is always `pkg.failed`. After an installation the names that
were there as dependencies are marked as asked for (`-D --asexplicit`), which `-S --needed` does not do.
`ProgressParser` and `ProgressWatch` turn the printed lines into `Progress`; `settings_refusal` checks that
`CheckSpace` is on. The signature and network texts come from knowledge of pacman, not from a recording.

### `helper::core`

`Core::apply` is one operation (`install`, `remove`, `update` of the whole system) inside a transaction of
`rachi-tx`; who may ask is decided before it is called. In order: `CheckSpace` is on, the system accepts changes
(`guard_mutation`), the plan of the tool itself, which refuses an unknown name or a package others need. An empty
plan ends here. Then the open transaction is joined or one of its own is opened.

| What happened | Own transaction | Joined one |
|---|---|---|
| success, something changed | committed | stays open, `joined: true` |
| success, nothing changed (an update with nothing to bring) | given up (`discard`) | stays open |
| failure, nothing changed | given up, the error as it is | stays open, the error as it is |
| failure, something changed, whatever the error was | the root is rolled back: `rolled_back: true`, `outcome` | stays open: `changed: true`, `tx` |
| that rollback is refused | stays open: `rolled_back: false`, the reason | |

Known gaps. Package files (`install_files`) are refused with `module.deferred`: a file of the user's can be
replaced between the check and the installation, so it has to be taken over first. A failed update leaves the
refreshed databases behind, and an installation after it may bring a package built against libraries the system does
not have yet. The lock of the system is not held while the tool runs: the open transaction keeps another `begin`
out, but root can still commit or roll it back by hand in that time.

Its tests (`tests/helper_core.rs`) run over a package manager in memory (`tests/common/model.rs`).
`scripts/test-pacman.sh` runs `tests/real_pacman.rs` as root in a container that is thrown away, over the real
`pacman` 7.1 with a repository of its own and snapshots in memory: an installation with its dependency, the same
again, a dependency marked as asked for, an unknown name, a package others need, a file conflict, an installation
interrupted after its first package and rolled back, a locked database, an update, a removal. Never run for real:
signed repositories, a mirror that does not answer, a full disk through this code, the rollback of a real root after
a failure.

The library half (`src/lib.rs`) is what the two binaries share; `src/daemon/main.rs` and
`src/helper/main.rs` are the binaries.

## Check

```
cargo test -p rachi-pkgd
cargo test -p rachi-pkgd --test pacman_query
scripts/test-pacman.sh
cargo run -q -p rachi-pkgd --bin rachi-pkg-helper -- --json; echo $?
```

The last one prints the envelope with `module.deferred` and `6`.
