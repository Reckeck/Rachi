# rachi-pkg-backend-oci

The package backend `pkg.oci`: container images run as services of the user, through quadlet files and rootless
`podman`. A process the package daemon `rachi-pkgd` starts on demand; it speaks the JSON-lines protocol of
`rachi-pkg-core` on stdin and stdout (`rachi_pkg_core::serve`). The library part is `OciBackend<H: Host>`, which
implements `PkgBackend`; the binary only chooses the real host and the directory.

## What it does

A package is one service: `[[oci]] name = "db", image = "docker.io/library/postgres:17", quadlet = true`.

- The name is the container and the file `<dir>/<name>.container`; `<dir>` is `$XDG_CONFIG_HOME/containers/systemd`,
  or `~/.config/containers/systemd`, the place podman reads (derived from `rachi-paths`).
- `version` is the image with its tag (`postgres` is `postgres:latest`); `requested` is the image as written in the
  file, which is what the manifest comparison uses.
- Settings: only `quadlet = true`. Any other setting (`ports`, `volumes`, ...) and `quadlet = false` are refused by
  name, before a command runs.
- The file starts with a mark line. Only a file with the mark is this backend's own; a file of the same name
  without it (written by a person) is never overwritten and never removed: the refusal says so. Files are written
  atomically.
- Never as root: `OciBackend::new` refuses when the effective user is root.
- Capabilities: none (no `pkg.search`, no `pkg.rollback`). `list_updates` is always empty: whether a registry has
  a newer image under the same tag is known only by pulling it.

The quadlet file:

```
# Written by rachi-pkg-backend-oci. Do not edit: a change is overwritten.
[Unit]
Description=Container <name>

[Container]
Image=<image>
Pull=never

[Install]
WantedBy=default.target
```

`Pull=never`: the installation fetches the image, the start of the service never does.

## Commands

Every command is `env LC_ALL=C ...`; `systemctl` is `systemctl --user --no-ask-password --no-pager`.

| Method | Commands, in order |
|---|---|
| `install` | `podman image exists IMAGE` (read); if absent `podman pull IMAGE` and `image exists` again; write the file; `systemctl daemon-reload`; `show --property=LoadState --value NAME.service` must say `loaded`; `start NAME.service` (`restart` when it replaces another image); `is-active NAME.service` must say `active`. A dry run: `image exists`, else `podman manifest inspect docker://IMAGE`. |
| `remove` | `stop NAME.service`; `is-active` must not say `active`; remove the file; `daemon-reload`; `LoadState` must not say `loaded`; `image exists` and `podman rmi IMAGE`, unless another quadlet file uses the image. |
| `update` | per own service `podman image ls --format json`, `podman pull IMAGE`, `image ls` again; a service whose image id changed gets `restart` and `is-active`. |
| `list_installed` | reads the own files only. |
| `info` | the file; else, for a given image, `image exists` or `manifest inspect`. |

Several packages in one call are installed together or not at all: every image is made present before the first
file is written, and a failure afterwards puts the files of the call back (the old content, or removal) and stops
the units; what cannot be put back is named in the error and `changed` is true. Images pulled by a call that then
fails stay in the storage of podman.

`remove` never deletes a volume. Which `Volume=` lines a file names is returned by `OciBackend::remove_reporting`;
`PkgBackend::remove` has no place in its answer for them yet.

Failures: `image not known`, `manifest unknown` and the like are `pkg.not_found` before anything changed; no
network and no space are named in `reason`; any other failure passes on the last three lines of stderr. A
cancelled run is `pkg.failed`.

## What was run for real, and what was not

- Real, in the experiment E4 (`podman 6.2.1`, nested, no network): `image ls --format json`, `image exists`
  (0 and 1), `rmi` (and its exit 1 for an absent image), `run --pull never` with `image not known`, and the
  generator `quadlet --user --dryrun` on a file of this shape. The recordings used by the tests are in
  `tests/fixtures`.
- Not run anywhere yet: `podman pull` (and its failure texts: the classification of no network, no space and
  unknown image on a pull is from knowledge of podman), `podman manifest inspect docker://`, every `systemctl --user`
  command, a quadlet service under a real `systemd --user`, whether `podman-user-wait-network-online.service`
  delays the start without a network, and rootless podman with the default storage as an ordinary user.
  They are to be tried in a VM.
- The tests drive the backend over `FakeHost` and a small model of `podman` and `systemctl --user`
  (`tests/common/model.rs`): the transcripts and the file are snapshots, and the shared contract
  (`rachi_pkg_core::contract::CASES`) runs over the model. The model is what the author expects of the tools, not a
  recording.

## Check

```
cargo test -p rachi-pkg-backend-oci
cargo clippy -p rachi-pkg-backend-oci --all-targets -- -D warnings
```
