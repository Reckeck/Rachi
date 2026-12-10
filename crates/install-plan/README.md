# install-plan

From "what the user asked for" to "what will be done": a pure function that turns an installer
configuration and the facts of the machine into an ordered list of steps with their
parameters.

## What is inside

| Part | For |
|---|---|
| `plan(config, facts)` | builds the steps of an erase-the-disk installation on UEFI |
| `Facts` | what was probed of the machine before planning: disk size, rotating or not, memory, firmware and its Secure Boot state, where the package repository is, the processor and display adapters (`hwprobe::Hardware`) |
| `hardware_packages(hardware)` | the packages the `hwdrivers` step installs: microcode of the processor's maker, the Vulkan driver of an Intel or AMD adapter; nothing yet for NVIDIA |
| `swapfile_bytes(memory)` | the size of the file hibernation writes to: the memory, in whole mebibytes |
| `target_packages`, `repository_packages` | what goes on every machine, and that plus what any hardware may ask for: the live medium's repository is built from the second |
| `InstallPlan`, `Step` | the list and its entries; serialisable, so a plan can be shown, stored and compared |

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
