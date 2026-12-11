# rachi-pkg-backend-mise

The package backend `pkg.mise`: tools managed by `mise`, recorded in the global configuration of the user. A process
the package daemon `rachi-pkgd` starts on demand and talks to in JSON lines over stdin and stdout (the protocol is in
`rachi-pkg-core`). It refuses to run as root and declares no capability (no `pkg.search`).

## What is inside

- `src/main.rs`: `rachi_pkg_core::serve` over `MiseBackend<RealHost>`.
- `src/backend.rs`: `PkgBackend` over a `Host`; every change is followed by `mise ls`.
- `src/spec.rs`, `src/names.rs`: a package of the manifest as the tool argument `name[url=…,checksum=…]@version`, and
  the checks that keep `[ ] , = @` and a leading `-` out of every part.
- `src/command.rs`: the command lines, all `env LC_ALL=C MISE_YES=1 mise …`, so no question is ever asked.
- `src/listing.rs`, `src/failure.rs`, `src/progress.rs`: the JSON of `ls` and `outdated`, the classifier of failures,
  the `✓` lines of the tool as progress.

| Method | Commands |
|---|---|
| `list_installed` | `ls --global --json` (the tools of the global configuration that are on the disk; a tool only on the disk is not reported) |
| `info` | `ls --global --json`; for another tool `ls-remote <tool>` |
| `search` | none: refused with `module.unsupported` |
| `install` | `ls --global --json`, `ls --installed --json`, `use --global <spec>…`, the two lists again; after a change of version `ls --json` and `uninstall <tool>@<old>` |
| `install --dry-run` | `use --global --dry-run <spec>…` (it does not change anything) |
| `remove` | `ls --global --json`, `ls --installed --json`; for a tool the global configuration holds: `use --global --remove <tool>`, `ls --json`, then `uninstall <tool>@<version>` for each version the global configuration held and no other visible configuration requests; then the two lists. A tool not in the global configuration is not this backend's: a no-op |
| `update` | `outdated --json`; for the global tools that are outdated `upgrade <tool>…`, then `outdated --json` again |
| `list_updates` | `outdated --json`, only tools of the global configuration |

The manifest side: a tool is a version string or `{ version, url, checksum }`; the version is `PkgRef.version`, `url`
and `checksum` are `PkgRef.settings`, and any other setting is refused. `PkgInfo.version` is the version on the disk,
`requested` is the request of the configuration (`latest`, `20`, `1.0.0`). The old version after a change of version
is taken off the disk unless a configuration other than the global one requests it, and so is every version on
`remove`. Only configurations visible from the working directory of the process are seen: a project configuration
elsewhere is not, so a version only such a project requests can still be removed. The backend `http` has no `latest` and is never outdated.

## Check

```
cargo test -p rachi-pkg-backend-mise
```

The tests run over the recordings of experiment E3 (`tests/fixtures`) and a fake machine: parsing, the command
transcript as snapshots, validation, every failure, and the cases of `rachi_pkg_core::contract` over a small model of
`mise` (`tests/contract.rs`). `tests/fixtures/outdated-registry.stdout` is not a recording of E3: it is the shape of
`mise outdated --json` for a registry tool, reduced from a read-only run on the development machine, with the tool,
the versions and the paths replaced.

## Not run for real

No changing `mise` command was run here: only `--version`, `--help`, `ls --global --json`, `outdated --json` and
`ls` of an unknown name were read. To try in a VM: `uninstall <tool>@<version>` right after `use --global --remove` (E3 recorded `uninstall <tool>@<version>` only after a change of version, and `use --remove` and `uninstall --all` separately), a version requested by a project configuration surviving a remove, the whole install, change of version and removal with the `http`
backend and a `file://` archive (as E3 did, but through this process and not as root), `upgrade` for a registry tool
(never run), several tools in one `use` (never run: the backend relies on `mise` leaving the configuration alone
when one of them fails), `use --dry-run` for a tool the registry does not know, and the text for no space (from
knowledge).
