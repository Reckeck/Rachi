# rachi-state

A snapshot of the system for an agent that is about to change it: versions, hardware, how the
machine was installed, what the root is, which units failed. It is what `rachi state` prints.

## What is inside

| Part | For |
|---|---|
| `collect(host, paths, user)` | takes the snapshot through `rachi-host`; only reads, never fails; `user` (the user's paths, when a home is known) is where the user's files are looked for |
| `SystemState` | the document: `schema`, `versions`, `hardware`, `install`, `boot`, `root`, `units`, `modules`, `packages`, `unavailable` |
| `installed_boot(host, paths)`, `InstalledBoot` | how the installed system starts, as a `rachi_boot::BootLayout`: `Known`, `NotOurs` (no install record) or `Unclear` with the reason; for callers that go on to read the boot partition (`rachi-doctor`) |
| `Modules`, `EnabledModule`, `Packages`, `BackendPackages` | the parts `modules` (each enabled module, whose list it is in, the contract version of its installed manifest) and `packages` (per backend: how many packages the manifest wants, how many the record of what was applied holds) |
| `Boot` | `scheme` (`uefi`, `bios`) and `caps` of a known layout |
| `Install` | the shape of the system from the install record, read leniently: a record of a newer schema keeps what is still understood |
| `schema()` | the JSON Schema of the document (`rachi schema state`) |

## Where each part comes from

| Part | Source |
|---|---|
| `versions` | the os-release file, the kernel's own release file, the version of this crate |
| `hardware` | the kernel's processor and memory tables, `lspci -mm -n`, the presence of the EFI interface; parsed by `hwprobe` |
| `install` | the install record; `null` on a machine RachiOS's installer did not set up |
| `boot` | the install record and the kernel preset, see "How the system starts"; `null` without a record |
| `root` | `findmnt --json --output FSTYPE,OPTIONS <root>`, the snapshot-boot and reboot-pending flags |
| `units` | `systemctl --failed --output=json --no-pager` |
| `modules` | the system's and the user's `modules.toml`, the manifests under the modules directory; `null` without a home directory or when a file cannot be read |
| `packages` | the user's `packages.toml` and the record of what was applied; the same `null` rule. No backend and no package manager is started |

## How the system starts

`boot` is about the installation: what the boot loader was set up to start, whatever firmware
started the machine this time (`hardware.firmware`). Two files anybody may read are asked, each
about what it knows:

- the install record says that RachiOS's installer set the machine up;
- the kernel preset says which of the installer's two layouts is built for the boot loader
  (`rachi_boot::BootLayout::from_preset`): a unified kernel image is the UEFI layout, an
  initramfs alone the BIOS one.

A record that names its firmware (`uefi`, `bios`) has to agree with the preset; one that left
the choice to the installer (`auto`, or no field) leaves it to the preset. Without a record the
answer is `null` and nothing is assumed: a stock preset builds an initramfs and no unified
image, so the preset alone would call every machine installed by something else a BIOS
installation. A record and a preset that disagree, a firmware nobody installs for, a preset
that builds neither and a missing preset give `null` with the reason under `unavailable`
(`boot`); when the record itself cannot be read the one gap is `install`. The files of the boot
loader are not read here: the boot partition is closed to a normal user.

## Rules

- A part that could not be learned is `null` and is named in `unavailable` with the reason; the
  rest of the document is still there. A missing install record is a fact, not a gap.
- Nothing that identifies the machine or its people is taken: no host name, no user names, no
  device paths or ids, no model names. The install record holds some of these; they are not
  copied.
- The output does not depend on the locale: no text of this crate is translated and
  `rachi-host` runs commands in the `C` locale.
- All paths hang off `SystemPaths::root()`, the kernel's tables included, so a test describes a
  whole machine in a `FakeHost`.

## Check

```
cargo test -p rachi-state
```

Fixtures are in `tests/fixtures`; the schema snapshot is `tests/snapshots/collect__state_schema.snap`.
