# rachi-snap

Snapshots behind one trait. Callers are written against the trait and tested against the
in-memory implementation; only the `btrfs` module knows the tools of one file system. This is a
platform crate: system paths and tool names may appear here.

## What is inside

The modules are declared and empty; they are filled in this order.

| Part | For |
|---|---|
| `types` | the trait and its types |
| `mem` | snapshots of a file tree kept in memory, for the tests of every caller |
| `contract` | the cases every implementation must pass |
| `btrfs` | the implementation on btrfs: `snapper` talks to snapper, `rollback` rolls the root back, `model` is a model of both for tests |


## Check

```
cargo test -p rachi-snap
```
