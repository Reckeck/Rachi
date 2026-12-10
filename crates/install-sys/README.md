# install-sys

What the installer asks of the system. The steps of an installation talk to these traits
only, so they run the same against a real machine and against a model of one. This is a
platform crate: system paths and tool names live here, not in the steps.

## What is inside

| Part | For |
|---|---|
| `Probe`, `Disks`, `Crypt`, `Fs`, `Packages`, `Chroot`, `Files`, `Bootloader`, `SecureBoot` | the traits, one per kind of request |
| `System` | all of them at once: what a step is given |
| `Real` | the system's own tools: `sfdisk`, `cryptsetup`, `mkfs`, `btrfs`, `mount`, `pacstrap`, `arch-chroot`, `limine` (`enroll-config`, `bios-install`), `b2sum`, and in the target `sbctl` and `openssl`; what they print and what the kernel's files hold is read by `hwprobe` |
| `Fake` | a model of a machine that records each changing call as a transcript line |
| `Swapfile` | a finished swap file as it lies on the disk: its size and where it starts, which is what the kernel resumes from; a file made again starts elsewhere, on `Fake` too |
| `FirmwareKeys` | what the firmware says about Secure Boot: Setup Mode, and whether it checked signatures at this start |
| `TargetPaths` | where things are in the system being installed. What lies on the boot partition is asked with a `BootLayout` of `rachi-boot` (`loader_config`, `fallback_loader_config`, `boot_files`), so the same call serves UEFI and BIOS; `kernel_preset_text` writes the preset of a unified image or of a kernel with its initramfs |
| `Secret` | a passphrase or hash that never reaches a log, a transcript or debug output |

## The fake

Files belong to the file system they were written to: unmounting hides them, formatting loses
them, a closed encrypted container hides what is inside. `fail_on` makes one chosen call fail,
which is how an interrupted installation is tested. A failed package installation leaves the
package manager's lock in the target, as a killed one does. Installing the package `linux` puts
a kernel at `boot/vmlinuz-linux` of the target, where the package's own script puts it: on the
boot partition when that is mounted at `boot`. `lose(path)` takes a file away, for the tests of
what a step makes of a missing one. `with_hardware` gives the machine a
processor and display adapters; without it there are none to install packages for.

## Replacing a file the machine starts from

`Files::write` writes in place: cut short, it leaves a file of the right length and no
content, and a boot loader that finds such a configuration stops (seen in a VM: one power cut,
one machine that did not start, and the spare configuration was not read because the first one
existed). `Files::replace` is for those files: the content goes to `<name>.tmp` beside the
file, is flushed, renamed over the file, and the directory is flushed. A power cut leaves the
old file or the new one. A `.tmp` left by an interrupted replacement is overwritten by the
next one. `Fake` records it as `replace <path> mode=<mode> bytes=<n>`.

## BIOS

`Bootloader::install_bios(boot, disk)` copies the loader's last stage (`limine-bios.sys`) to
the boot partition with `replace` and runs `limine bios-install <disk>`, which finds the BIOS
boot partition by its type and writes the first sector of the disk and that partition. Running
it again is safe. `bios_installed(boot, disk)` says that the file is there with something in
it and that the first 440 bytes of the disk, the part the firmware runs, are not all zero.
Whose program that is cannot be told (the package ships nothing to compare it with), so a step
that needs to know keeps its own marker as well. `Fake` records `bootloader-bios <boot> <disk>`;
a new partition table blanks its first sector, and `blank_first_sector` does the same for a
test.

## Secure Boot

`Probe::firmware_keys` reads the firmware's `SetupMode` and `SecureBoot` variables. `SecureBoot`
is the machine's own keys (made by `sbctl` in the target, under `/var/lib/sbctl`) and what is
done with them; `Bootloader::pin_loader_config` writes the checksum of the configuration into
the boot loader (`limine enroll-config`). The questions are answered from the disk and the
firmware, not from what a tool prints for people:

| Question | Answered by |
|---|---|
| `signed(file)` | the signing certificate is in the certificate table of the EFI program. A program built again has no table; this is not a cryptographic check, the firmware does that |
| `keys_enrolled` | the firmware's platform key variable holds the certificate of the platform key in the target |
| `loader_config_pinned` | the loader holds the checksum of the configuration that lies beside it now |

No method returns or logs key material: the keys are written by the tools into files, and only
certificates and the public key are ever read. On `Fake`, building the kernel image
(`mkinitcpio` in the target) puts a new, unsigned image where the preset says, or a new
initramfs when the preset builds no unified image; signing marks a
file with the keys it was signed with; enrolling needs Setup Mode and ends it, as on a real
machine. `with_firmware_keys` sets what the firmware reports.

## Check

```
cargo test -p install-sys
```

`Real` is tested here only for how it reads the tools' output. The tools themselves run in a
VM scenario: they need root and a disk.
