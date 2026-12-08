# rachi-paths

Where RachiOS keeps its files. This is one of the few crates allowed to spell system paths as
literals; everything else asks it, which keeps the knowledge of the file system layout in one
place and lets tests point a tool at a temporary root.

## What is inside

| Part | For |
|---|---|
| `SystemPaths::new(root)` | system-wide files under a root: configuration, the install record, module and plugin directories, state and runtime directories |
| `UserPaths::from_env()` | a user's files by the XDG rules: configuration, state, data, the defaults link, service sockets |

## Use

Production code passes `/` as the root; a test passes a temporary directory and gets the same
layout under it.

## Check

```
cargo test -p rachi-paths
```
