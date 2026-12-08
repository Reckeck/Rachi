# install-plan

From "what the user asked for" to "what will be done": a pure function that turns an installer
configuration and the facts of the machine into an ordered list of steps with their
parameters.

## What is inside

| Part | For |
|---|---|
| `plan(config, facts)` | builds the steps of an erase-the-disk installation on UEFI |
| `Facts` | what was probed of the machine before planning: disk size, rotating or not, firmware, where the package repository is, the processor and display adapters (`hwprobe::Hardware`) |
| `hardware_packages(hardware)` | the packages the `hwdrivers` step installs: microcode of the processor's maker, the Vulkan driver of an Intel or AMD adapter; nothing yet for NVIDIA |
| `target_packages`, `repository_packages` | what goes on every machine, and that plus what any hardware may ask for: the live medium's repository is built from the second |
| `InstallPlan`, `Step` | the list and its entries; serialisable, so a plan can be shown, stored and compared |

The list always has every step of the installer's `exec` list. A step whose work belongs to a
later milestone is in the list and does nothing. `hwdrivers` carries the packages of this
machine's hardware, an empty list when there are none; with a microcode package the boot image
gets the `microcode` hook.

The root is always the subvolume `@`, named in the kernel command line and in the mount table;
the file system's default subvolume is not used. Snapshots of the root go to the subvolume
`@snapshots`, a sibling of `@` mounted at `/.snapshots`.

What is known only after the disk is written, such as file system identifiers, is not in the
plan: the steps look it up when they run.

## Check

```
cargo test -p install-plan
```

The plan of a reference machine is a snapshot (`src/snapshots/`): a change to it shows up in
review.
