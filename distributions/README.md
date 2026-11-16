# distributions — host distribution settings

Everything specific to the distribution RachiOS runs on: the capability manifest, package recipes, image profiles, hooks. Shared code knows nothing about the distribution and asks about capabilities rather than about a name.

```
distributions/
  README.md
  arch/
    manifest.toml      identifier, support status, capabilities, defaults
    packaging/         package recipes, including packaging/modules/
    iso/               image profiles (rachios; rachios-server after v1.0)
    hooks/             system hooks: mkinitcpio, pacman
  cachyos/
    manifest.toml      base = "arch": inherits everything but the repositories and the kernel
  fedora/
    manifest.toml
  nixos/
    manifest.toml
```

Every distribution is a directory with the same set of files, so adding a second one is filling in a template rather than inventing a place for it. A missing mandatory file is a build error.

## Support status

The manifest carries a `status`:

| Status | Meaning |
|---|---|
| `supported` | part of the release gate: all tests are mandatory |
| `experimental` | built and tested, but does not block a release |
| `planned` | manifest and stubs only; the code is not required to work |

Right now there is one `supported` distribution, `arch`; `cachyos`, `fedora` and `nixos` are `planned`: they have a manifest and an analysis in the specification, but not a line of code and no promises. A second shipped distribution means the installer, the bootloader, snapshots and channels all over again, so one appears only by a maintainer's decision, never just because it is nearby.

Analysing a distribution we do not ship is not a promise of support; it is a way to test our abstractions. Filling in the same list of pillars for someone else's system shows which decisions turned out to be Arch-specific by accident. The main version gets the benefit immediately.

## Rules

- **No code here.** Implementations live as crates in `tools/crates/` next to their kind of module; this directory holds data and build recipes only. Otherwise the Cargo workspace sprawls.
- **Inheritance.** A manifest may declare `base = "<id>"` and override only the differences — for derivative distributions that differ in repositories and kernel rather than in the system model.
- **`planned` has no `caps`.** Capabilities are declared by an implementation; a list in a manifest with no code behind it is a promise no one has checked.
- **Capabilities instead of names.** The manifest declares a list of capabilities (bootloader, snapshots, package sources, hook mechanism); code and UI ask about those, not about the distribution's `id`.
- **The canonical package names are the Arch ones.** The reference distribution needs no name map; every other one must have it (`packages.map.toml`). If a neutral naming layer is ever needed, it arrives by adding a map for `arch` too, without reworking anything else.
- **Distribution traits do not leave this directory and the platform crates.** Package command names, bootloader names, snapshot tool names and literal system paths in shared code are lint errors.
- **There is no such thing as an imperative install:** any package change goes through the system manifest and its synchronisation. That is what keeps support for declarative distributions possible.

## What this is not

- Not product editions: desktop and server are image profiles inside a distribution.
- Not migration of a user's settings from another system — that is a separate migration feature in RachiOS itself.
