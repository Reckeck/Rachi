# install-jobs

The steps of an installation.

## What is inside

| Part | For |
|---|---|
| `Job` | one step: `check` says whether its result is in place, `run` does the work, `cleanup` releases what it holds, `note` is what the user has to be told at the end |
| `Context` | what a step works with: the system, the secrets, where the target is mounted |
| `Secrets` | the disk passphrase and the password hashes, read once and never written |
| `jobs(plan)` | the steps that carry out a plan of `install-plan`, in its order |

## The rule of `check`

`check` is the only source of truth about whether a step is done. It looks at the disk, the
open containers, the mounts and the files of the target; it changes nothing and relies on no
record of earlier runs. Resuming an installation is walking the plan again and running the
steps whose `check` says "not done".

## UEFI and BIOS

The steps do not ask which firmware the machine has. The steps that depend on how it starts
carry a `BootScheme` and work with the `BootLayout` of `rachi-boot`; paths on the boot partition
come from `TargetPaths` with that layout. What differs is decided by what the plan put into the
step:

| Step | The plan says | The step |
|---|---|---|
| `bootloader` | no `disk` | copies the loader the firmware finds as a file and writes its configuration |
| `bootloader` | a `disk` | `install_bios`: the loader's last stage on the boot partition, the first stages in the first sector of that disk; then its marker. No configuration: the menu names the initramfs and carries the command line, and `initramfs` makes both |
| `initramfs` | no `loader_config` | makes the measurement policy keys, writes the command line where the image builder reads it, builds the unified image |
| `initramfs` | a `loader_config` (the menu) | writes the preset that builds the initramfs alone, builds it, then puts the command line into the menu and the menu in place, twice: the file the loader reads and its spare |
| `secureboot` | `absent` | nothing, and no note: there is nothing the user could change |

The command line is put together by one function for both: the encrypted container, the root,
and `resume=` with the offset of the swap file that is on the disk.

The menu and its spare are written with `Files::replace`, so each is the old file or the new one
whenever the power goes, and only after the kernel and the initramfs they name are on the boot
partition with something in them. If one of the two is missing the step fails and says which,
and writes no menu. The kernel is not this step's to make: the package `linux` puts it on the
boot partition, which is mounted when the packages are installed.

## How a step knows it is done

| Steps | By |
|---|---|
| `partition` | the partition table on the disk has the planned geometry |
| `format` | the boot partition is FAT32 with its label, and the container has its label, which is set last |
| `mount` | every planned mount is in the mount table |
| `fstab`, `crypttab`, `keyboard`, `session`, `finish` | the file has exactly the content the step would write |
| `bootloader` | the loader is on the boot file system and its configuration has exactly the planned content. With a `disk`: its marker, the loader's last stage on the boot partition with something in it, and a first sector of the disk that starts something |
| `hwdrivers` | nothing to install, or its marker |
| `swapfile` | a finished swap file of the planned size is at its path |
| `initramfs` | its marker, the command line file and the image settings have exactly the content the step would write now, and the public key of the measurement policy is whole. With a menu: its marker, the kernel and the initramfs are there and not empty, and the menu and its spare have exactly the content the step would write now |
| `secureboot` | the signing keys are there, the loader carries the checksum of its configuration and a signature, the image carries a signature, and the firmware's platform key is this machine's; on firmware that was not in Setup Mode there is nothing to do |
| `unpack`, `locale`, `users`, `services`, `snapper` | a marker in the target holding the step's parameters, written after the programs ran |

An interrupted `unpack` is run again as a whole. When the package manager's lock is still in the
target, it was killed in the middle, and neither its record of installed packages nor the files
are trusted (a record may be half-written, a package recorded before its install script ran, a
file cut short): the step has the target emptied, on every file system mounted there, and the
packages go into an empty one. This holds while everything mounted in the target was made by
`format` of the same plan; a scenario that keeps an existing file system must exempt it.

The lock also undoes a finished `unpack`: `hwdrivers` installs packages after it, and a package
manager killed there leaves the same untrusted target. `unpack` is then not done, the target is
emptied, and every step after it finds its files gone and runs again.

`snapper` writes the `root` configuration itself instead of asking the snapshot tool to create
it: the tool would make its own subvolume inside the root, and the snapshots belong in the
`@snapshots` subvolume that `mount` already put at `/.snapshots`. It then takes the first
snapshot, unless the record of snapshot 1 is there from a run that died before the marker.

`swapfile` makes the file, in place of whatever is at its path: a half-made one, or one of
another size. `initramfs` asks the disk where that file starts and writes
`resume=UUID=<the btrfs> resume_offset=<pages>` into the command line built into the kernel
image. Nothing remembers the offset between the two: a file made again starts elsewhere, the
command line on the disk no longer matches, and `initramfs` is not done until the image is
built again. So an installation interrupted anywhere ends with the offset of the file that is
on the disk. Where the command line is in the menu, the same holds for the menu: it no longer
has the content the step would write, so the step runs again.

A step with a menu that is run again builds the initramfs again in place, also when a menu
from the earlier run already names it. That is an installation in progress, not a system in
use: nothing starts from the disk until the walk is over.

`initramfs` makes the key pair of the measurement policy (PCR 11) before it builds the image
and names it in `/etc/kernel/uki.conf`, so every image built on the machine, now and after a
kernel update, carries its signed measurements. The private key is
`/etc/systemd/tpm2-pcr-private-key.pem`, readable by root only. A pair whose public key is whole
is never made again: a disk key may be bound to it.

`secureboot`, on firmware that was in Setup Mode when the plan was made, goes in this order:
the machine's keys (`sbctl create-keys`, unless they are there or already in the firmware); the
loader — the checksum of its configuration first, then the signature, from a fresh copy when the
loader on the disk is signed for another configuration; the signature of the kernel image; and
last the keys into the firmware (`sbctl enroll-keys --microsoft`). The firmware checks
signatures from the next start after that, so at whatever call the step is interrupted, either
nothing is checked yet or everything is signed. Its `check` keeps no marker. An image built
again (another swap file, so another command line) has no signature, and the step signs it
without touching the keys; keys the firmware holds are never made again. If the firmware has
left Setup Mode with keys that are not this installation's, the step fails and says so instead
of enrolling. The TPM is not bound here: that is for the first start under Secure Boot. On
firmware that was not in Setup Mode the step does nothing and leaves a note for the summary.

`mount` is the one step that holds something: its `cleanup` unmounts the target and closes the
container.

## Check

```
cargo test -p install-jobs
cargo test -p install-engine --test installation   # a whole installation on the fake machine
```
