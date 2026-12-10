# rachi-boot

The one seam between UEFI and BIOS. Which firmware starts the machine is asked in two places:
when an installation is planned, and when an installed system is read. Both get a `BootLayout`
here, and everything after them works with that value instead of asking again. No I/O: these
are names and the text of the boot loader's configuration.

## What is inside

| Part | For |
|---|---|
| `BootScheme` | how the machine starts: `uefi` or `bios`; shown to people as `UEFI` and `BIOS` |
| `BootImage` | what the boot loader starts: one unified kernel image, or a kernel and an initramfs as two files. A unified image is serialised as its path alone |
| `BootLayout` | what lies on the boot partition: where it is mounted, the loader's configuration and the spare one, the image. Paths are relative to the partition |
| `BootLayout::of` | the layout of a scheme |
| `BootLayout::from_preset` | the layout of an installed system, by its kernel preset: `default_uki` set means UEFI, only `default_image` means BIOS, neither means it is not ours |
| `BootLayout::caps` | what the scheme makes possible, as `rachi-caps` capabilities: `boot.uki`, `boot.secureboot`, `boot.tpm`, or `boot.bios` alone |
| `BootLayout::side` | the names of a second generation kept beside the first during a rollback: the image under another name, and for a pair the configuration that names it |
| `BootLayout::image_in_system` | the image as paths inside the installed system |
| `BootLayout::entry` | the menu entry that starts the image; the command line goes into it only where the image carries none |
| `limine` | the Limine configuration file: `Config`, `Entry`, `EntryBoot`, `FileRef` (a path with an optional BLAKE2B checksum), `render` and `parse` |

## The two layouts

| | UEFI | BIOS |
|---|---|---|
| mounted at | `efi` | `boot` |
| image | `EFI/Linux/rachios.efi` | `vmlinuz-linux` and `initramfs-linux.img` |
| configuration | `limine.conf` | `limine/limine.conf`, spare `limine.conf` |
| command line | inside the image | in the menu entry |

Limine on BIOS reads the spare configuration only when the first one does not exist; a first
one that exists and is empty stops the machine. Whoever rewrites the configuration of a running
system writes a new file beside it and renames it over the old one.

## Reading a configuration

`parse` skips comments and the options the system does not write, and takes an entry that only
holds other entries as no entry. What it returns is for reading: `render` of it would lose what
was skipped. `parse(render(config))` is `config`.

The text of the kernel preset is not here: it is made of system paths, and those belong to the
platform crates (`install-sys`).

## Check

```
cargo test -p rachi-boot
```
