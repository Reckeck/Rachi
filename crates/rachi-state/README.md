# rachi-state

A snapshot of the system for an agent that is about to change it: versions, hardware, how the
machine was installed, what the root is, which units failed. It is what `rachi state` prints.

## What is inside

| Part | For |
|---|---|
| `collect(host, paths)` | takes the snapshot through `rachi-host`; only reads, never fails |
| `SystemState` | the document: `schema`, `versions`, `hardware`, `install`, `root`, `units`, `unavailable` |
| `Install` | the shape of the system from the install record, read leniently: a record of a newer schema keeps what is still understood |
| `schema()` | the JSON Schema of the document (`rachi schema state`) |

## Where each part comes from

| Part | Source |
|---|---|
| `versions` | the os-release file, the kernel's own release file, the version of this crate |
| `hardware` | the kernel's processor and memory tables, `lspci -mm -n`, the presence of the EFI interface; parsed by `hwprobe` |
| `install` | the install record; `null` on a machine RachiOS's installer did not set up |
| `root` | `findmnt --json --output FSTYPE,OPTIONS <root>`, the snapshot-boot and reboot-pending flags |
| `units` | `systemctl --failed --output=json --no-pager` |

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
