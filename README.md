# RachiOS

A preconfigured Arch Linux distribution built around the niri compositor. The system is meant to be configured by AI agents as much as by people, so every tool has `--json`, stable exit codes, `--dry-run` and transactions with rollback.

The project is at its first milestone: the repository skeleton and the developer tooling. There is no installable image yet.

## Layout

```
crates/          libraries: shared code and API
  rachi-agent/     the agent contract: exit codes, the error envelope, --json, schemas
  rachi-paths/     platform paths, the only place for literal system paths
tools/           binaries
  rachi-dev/       developer tooling: dependency rule, isolation lint, affected packages
design/          design tokens and decisions
distributions/   host distribution settings
dotfiles/        defaults of applications
themes/          system themes
docs/            public documentation
scripts/         checks and publishing
tests/           testmap.toml: which tests cover files that are not Rust
```

Two rules keep the tree honest and are checked on every change:

- `crates/` never depends on `tools/`, and a binary never depends on another binary (`mise run deps`).
- Literal system paths live only in the platform crates; everything else asks `rachi-paths` (`mise run lint`).

## Working on it

```sh
mise install       # pinned toolchain
mise run check     # format, clippy, both rules, links, tests
mise run affected  # what the current change touches
```

See [docs/CONTRIBUTING.md](docs/CONTRIBUTING.md) for the workflow and [SECURITY.md](SECURITY.md) for reporting vulnerabilities.

## Licence

`MIT OR Apache-2.0`, at your choice: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE). Borrowed code is listed in [THIRD-PARTY.md](THIRD-PARTY.md).
