# rachi-module

The variable parts of RachiOS as modules. A module is one implementation of a kind, addressed
as `<kind>.<id>` (`pkg.flatpak`, `fs.btrfs`); it ships a manifest, and the system and each user
keep a list of the modules they enabled.

## What is inside

**A skeleton.** The modules are declared and empty; each is filled by its own task.

| Module | Will hold | State |
|---|---|---|
| `manifest` | the manifest of a module and its check against the registry of capabilities | empty |
| `registry` | the manifests installed on the system | empty |
| `enabled` | the enabled modules: the system's list and the user's | empty |
| `ops` | the plans of `enable` and `disable` | empty |

## Check

```
cargo test -p rachi-module
```

There are no tests yet: the command only proves that the crate builds.
