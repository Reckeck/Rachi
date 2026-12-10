# install-plan

From "what the user asked for" to "what will be done": a pure function that turns an installer
configuration and the facts of the machine into an ordered list of steps with their
parameters.

## What is inside

| Part | For |
|---|---|
| `plan(config, facts)` | builds the steps of an erase-the-disk installation. It asks once how the machine starts (`Facts.uefi` against the answer file) and works with the `BootLayout` of `rachi-boot` from there |
| `booted_scheme(facts)` | how the machine the installer runs on was started; the installer compares it with `InstallPlan::scheme` before it resumes |
| `Facts` | what was probed of the machine before planning: disk size, rotating or not, memory, firmware and its Secure Boot state, where the package repository is, the processor and display adapters (`hwprobe::Hardware`) |
| `hardware_packages(hardware)` | the packages the `hwdrivers` step installs: microcode of the processor's maker, the Vulkan driver of an Intel or AMD adapter; nothing yet for NVIDIA |
| `swapfile_bytes(memory)` | the size of the file hibernation writes to: the memory, in whole mebibytes |
| `target_packages(compositors, scheme)`, `repository_packages` | what goes on every machine that starts this way, and the packages of every way of starting plus what any hardware may ask for: the live medium's repository is built from the second |
| `InstallPlan`, `Step` | the list and its entries; serialisable, so a plan can be shown, stored and compared. `InstallPlan::scheme` says which firmware it was made for |

## UEFI and BIOS

| | UEFI | BIOS |
|---|---|---|
| partitions | boot, root | BIOS boot, boot, root; the numbers in the steps come from the layout |
| boot partition mounted at | `efi` | `boot` |
| `bootloader` | the loader and its whole configuration | `scheme: bios`, the disk whose first sector starts the loader, no configuration |
| `initramfs` | `image` is the unified kernel image | `image` is the kernel and the initramfs; `loader_config` is the menu, which the step completes with the command line and writes |
| `secureboot` | `setup-mode` or `closed` | `absent` |
| packages | all of the base list | the base list without `sbctl` and `systemd-ukify` |
| `finish` record | the answers as given | the answers with `firmware = "bios"` |

What a UEFI plan serialises to did not change when BIOS came: the new fields are left out where
they say nothing, a unified image is written as its path, and a saved plan from before reads as
the UEFI plan it was.

A machine started by BIOS firmware gets the BIOS plan, a machine started by UEFI the UEFI one;
answers that ask for the other firmware are refused (`PlanError::FirmwareMismatch`).

A package that serves one capability of the way the machine starts (`CAPABILITY_PACKAGES`:
`sbctl` for `boot.secureboot`, `systemd-ukify` for `boot.uki`) goes only to a machine that has
it. `sbctl` installs a package manager hook that runs `sbctl sign-all` after every kernel
update; on a machine whose firmware checks no signatures there is nothing for it to sign.
`limine` goes to both: the installed system keeps the loader's installer and its last stage
for a later update of the loader. The live medium carries the union.

The record of a BIOS installation names the firmware even when the answers said `auto`. A
UEFI record keeps the answer as given, so `auto` there still reads as UEFI: the UEFI plan did
not change by a byte.

The boot loader's menu on BIOS has no `serial: yes`: Limine's serial output on a machine
without the port is untested, and the kernel's own console argument already reaches the log.

## The steps

The list always has every step of the installer's `exec` list. A step whose work belongs to a
later milestone is in the list and does nothing. `swapfile` comes before `initramfs`: the
command line built into the kernel image names where the swap file starts, so the file has to
be there first. `secureboot` comes after `initramfs`: what it will sign is the image. The image needs the keys
of its measurement policy when it is built, so those are `initramfs`'s own, made
before the build whatever the firmware says; the Secure Boot keys and the signatures are
`secureboot`'s. What `secureboot` does is decided when the plan is made (`FirmwareAccess`):
firmware in Setup Mode gets the machine's keys, firmware that holds a platform key and checks
nothing is left alone, and Secure Boot switched on under keys of others is refused
(`PlanError::SecureBootForeignKeys`), because the installed system would not be allowed to
start. A resumed installation works from the saved plan, so firmware that left Setup Mode
because the keys went in is not taken for firmware that never was in it. `hwdrivers` carries the packages of this
machine's hardware, an empty list when there are none; with a microcode package the boot image
gets the `microcode` hook.

The root is always the subvolume `@`, named in the kernel command line and in the mount table;
the file system's default subvolume is not used. Snapshots of the root go to the subvolume
`@snapshots`, a sibling of `@` mounted at `/.snapshots`.

Hibernation writes the memory to `/swap/swapfile` in the subvolume `@swap`. The file is as
large as the memory, the disk has to hold it besides the system and the user's data, and the
mount table uses it with priority 0, after compressed memory. The `initramfs` step is told
which file the machine resumes from.

What is known only after the disk is written, such as file system identifiers and where the
swap file starts, is not in the plan: the steps look it up when they run.

## Check

```
cargo test -p install-plan
```

The plan of a reference machine is a snapshot (`src/snapshots/`): a change to it shows up in
review.
