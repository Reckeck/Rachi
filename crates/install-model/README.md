# install-model

The installer's model, with no I/O: what to install and how the disk is laid out. Everything
here can be tested without a disk.

## What is inside

| Part | For |
|---|---|
| `InstallConfig` | the answer file (schema 1): parsed from TOML, unknown fields and values refused, a newer schema refused before anything else |
| `validate`, `Modules` | checks a parsed answer file; tells a wrong value (`Invalid`) from a module put off to a later release (`Deferred`) |
| `DiskLayout`, `Partition`, `Op` | one disk as intended: partitions, the changes that can be made to them, geometry checks |
| `erase_layout` | the layout of an installation that takes the whole disk, for a boot scheme of `rachi-boot`: on UEFI a 2 GiB boot partition at `/efi` and the root; on BIOS a 1 MiB BIOS boot partition for the loader's second stage, a 1 GiB FAT32 boot partition at `/boot` and the root |
| `minimum_disk_bytes` | the smallest disk that layout fits on |
| `DiskLayout::number_mounted_at` | the partition number of a mount point, so nothing else counts partitions |
| `to_sfdisk`, `from_sfdisk` | the partition table as an `sfdisk` script, and back |

Secrets are never part of the model: the answer file holds paths to the files with them.

## Check

```
cargo test -p install-model
```
