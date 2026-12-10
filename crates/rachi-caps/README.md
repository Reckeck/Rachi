# rachi-caps

Capabilities: what a module says it can do, asked before it is used. A caller that needs a
capability the module lacks refuses with exit code 6 instead of failing halfway.

## What is inside

| Part | For |
|---|---|
| `Cap` | one capability by its registry name, `<area>.<what>`; a malformed name does not compile |
| `CapSet` | what one module declares: `has` to hide an option, `require` to refuse with `module.unsupported` (exit code 6) and the module and capability in `details` |
| `fs` | the capabilities of file system modules: `snapshot.compress`, `snapshot.send`, `snapshot.file_restore`, `snapshot.boot` |

## Use

`require` is called before the first change, so a refusal leaves nothing to undo. The module
name passed to it is `<kind>.<id>`, as in `fs.btrfs`.

## Check

```
cargo test -p rachi-caps
```
