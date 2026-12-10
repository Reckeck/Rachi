# rachi

The command line of RachiOS: inspects the system and changes it inside transactions. Wiring
only; the logic lives in the `rachi-*` crates so that other front ends share it.

## What is inside

Every command parses its arguments and answers `module.deferred` (exit code 6): none is
implemented yet.

| Command | Will do |
|---|---|
| `rachi state` | describe the system |
| `rachi doctor [--fix]` | check the system's health and apply the safe fixes |
| `rachi tx begin\|commit\|rollback\|list` | open, keep, take back and list transactions |
| `rachi config get\|set\|validate\|diff\|reset` | read and change RachiOS's own configuration |
| `rachi schema errors\|state\|doctor\|tx\|config` | print a JSON Schema |

All take `--json`; the changing ones take `--dry-run`.


## Check

```
cargo test -p rachi
```
