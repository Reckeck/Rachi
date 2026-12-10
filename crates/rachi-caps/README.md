# rachi-caps

Capabilities: what a module says it can do, asked before it is used. A caller that needs a
capability the module lacks refuses with exit code 6 instead of failing halfway.

## What is inside

Nothing yet: the crate is declared with its dependencies so that the workspace and its lock file
are settled before the code is written.


## Check

```
cargo test -p rachi-caps
```
