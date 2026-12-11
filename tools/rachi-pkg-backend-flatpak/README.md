# rachi-pkg-backend-flatpak

The package backend `pkg.flatpak`: Flatpak applications of the user. A process the package daemon `rachi-pkgd` starts
on demand and talks to in JSON lines over stdin and stdout (the protocol is in `rachi-pkg-core`). It works on the
user installation only (`--user`) and refuses to run as root.

## What is inside

- `src/main.rs`: `rachi_pkg_core::serve` over `FlatpakBackend<RealHost>`.
- `src/backend.rs`: `PkgBackend` over a `Host`; every change is followed by `flatpak list`.
- `src/command.rs`: the command lines, all `env LC_ALL=C flatpak … --user`, changing ones with `--noninteractive`,
  names after `--`.
- `src/names.rs`: the check of an id, a branch, a remote and a search text (no leading `-`, no spaces).
- `src/listing.rs`, `src/failure.rs`, `src/progress.rs`: the parsers, the classifier of failures, the progress lines.

| Method | Commands |
|---|---|
| `list_installed` | `list --user --columns=…` (applications only) |
| `info` | installed: `list`, then `info --user -- <id> <branch>` for the size; else `remotes`, `remote-ls` |
| `search` | `search --user --columns=application,branch,remotes -- <text>` |
| `install` | `list`, `remotes`, `remote-ls` per remote, then `install --user --noninteractive -- <remote> <id>[//<branch>]…`, then `list` |
| `remove` | `list`, `uninstall --user --noninteractive -- <ref>…`, `uninstall --user --noninteractive --unused`, `list` |
| `update` | `update --user --noninteractive`, then `remote-ls --user --updates` shows nothing |
| `list_updates` | `remote-ls --user --updates -- <remote>` for each remote an installed application came from |

Decisions: the version of an application is the first 12 characters of its commit (the `active` column), the same as
the `commit` column of `remote-ls --updates`; `requested` is the branch. `remote` is the only setting (`flathub` when none), any other key is refused with `input.invalid`;
a remote that is not configured is an error that names `flatpak remote-add --user --if-not-exists`, nothing is added.
A dry run resolves the names and runs no changing command. `remove` also takes away the unused runtimes (E3).

## Check

```
cargo test -p rachi-pkg-backend-flatpak
```

The tests run over the recordings of experiment E3 (`tests/fixtures`) and a fake machine: parsing, the command
transcript as snapshots, validation, every failure, and the cases of `rachi_pkg_core::contract` over a small model of
`flatpak` (`tests/contract.rs`).

## Not run for real

Nothing here was run against a changing `flatpak` on a real machine: only `--version`, `--help`, `remotes` and
`info` of a missing id were read. To try in a VM: a real install, update and removal of an application from a remote
(progress lines and the unused-runtime step on real data), `search` (its columns come from `--help` only, the test
repository had no appstream data), the texts for no network and no space (from knowledge, not recorded), and a run
as an ordinary user with a session.
