# Contributing to RachiOS

## Before you start
- The specification and the ADRs are kept by the maintainers in a private repository. Questions about how things work and why — open an issue.
- A large change starts with an issue: we agree first, then write the code.

## Environment
- Toolchain: `mise install` (versions are pinned in `mise.toml`).
- Development in a container: `mise run dev-shell` (podman; only this repository is mounted, no keys or browser profiles of the host).
- System-level things (installer, initramfs, bootloader, polkit) are only ever tested in a VM, never on the host: `mise run vmtest` boots one inside the development container, using KVM of the host.
- Before sending anything: `mise run check`.

## Branches
- `development` is where work happens and the default branch: every pull request targets it. What is in it has passed the pull request checks, nothing more.
- `stable` holds what has been released: each of its commits passed the release gate. It only ever moves forward along the history of `development`, by the release job; nobody commits or opens pull requests against it. It appears with the first release.

A release is the `release` workflow, started by hand with a version number: it takes a commit of `development` whose checks are green, moves `stable` to it, tags it and writes the notes from `Note:` trailers. Locally the same rules run as `RELEASE_DRY_RUN=1 scripts/release.sh <version>`.

If you want the code that users run, take `stable` or a release tag. If you want to contribute, branch from `development`.

## VCS: Jujutsu
The repository is colocated (jj + git). Point `trunk()` at the development branch once per clone:
```sh
jj config set --repo 'revset-aliases."trunk()"' 'development@origin'
```
The recommended flow:
```sh
jj git fetch
jj new trunk()
# edits
jj describe -m "feat(installer): ..."
mise run push        # checks, then moves `development` to the change and pushes it (maintainers)
```
Plain git works too — CI runs the same checks either way.

## Rules
- Commits follow Conventional Commits, are signed (ssh or gpg), and carry a `Signed-off-by` line (DCO, https://developercertificate.org): `git commit -s`, or the same line at the end of a `jj describe` message.
- `--json`, stable exit codes and `--dry-run` are mandatory for new CLI commands.
- Any logic comes with tests; the model stays separate from I/O. A new VM scenario declares `covers`.
- Every crate (`crates/*`, `tools/*`) has a `README.md`: what it is, what is inside, how to check it. It changes together with the crate.
- No secrets, personal data or real logs in code or fixtures — fake or anonymised only.

## Pull requests
- Pull requests target `development`. One pull request, one task; a stack of pull requests is fine.
- Link the issue in the description.
- CI checks must be green (selective tests). Releases go through the full gate.
- The repository on gitlab.com is a read-only mirror; changes are not accepted there.

## Licence and provenance
The project's code is `MIT OR Apache-2.0`, at the recipient's choice. By submitting a contribution you certify the [Developer Certificate of Origin](https://developercertificate.org) with a `Signed-off-by` line. Code under GPL/AGPL and other copyleft licences is not accepted; borrowings under MIT/Apache/BSD are accepted with attribution in `THIRD-PARTY.md`.

## Security
Vulnerabilities do not go in public issues — see [SECURITY.md](../SECURITY.md).
