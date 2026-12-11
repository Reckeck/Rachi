# rachi-caps

Capabilities: what a module says it can do, asked before it is used. A caller that needs a
capability the module lacks refuses with exit code 6 instead of failing halfway.

## What is inside

| Part | For |
|---|---|
| `Cap` | one capability by its registry name, `<area>.<what>`; a malformed name does not compile |
| `CapSet` | what one module declares: `has` to hide an option, `require` to refuse with `module.unsupported` (exit code 6) and the module and capability in `details` |
| `is_module_id` | the one rule for the `<id>` of a module address `<kind>.<id>` (a package backend's id is one): a lowercase letter, then lowercase letters, digits and single `-` between them, at most 32 bytes; no `_`, which belongs to capability names |
| `fs` | the capabilities of file system modules: `snapshot.compress`, `snapshot.send`, `snapshot.file_restore`, `snapshot.boot` |
| `boot` | the capabilities of the way the machine starts: `boot.uki`, `boot.secureboot`, `boot.tpm` on UEFI (`UEFI_SET`), `boot.bios` alone on BIOS (`BIOS_SET`) |
| `pkg` | the capabilities of package backends: `pkg.rollback` (takes an installation back by its own means), `pkg.search` (has a catalogue to search) |

## Use

`require` is called before the first change, so a refusal leaves nothing to undo. The module
name passed to it is `<kind>.<id>`, as in `fs.btrfs`.

Code that behaves differently on BIOS asks for a `boot` capability, never for the firmware: a
machine without `boot.secureboot` is not offered Secure Boot, and its absence is not a finding.

## Check

```
cargo test -p rachi-caps
```
