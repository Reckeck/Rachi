# rachi-dev

Developer tooling of the monorepo: the checks that keep its structure honest.

## Commands

| Command | Does |
|---|---|
| `rachi-dev deps` | checks the dependency rule: libraries in `crates/` never depend on binaries in `tools/`, a binary never on a binary |
| `rachi-dev lint [--root <dir>]` | the isolation lint: literal system paths only in the platform crates |
| `rachi-dev affected [--base <rev>] [--files …]` | which packages and tests a change touches, for running only those |
| `rachi-dev schema <errors\|deps\|lint\|affected>` | the JSON Schema of a command's output, or the error table |

Every command takes `--json` and follows the agent contract of `rachi-agent`.

## Check

```
cargo test -p rachi-dev
mise run deps && mise run lint
```
