# rachi-pkg-core

Packages from several sources behind one trait. A backend installs, removes and lists the
packages of one source; the engine compares the manifest of wanted packages with what the
backends report and carries out the difference. The transaction and the privileges are behind
a port: this crate depends neither on `rachi-tx` nor on `rachi-module`.

## What is inside

**A skeleton.** The modules are declared and empty; each is filled by its own task.

| Module | Will hold | State |
|---|---|---|
| `types` | a package, its description, an update, progress, the context of a transaction | empty |
| `backend` | the trait `PkgBackend` | empty |
| `errors` | the error ids `pkg.*` | empty |
| `manifest` | `packages.toml` and the record of what was applied from it | empty |
| `diff`, `plan` | the manifest, the system and the applied record compared; the steps that follow | empty |
| `protocol`, `serve` | the messages between the daemon and a backend process; the backend's loop | empty |
| `process` | a backend that is another process | empty |
| `mem` | a backend in memory | empty |
| `engine` | the operations over the enabled backends | empty |
| `contract` | the checks every backend passes | empty |

## Check

```
cargo test -p rachi-pkg-core
```

There are no tests yet: the command only proves that the crate builds.
