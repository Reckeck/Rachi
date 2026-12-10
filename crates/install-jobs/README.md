# install-jobs

The steps of an installation.

## What is inside

| Part | For |
|---|---|
| `Job` | one step: `check` says whether its result is in place, `run` does the work, `cleanup` releases what it holds |
| `Context` | what a step works with: the system, the secrets, where the target is mounted |
| `Secrets` | the disk passphrase and the password hashes, read once and never written |
| `jobs(plan)` | the steps that carry out a plan of `install-plan`, in its order |

## The rule of `check`

`check` is the only source of truth about whether a step is done. It looks at the disk, the
open containers, the mounts and the files of the target; it changes nothing and relies on no
record of earlier runs. Resuming an installation is walking the plan again and running the
steps whose `check` says "not done".

## How a step knows it is done

| Steps | By |
|---|---|
| `partition` | the partition table on the disk has the planned geometry |
| `format` | the boot partition is FAT32 with its label, and the container has its label, which is set last |
| `mount` | every planned mount is in the mount table |
| `fstab`, `crypttab`, `keyboard`, `session`, `finish` | the file has exactly the content the step would write |
| `bootloader` | the loader is on the boot file system and its configuration has exactly the planned content |
| `hwdrivers` | nothing to install, or its marker |
| `swapfile` | a finished swap file of the planned size is at its path |
| `initramfs` | its marker, and the command line file has exactly the content the step would write now |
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
on the disk.

`mount` is the one step that holds something: its `cleanup` unmounts the target and closes the
container.

## Check

```
cargo test -p install-jobs
cargo test -p install-engine --test installation   # a whole installation on the fake machine
```
