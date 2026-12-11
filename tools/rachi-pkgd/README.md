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
| `pacman::query` | the output of the reading commands, parsed | empty |
| `pacman::change` | package names checked, command lines built, output turned into progress | empty |
| `pacman::backend` | the backend of the system package manager | empty |
| `helper::core` | the steps of one privileged operation and what a failure leaves | empty |
| `helper::service` | the D-Bus interface over the core | empty |
| `daemon::topics` | the topics the daemon answers | empty |

The library half (`src/lib.rs`) is what the two binaries share; `src/daemon/main.rs` and
`src/helper/main.rs` are the binaries.

## Check

```
cargo test -p rachi-pkgd
cargo run -q -p rachi-pkgd --bin rachi-pkg-helper -- --json; echo $?
```

The second prints the envelope with `module.deferred` and `6`.
