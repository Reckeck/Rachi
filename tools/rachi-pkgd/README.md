# rachi-pkgd

One package, two binaries:

| Binary | Runs as | Is |
|---|---|---|
| `rachi-pkgd` | the user, started by its socket | the package daemon: serves `rachi-ipc`, drives the engine of `rachi-pkg-core`, reads the system package manager, starts the backend processes |
| `rachi-pkg-helper` | root, started by the system bus | the only process that changes system packages: D-Bus `dev.rachios.Pkg1`, a polkit check, the change inside a transaction of `rachi-tx` |

This is a platform crate: it may name system paths and the system package manager
(`rachi-dev lint` exempts it).

## What is inside

| Module | Holds |
|---|---|
| `pacman::query` | the output of the reading commands, parsed, and the command lines that ask for it |
| `pacman::plan` | what an operation would do, asked of the tool itself; needs no rights |
| `pacman::change` | package names checked, command lines built, output turned into progress, failures told apart, the verdict after a failure |
| `pacman::backend` | the backend of the system package manager (`PacmanBackend`) |
| `helper::core` | the steps of one privileged operation and what a failure leaves |
| `helper::service` | the D-Bus interface over the core, the question to polkit, the one place for an operation |
| `mailbox` | messages from the thread of an operation to the async code that waits |
| `daemon::backends` | which backends are on, the engine over them, a backend process started on demand |
| `daemon::helper` | the steps that need root, asked of the helper over the bus |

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

### `pacman::backend`

`PacmanBackend<H: Host, S: SystemSteps>` is the `PkgBackend` the user's daemon uses. It never runs as root: it reads
through `pacman::query` and asks for every change through the port `SystemSteps`.

| Method | What it does |
|---|---|
| `list_installed` | `-Qqe` minus `-Qqm` (foreign packages belong to `aur`), versions from `-Q`; `requested` is `None` |
| `info` | `-Qi`, then `-Si` for what is not installed; `pkg.not_found` when neither knows it. `installed` is true also for a package there only as a dependency, which `list_installed` leaves out |
| `search` | `-Ss` with the text escaped as a literal; hits are `PkgRef`s without a version, so `plan::choose` finds exact names |
| `list_updates` | in a private database directory given to `new`: a link `local` to `/var/lib/pacman/local`, `unshare -r pacman -Sy --dbpath <dir>`, then `-Qu --dbpath <dir>`. A refresh that fails (user namespaces forbidden, the mirror silent) is `pkg.failed` with the reason, never an empty list |
| `install`, `remove`, `update` | a `PkgRef.version` or any `settings` is `input.invalid` before anything; a dry run is `SystemSteps::plan`, else `apply` with the job's progress and cancel flag; the errors of the port pass untouched |

`install` hands over only the names not installed explicitly (a dependency is handed over to be marked as asked for);
when none is left, or for an empty list, the port is not called. An installed package with a newer version on offer is
left to `update`. `remove` hands over only what is installed. `rachi-paths` has no path for the private database yet:
the daemon uses `UserPaths::pkg_database_dir()`.

Its tests (`tests/pacman_backend.rs`) read recordings and the package manager in memory, with a port that changes the
same model, and run the contract cases of `rachi-pkg-core` over it. `scripts/test-pacman.sh` runs the same cases
(`tests/contract_pacman.rs`) over the real `pacman` 7.1 in a container that is thrown away: the backend with a port that
runs `pacman::plan` and the helper's `Core` in process, a local `file://` repository, every case from a clean state (the
packages of the tests removed, the repository and the synced database rebuilt), including `unshare -r pacman -Sy` with
the link to the real `local` database. Never run for real: `unshare -r pacman -Sy` on a real machine as a user (also with
`DownloadUser` set), a mirror that does not answer, a search text with a regular-expression engine of a real
repository with many packages.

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
`scripts/test-pacman.sh` runs `tests/real_pacman.rs` (and the two tests below) as root, each binary in a container that is thrown away, over the real
`pacman` 7.1 with a repository of its own and snapshots in memory: an installation with its dependency, the same
again, a dependency marked as asked for, an unknown name, a package others need, a file conflict, an installation
interrupted after its first package and rolled back, a locked database, an update, a removal. Never run for real:
signed repositories, a mirror that does not answer, a full disk through this code, the rollback of a real root after
a failure.

`tests/guard_hook.rs` (same script) tries the guard hook of `distributions/arch/hooks` under a real pacman: refusal with
either flag, a pass without them, and what `--dbonly` does (no hook runs).

### `helper::service`

The interface `dev.rachios.Pkg1` at `/dev/rachios/Pkg1` on the system bus; operations and answers are JSON, an error is
the envelope of `rachi-agent` (`rachi-dbus`).

| Member | Does |
|---|---|
| `Apply(operation, ask)` → outcome | checks the request, asks polkit about the caller (`org.rachi.pkg.system`), runs the operation, answers when it has ended; `ask` allows a person to be asked |
| `Cancel()` → whether something ran | only for the caller whose operation runs; it ends with the package at hand and is rolled back |
| `GetState()` → state | the running operation and its last step |
| `Progress(step)` | a signal for every step |

Root does nothing for a caller before the confirmation but read the request: there is no `Plan` here, the caller works
the plan out itself with `pacman::plan`. The question names the operation with every package, so nothing is confirmed
unseen. One operation runs at a time, a second one is `pkg.busy` before anybody is asked. An operation runs on its own
thread because `zbus` drives the connection on the thread that waits.

The bus starts the process and it ends after a minute without a call. On SIGTERM or SIGINT it takes no new operation,
asks the running one to stop at its next safe point and waits for it. The files that install it are in
`distributions/arch/packaging/pkg-helper`.

Its tests (`tests/helper_bus.rs`) run over a real `dbus-daemon` of their own with an authority and steps in memory; the
daemon has to be installed. Never run yet: the system bus, the activation, the real polkit, a stop by systemd.

### The daemon

The service is `rachi_pkg_core::service`; here are its backends, its way to the helper and its process. It serves `rachi-ipc` on `$XDG_RUNTIME_DIR/rachi/pkgd.sock` (`--socket PATH`, or `--socket-on-stdin` when the service
manager made the socket).

| Topic | Data → answer |
|---|---|
| `pkg.search`, `pkg.info`, `pkg.list`, `pkg.updates` | `{query\|name, via?}` → the answers of the backends, and who could not answer |
| `pkg.diff`, `pkg.plan` | the manifest against the system; `{prune?}` → what `pkg.sync` would do |
| `pkg.install`, `pkg.remove`, `pkg.update`, `pkg.sync` | names, `via?`, `version?`, `settings?`, `shape?`, `prune?`, `dry_run?`, `ask?` → what was done |
| `pkg.cancel` | → whether something ran |
| `pkg.daemon` | → `{pid}`, for an agent that asks for a password |
| `pkg.progress`, `pkg.done` | events; their state on `sub` is what runs now and how the last operation ended |

A change belongs to the daemon: a client that goes away does not end it. One runs at a time, the next is `pkg.busy`.
`ask` says whether a person may be asked to confirm a step that needs root; without it such a step ends with
`auth.required` unless a rule of polkit allows it.

`pacman` is always on; every sound and enabled module `pkg.<id>` adds the program `rachi-pkg-backend-<id>` from the
directory of the daemon, started by the first call (one process for reading, one for changing). The set is looked at
before every request, so a module enabled meanwhile counts at once. A program that cannot be started answers its own
error and the other backends go on.

On SIGTERM or SIGINT the daemon takes no new change, asks the running one to stop and waits for it. With
`--exit-when-idle SECONDS` it ends once nobody is connected and nothing runs. The units are in
`distributions/arch/packaging/pkgd`.

Tests: the service itself in `rachi-pkg-core` (`tests/service.rs`, over a real socket with backends in memory), `tests/daemon_helper.rs` with the helper on a
real bus of the test's own. The binary was run by hand over a real `pacman` for reading only. Never run: as a user unit,
against the real helper, with a real backend process of a module.

The library half (`src/lib.rs`) is what the two binaries share; `src/daemon/main.rs` and
`src/helper/main.rs` are the binaries.

## Check

```
cargo test -p rachi-pkgd
cargo test -p rachi-pkgd --test pacman_query
scripts/test-pacman.sh
```

