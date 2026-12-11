# rachi-module

The variable parts of RachiOS as modules. A module is one implementation of a kind, addressed
as `<kind>.<id>` (`pkg.flatpak`, `fs.btrfs`); it ships a manifest, and the system and each user
keep a list of the modules they enabled.

## What is inside

| Module | Holds | State |
|---|---|---|
| `manifest` | `Manifest` (`id`, `kind`, `contract`, `caps`, `requires`, `conflicts`, `section_schema`, `polkit_actions`), `Manifest::parse` for the TOML text, `check()` for the findings, `Kind` with the registry of capabilities of each kind, `schema()` | written |
| `registry` | `Registry::read` of the manifests under `modules_dir` (`<kind>/<id>.toml`), `check(&Enabled)` for the findings over the whole set, `get`, `conflicts`, `cycle_through` | written |
| `enabled` | `ModulesFile` (one `modules.toml`, edited in place, written atomically), `Enabled` (the system's and the user's), `Scope` (which kinds are whose) | written |
| `errors` | the ids `module.*` of this crate (`ALL`) | written |
| `ops` | `enable` and `disable` build a `Plan` of `Step`s; nothing is executed | written |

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

Two findings come from the place of a manifest, not from its text: `module.manifest_misplaced`
(the file name or the directory disagrees with the `id` and `kind` inside) and
`module.manifest_duplicate` (two files declare one address; both are marked).

## The registry

`Registry::read` never fails for what a file says. A file that is not a manifest, a directory
that is not a kind, and a stray file in the modules directory go to `broken`; a manifest with a
finding stays in `modules` with the finding on it. Order is by path. `check` adds the findings
over the set, sorted, each naming a `module` and its `evidence`:

| Finding | When |
|---|---|
| `module.requires_missing` | `requires` names a module that is not installed |
| `module.requires_cycle` | `requires` leads back to the module; every module on the cycle gets one |
| `module.enabled_missing` | an enabled module is not installed |
| `module.conflict` | two enabled modules, either side declares the conflict |
| `module.requires_disabled` | an enabled module whose requirement is not enabled |
| `module.enabled_invalid` | an enabled module whose manifest has findings |

## The lists of enabled modules

`/etc/rachi/modules.toml` (system) and `~/.config/rachi/modules.toml` (user):

```toml
schema = 1
enabled = ["pkg.flatpak"]
```

`pkg` is the user's kind (ADR-0019: `flatpak --user`, `mise`, `box` need no root); `wm`, `fs`,
`locale`, `hw`, `shell` are the system's. A missing file is an empty list. A file that is not
valid TOML, or whose `schema` or `enabled` is of the wrong type or newer than this code, is
`module.config_invalid` and is never written over. An edit keeps comments and unknown keys.



## The plans

`ops::enable(registry, enabled, address)` and `ops::disable(registry, enabled, address, options)`
return a `Plan`: the steps in order, and for each its `scope` (`user`: no root; `system`: a
transaction and the polkit action `org.rachi.module.manage`) and what happens to the data.

| Case | Result |
|---|---|
| enable, already enabled | empty plan |
| enable, requirements not enabled | their steps first, deepest first, then the module |
| enable, not installed (also a requirement) | `module.not_installed`, code 2 |
| enable, manifest with findings (also a requirement) | `module.has_findings`, code 1 |
| enable, cycle in `requires` | `module.requires_cycle`, code 1 |
| enable, a conflict with an enabled module or inside the plan | `module.conflict`, code 1 |
| disable, not enabled | empty plan; not installed either: `module.not_installed` |
| disable, required by an enabled module | `module.required_by`, code 1 |
| disable, an `fs` module or the only enabled `wm` | `module.protected`, code 1 |
| disable, the module keeps data | `data` is `kept`, or `removed` when `remove_data` is asked |

The manifest does not say whether a module holds data, so the caller passes `has_data`.

## Check

```
cargo test -p rachi-module
```

`tests/manifest.rs`: a snapshot of the schema, a clean manifest, one test for each finding.
`tests/registry.rs`, `tests/enabled.rs`, `tests/errors.rs`: on `FakeHost`, one test for each
finding of the registry, the edits of the lists, a failed write, snapshots of the schemas.
