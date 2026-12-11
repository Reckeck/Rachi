# rachi-module

The variable parts of RachiOS as modules. A module is one implementation of a kind, addressed
as `<kind>.<id>` (`pkg.flatpak`, `fs.btrfs`); it ships a manifest, and the system and each user
keep a list of the modules they enabled.

## What is inside

The manifest is written; the rest is **a skeleton** still.

| Module | Holds | State |
|---|---|---|
| `manifest` | `Manifest` (`id`, `kind`, `contract`, `caps`, `requires`, `conflicts`, `section_schema`, `polkit_actions`), `Manifest::parse` for the TOML text, `check()` for the findings, `Kind` with the registry of capabilities of each kind, `schema()` | written |
| `registry` | the manifests installed on the system | empty |
| `enabled` | the enabled modules: the system's list and the user's | empty |
| `ops` | the plans of `enable` and `disable` | empty |

## The check of a manifest

A manifest is data shipped by a package and is not trusted. `check()` returns findings; a
module with one is not to be enabled.

| Finding | When |
|---|---|
| `module.manifest_invalid` | the text is not a manifest: broken TOML, a missing or mistyped field (from `parse`) |
| `module.manifest_unknown_kind` | `kind` is none of `wm`, `fs`, `pkg`, `locale`, `hw`, `shell` |
| `module.manifest_unknown_cap` | a capability is not in the registry of the module's kind; one of another kind counts |
| `module.manifest_bad_name` | `id` is not a lowercase word, or an entry of `requires` or `conflicts` is not `<kind>.<id>` |

The registry is what `rachi-caps` holds: today the capabilities of `fs` and `pkg`. A module of
`wm`, `locale`, `hw` or `shell` can therefore declare none without a finding until its kind's
capabilities are added there. Fields nobody knows are ignored. Whether the required modules
exist, cycles and conflicts between installed modules are the business of `registry`.

## Check

```
cargo test -p rachi-module
```

`tests/manifest.rs`: a snapshot of the schema, a clean manifest, one test for each finding.
