# rachi-snap

Snapshots behind one trait. Callers are written against the trait and tested against the
in-memory implementation; only the `btrfs` module knows the tools of one file system. This is a
platform crate: system paths and tool names may appear here.

## What is inside

| Part | For |
|---|---|
| `SnapshotFs` | the trait: `module` (`fs.<id>`), `caps`, `configs`, `create`, `list`, `diff`, `delete`, `mount_ro`, `rollback`, `restore_files`, `usage`, `descent`, `settle`, `unsettled` (whether an interrupted rollback waits for `settle`; reads only, `false` unless an implementation says otherwise), `litter` and `sweep` (files a rollback left that no rollback owns: named, reading only, and removed; empty unless an implementation says otherwise), `spare_modules` (a directory of kernel modules a rollback carried over that nothing needs any more; reads only, `settle` removes it; `None` unless an implementation says otherwise) |
| the lock | `rollback` and `settle` are called by `rachi-tx` while it holds the lock of the system (`SystemPaths::lock_file`); an implementation takes no lock of its own, a second one on the same file would be refused |
| `ConfigId`, `SnapshotId` | what is snapshotted together (`root`, `home`) and one snapshot of it; an id is `<config>/<key>` in text and its key means something to the implementation only |
| `SnapKind`, `Snapshot`, `Meta` | single, pre or post; a listed snapshot with the other half of its pair; the text pairs kept with it (keys and values without `,` and `=`, so any implementation can store them) |
| `Change`, `Usage`, `MountPoint` | one difference between two snapshots, space in bytes, where a snapshot can be read |
| `Descent` | what `descent(config)` answers: for a listed snapshot, whether the content of the configuration still descends from it after every rollback (`Some(true)`, `Some(false)`) or that this cannot be told (`None`); see "What a rollback took out" |
| `RollbackOutcome`, `Settled` | `Applied` or `NeedsReboot`; what `settle` did with an interrupted rollback |
| `Timestamp` | a moment in UTC to the second, `2026-12-10T04:32:29Z` in text; built on `std` alone |
| `caps` | the `rachi-caps` crate, re-exported for callers that ask about one capability |
| `errors` | the error ids of the crate (`snapshot.unknown`, exit code 2) for the catalogue of a binary |
| `MemSnapshotFs` | snapshots of file trees kept in memory, for the tests of every caller |
| `contract` | the cases every implementation must pass: `CASES` by name, `run_all`, and the `Fixture` an implementation is put behind |
| `btrfs::Btrfs` | the implementation on btrfs: snapshots through the snapper command behind a `Host`, the rollback of the root by an exchange of two subvolume names |
| `btrfs::RollbackRecord`, `btrfs::EarlierRollback`, `btrfs::errors` | the record a rollback leaves in the new root (`rollback.json`); the ids `rollback.refused` and `rollback.interrupted` (both exit code 1) for the catalogue of a binary |
| `btrfs::boot` | the boot side of a rollback behind one trait, `BootSwitch` (`prepare`, `commit`, `finish`, `discard`, `state`): `UkiSwitch`, the switch of a unified kernel image that the rollback uses, and `PairSwitch`, the switch of a kernel and an initramfs through the configuration of the boot loader; see "The boot switch" |
| `btrfs::model::Machine` | a model of an installed machine on a `FakeHost` (snapper, subvolumes, mounts, kernel image, signing, restart) for the tests of `Btrfs` |

## The implementation in memory

`MemSnapshotFs::new()` has one configuration, `root`; `with_config` adds another. A test writes
the live tree with `write` and `remove` and looks at it with `read`. It differs from an
implementation on a disk on purpose: it declares neither `snapshot.send` nor
`snapshot.file_restore`, and its rollback is `Applied` at once. `with_caps` declares another set,
for callers with a branch for each answer.

Every changing call adds a line to `transcript()` (`create root pre`, `create root post of
root/1`, `delete root/1`, `rollback root/1`, `restore_files home/1: 2 files`, `settle`). `interrupt_rollback()` leaves it
as after an interrupted rollback, which `settle` then discards. `dump()` and `restore(document)`
carry the trees and the snapshots as one JSON document between two runs of a development tool
(`rachi --fs mem`). `fail_on(prefix)`
makes the next changing call whose line starts with the prefix fail without effect, once: the
caller was interrupted just before that call.

## The contract

`contract::CASES` are the cases of the trait: listing, pairs of pre and post, `meta` kept or
refused whole, `diff`, `delete`, unknown ids and configurations (`snapshot.unknown`), `mount_ro`,
`restore_files` in both branches of `caps`, `usage`, `settle` twice, the descent from a snapshot
just taken, and the rollback last (the content comes back; it descends from the snapshot it
went back to, not from one taken after it, before and after the restart; a snapshot taken
afterwards is in it again). A
`Fixture` gives a case the implementation, the configuration to snapshot, a directory of live
files of its own, the rollback outcome this implementation is expected to give and a `reboot`
for the outcome that needs one. A case does not assume an empty list, looks only at its own
files and deletes its snapshots, so the same cases can run on an installed system.

`tests/contract_mem.rs` runs them on `MemSnapshotFs`: without file restore, with every
capability, on a second configuration, and all in a row on a system that already has a snapshot.

## On btrfs

`Btrfs::new(host, paths)` declares all four capabilities and is `fs.btrfs`. Every call is one
snapper command, run as `snapper --no-dbus --utc`: reading ones through `Host::query`, changing
ones through `Host::run`, so they are in the transcript of a `FakeHost`.

| Call | Command |
|---|---|
| `configs` | `--jsonout list-configs` |
| `list` | `--jsonout -c <config> list`; number 0, the running system, is left out |
| `create` | `-c <config> create --type single\|pre\|post [--pre-number N] --print-number --description … [--userdata k=v,…]`; no cleanup algorithm, so snapper deletes none of these on its own |
| `delete` | `-c <config> delete N` |
| `diff` | `-c <config> status A..B`: `+` created, `-` deleted, anything else modified |
| `restore_files` | `-c <config> undochange N..0 <files>`; with no file named nothing is run, snapper would undo every change |
| `usage` | sizes from `list`, `SPACE_LIMIT` from `--jsonout -c <config> get-config`, size and free space from `df -B1 --output=size,used,avail` of the snapshots directory |
| `mount_ro` | no command: the path `<subvolume>/.snapshots/N/snapshot`, read-only as snapper made it |
| `rollback`, `settle` | see "Rolling the root back" |

A refusal of snapper is told by its one line on stderr: `Config '…' not found.` and `Snapshot
'…' not found.` become `snapshot.unknown`, anything else `internal.error` with the command.
To a normal user snapper never says that rights are missing: `list-configs` exits 0 with no
configuration and a complaint on stderr, every `-c root …` is `Config 'root' not found.`
(fixtures `user-*`). Both become `auth.required` (3) when the caller is not root and the
configuration's file exists; a configuration without a file stays `snapshot.unknown`.
The key of a `SnapshotId` here is snapper's number.

`tests/fixtures/snapper` holds what snapper 0.13.2 printed in a test machine; its README says
which file is which, and which one is written by hand. Not checked on a real system yet:
the paths `status` prints for a configuration other than `root`.

## Rolling the root back

`rollback` works for the configuration `root` only and answers `NeedsReboot`. `T` is the top
level of the file system, mounted privately at `/run/rachi/top-level`; `X` is the id of the
rollback (the time in hexadecimal). The caller holds the lock; none is taken here.

| # | Step | A power cut after it leaves | `settle` then |
|---|---|---|---|
| 0 | root only; the snapshot exists; not booted from a snapshot; `settle`; no reboot pending; the running root is `@`; the checks below. Only reads | nothing | — |
| 1 | mount `T` | nothing | — |
| 2 | `btrfs subvolume snapshot /.snapshots/N/snapshot T/@.next` | a copy without a record | renames it to `@backup-unknown-<time>`; never deletes it |
| 3 | write `var/lib/rachi/rollback.json` into the copy; remove the open transaction's file from it | a copy with its record | deletes the copy (`btrfs subvolume delete --recursive`) |
| 4 | bind the copy to `/run/rachi/next-root` with `/proc`, `/sys` (ro), `/dev`, `/tmp`, the boot partition; `chroot … mkinitcpio -k <kernel of the preset> -U <image>.rollback-X`; unmount; with Secure Boot make sure the image is signed; flush the image | the copy and a side image | removes the image, then the copy |
| 5 | copy the modules of the kernel that lies on the boot partition from the root being left into the copy if it lacks them (`cp -a --reflink=always`); flush | the same | the same |
| 6 | **exchange `T/@` and `T/@.next`**, then flush (two calls) | before the flush: as after 5. After it: the snapshot is the root, started by the old image | completes: steps 7 and 8 |
| 7 | rename the side image to the image the boot loader starts, then flush (two calls) | new root, new image, the old root still named `@.next` | step 8 |
| 8 | rename `T/@.next` to `T/@backup-<UTC>-X`, flush | everything in place | — |
| 9 | unmount `T`, write `/run/rachi/reboot-pending` | — | writes the flag when the running root is a backup |

A failure before the exchange undoes what was done (mounts, side image, copy) and returns the
error; the running system is as before. A failure after it returns `rollback.interrupted` and the
next `settle` completes the rollback. `rollback.refused` (detail `reason`: `snapshot_boot`,
`reboot_pending`, `kernel_unreadable`, `modules_missing`, `image_unknown`, `loader_config`, `boot_space`,
`secure_boot`, `measurement_keys`) means a check of step 0 did not hold and nothing was changed.

The table is the order on a system that starts a unified kernel image. The kernel preset of
the running system tells the layout (`rachi_boot::BootLayout::from_preset`), the layout tells
which boot switch does steps 4 and 7 (see "The boot switch") and which checks of step 0 apply:

| Check of step 0 | Unified image (UEFI) | Kernel and initramfs (BIOS) |
|---|---|---|
| `image_unknown` | the preset builds neither kind; the snapshot's preset builds another image; the image is not there or not on a partition of its own | the same for the pair, and: the preset builds its initramfs elsewhere than `/boot/initramfs-linux.img`; the snapshot does not hold exactly one kernel of the package `linux` (a directory `usr/lib/modules/<version>` with `vmlinuz` and `pkgbase` = `linux`; the directory an earlier rollback carried over, named in the snapshot's own record, does not count) |
| `kernel_unreadable` | the release of the kernel in the image the firmware starts cannot be read: neither its `.uname` section nor the header of the kernel in its `.linux` section gives one (`btrfs::boot::image_kernel_version`) | the header of `vmlinuz-linux` on the partition gives none (`btrfs::boot::kernel_version`: the mark `HdrS` and the field `kernel_version` of the x86 boot protocol) |
| `modules_missing` | neither the snapshot nor the running root holds `usr/lib/modules/<that release>` | the same |
| `loader_config` | — | the main `limine.conf` is not exactly what this system writes, or names another pair (`PairSwitch::config_refusal`) |
| `boot_space` | free room below 5/4 of the present image | free room below `btrfs::boot::pair_room`: the kernel of the snapshot + 5/4 of the present initramfs + the configuration (the side files), plus the largest of the three once more (the temporary copy `finish` writes before each rename), plus 1 MiB for rounding |
| `secure_boot` | with the capability `boot.secureboot` of the layout | never: the layout has no such capability, keys in the root decide nothing |
| `measurement_keys` | with the capability `boot.tpm` | never |

Step 5 bridges one start. A power cut between the exchange (6) and the switch of the boot
loader (7) starts the new root with the kernel that lies on the boot partition at that moment.
That is not always the kernel that runs: after an update of the kernel package and before a
restart, which is when a rollback is wanted most, the partition holds the new kernel and the
root holds only its modules. So the release is read from the file on the partition, never
taken from `uname -r`, and its modules are copied from the root being left unless the snapshot
has them itself. The rollback needs nothing of the running kernel's modules directory: the
image builder runs in the copy with the copy's kernel and modules.

On a pair system step 4 is `PairSwitch::prepare` (the image builder gets the version of the
snapshot's kernel and `-g`), step 7 is `commit` followed by `finish`, and the record carries
`"scheme": "bios"`. The transcript is `tests/snapshots/rollback_bios__…`.

`settle` needs root. It unmounts what a killed run left mounted, asks `btrfs subvolume list`
whether a top-level `@.next` exists, and only then mounts `T`. It tells the two halves of a
rollback apart by the records: the record of a rollback names the id found in the root it
replaces (`previous`). A record that is there but cannot be read (damaged, of a newer
`schema` than this version writes, or with an `id` that is not a hexadecimal number: the id
goes into file names on the boot partition) is not "no record": it decides nothing. `@` whose record
names `@.next`'s id and whose backup does not exist yet is a rollback past the exchange: it is
completed (`Finished`). `@.next` is deleted (`Discarded`) only when all of this holds: its
record can be read and names `@`'s id; `@`'s record can be read or is certainly absent; btrfs
made `@.next` after `@` (the greater subvolume number in `btrfs subvolume list`: a root a person
used is older than the copy that replaced it, whatever the records say); it is not the running
root. Anything else is never deleted: it is renamed to `@backup-unknown-<time>`, or, when it is
the running root, left alone with `rollback.interrupted`. With nothing half done, `settle` removes
the modules directory a rollback copied — exactly the directory the record of the running root
names, and only when it is one directory under `usr/lib/modules` and not that of the running
kernel — and clears the field. `spare_modules` names that directory, reading only, from the
moment `settle` would remove it: the new root has started (no restart is waited for), another
kernel than theirs runs, no rollback is half done; `rachi-doctor` reports it as
`rollback.spare_modules`.

`unsettled` answers whether `settle` has something to do, reading only (`findmnt`, `btrfs
subvolume list`). Without root the subvolumes cannot be listed, so only a running root that
still has the name `@.next` is seen.

`litter` names the side images `<image>.rollback-<hexadecimal id>` beside the kernel image the
preset of the running root names, and only while no side subvolume `@.next` exists. With
`@.next` a rollback is half done and its image is `settle`'s to rename or delete; without it
nothing looks at a side image again — a finished rollback renamed its own, a discarded one
deleted its own, a new one takes a new name. What is left was written by an image builder that
outlived a killed `rachi` (the copy was already discarded when it finished), or stayed when
`settle` kept a copy whose record nobody could read. `sweep` needs root, looks again and removes
exactly those files; the caller (`rachi-tx`) holds the lock, so no rollback runs meanwhile.
Without root `@.next` cannot be seen: a normal user may be told of an image a running rollback
still builds, and cannot remove it. On the model only; no builder was made to outlive its
`rachi` on a real system.

### The boot switch

`btrfs::boot::BootSwitch` is what a rollback asks of the boot partition: `prepare` builds the
new generation under side names and leaves what the boot loader starts alone; `commit` makes
the boot loader start it with one rename; `finish` gives it the usual names; `discard` removes
what `prepare` made and refuses once the boot loader starts it; `state` reads how far it got
(`Settled`, `Prepared`, `Committed`, `Leftovers`, `Lost`: the main configuration is gone).
The caller exchanges the root between `prepare` and `commit`. Every step looks before it acts,
so an interrupted one is called again.

`UkiSwitch` is the switch of a unified kernel image and the one `rollback` and `settle` use:
`prepare` is step 4 of the table above (the build inside the copy, the signature, the flush),
`commit` the rename of step 7, `finish` nothing, `discard` the removal of the side image. The
calls and their order are the ones the rollback made before the seam existed: the transcript
snapshot of the rollback did not move, and `tests/boot_uki.rs` finds the calls of `prepare` and
of `commit` in it as they are.

`PairSwitch` is the switch for a system that starts a kernel and an initramfs named in
`limine.conf`: the layout of an installation on BIOS (`rachi_boot::BootLayout`). `X` is the id
of the rollback, the files are on the boot partition.

| Step | Calls | A power cut before any of them leaves |
|---|---|---|
| `prepare` | reads the kernel of the copy (`usr/lib/modules/<kernel>/vmlinuz`) and the main configuration, and stops before any change when the configuration is not exactly what `rachi_boot::limine::render` writes or names another pair; `chroot … mkinitcpio -k <kernel> -g <initramfs>.rollback-X` in the copy (the mounts of the UEFI build); writes `vmlinuz-linux.rollback-X` (temporary file, flush, rename); flushes the initramfs; `b2sum` of both; writes `limine/limine.conf.rollback-X`: the main configuration with its entry pointed at the side pair, each file with its BLAKE2B checksum | the old pair, started by the untouched main configuration; side files nothing names |
| `commit` | renames `limine/limine.conf.rollback-X` to `limine/limine.conf`, flushes | before the rename the old pair, after it the side pair, whole and checked by the boot loader |
| `finish` | writes the side kernel and the side initramfs over the usual names (each: temporary file, flush, rename; skipped when equal); writes the main configuration for the usual names, without checksums; writes the spare configuration (`limine.conf` at the root of the partition) when it differs; removes the side files; flushes | the main configuration names the side pair until the usual pair is whole, and the side pair is removed only after the main configuration stopped naming it |
| `discard` | writes the main configuration from the spare one if it is gone; removes the side configuration first, then the side initramfs and kernel; flushes | the old pair |

A main configuration that is gone after the commit (the boot loader then reads the spare one,
which names the usual pair) is first written again by `finish` for the side pair, with fresh
checksums, when both side files are there; only then are the usual files replaced, so no cut
in between starts a kernel with the initramfs of another. The side pair still gets the usual
names: `prepare` returns only when that pair is whole and flushed.

`btrfs::boot::embedded_command_line(image)` reads the kernel command line a unified kernel
image carries (its `.cmdline` section; `None` for a file that is not such an image), for
`rachi-doctor`; `image_carrying(command_line)` makes a small image for the model of a test.
Both were tried on each other only, never on an image a real builder made.

`rollback` uses `PairSwitch` on a system whose preset builds an initramfs and no unified
image. `settle` completes it like the other one while `@.next` is there (`commit`, `finish`,
then the backup name: `finish` comes before the rename of `@.next`, so a cut between `commit`
and `finish` leaves `@.next` and is found). With `@.next` gone it still asks the switch of the
running root's record for its state (`SwitchState`) and calls `finish` when the boot loader
starts the side names (`Committed`), side files nothing names lie there (`Leftovers`) or the
main configuration is gone (`Lost`): the boot partition may have lost what the last steps
wrote. `Prepared` without `@.next` is left alone; its files are litter.

Litter (`SnapshotFs::litter`, `sweep`) on a pair system is every `vmlinuz-linux.rollback-<id>`,
`initramfs-linux.img.rollback-<id>` and `limine/limine.conf.rollback-<id>` while no rollback is
half done, except a file the main or the spare configuration names. `rachi-doctor` reports
them as `rollback.stray_image` and removes them; it has no finding of its own for them, so no
file is named twice.

The switch alone was run on the model (`tests/boot_pair.rs`): the transcript, a failure
before every changing call of the whole order with the completion or the discard after it, two
failures in a row while completing and while discarding, a lost main configuration. After
every failure the configuration the boot loader would read (the main one, the spare one when
the main one is gone) names two files that exist and, where it gives checksums, have them. The
whole rollback was run on the model too (`tests/rollback_bios.rs`) and in a VM with SeaBIOS: the
order with a power cut at eight points, the image builder with `-g` inside the copy, `pkgbase` as
the mark of the snapshot's kernel, `b2sum` against the checksum Limine computes. Limine stops on a
file with a wrong checksum and tries no other entry. The model makes every call whole or not at
all; never run for real: a write torn inside one call on FAT, the spare configuration after the
main one was lost, a boot loader that reads a main configuration that is damaged rather than
gone. Known gap: a main configuration
lost a second time, inside `finish` between the two copies, leaves the spare configuration
naming a new kernel with the old initramfs.

`rollback.json` (`RollbackRecord`): `schema`, `id`, `snapshot`, `previous`, `backup`, `image`,
`created`, `modules_copy`, `after`, `earlier`, and `scheme` (`"bios"`; left out for UEFI, and a
record without it is read as UEFI, so records written before the field stay readable). `Btrfs::last_rollback()` reads the one of the
running root. The reboot flag (`/run/rachi/reboot-pending`) holds a copy of the record of the
rollback that waits for the restart: the record itself lies in the new root, which nothing can
read while the replaced root runs. A flag written by `settle` for a root it cannot name is empty.

### What a rollback took out

`descent(config)` says for every listed snapshot whether the content still descends from the
state it holds. A rollback to snapshot N takes out everything that came after N; a later
rollback to a snapshot taken in between brings part of it back. `rachi-tx` asks this about the
post snapshot of a committed transaction. The answer is computed in one place
(`src/lineage.rs`) from numbers both implementations have: the order their snapshots were taken
in, and for every rollback the snapshot it went back to and the newest snapshot there was then.

- `MemSnapshotFs` keeps every rollback in its state (and in `dump()`); it always knows.
- `Btrfs` reads the record of the root — the copy in the reboot flag while a rollback waits for
  its restart, else `rollback.json` of the running root. `after` is the number of the newest
  snapshot of the root when the rollback was planned; `earlier` is the list of all rollbacks
  before it (`snapshot`, `after`), copied from the record of the root it replaced. No root needs
  to be mounted and no backup has to survive: the one record tells the whole chain.
  Configurations other than the root are never rolled back whole: all their snapshots are in.

Where it ends, and the answer is `None` (unknown), never a guess:

- the record cannot be read (damaged, a newer `schema`), or the flag is there without a record:
  nothing is known;
- the record was written before `after` and `earlier` existed: its own rollback is placed by its
  time (a snapshot of the same second counts as before it: nothing takes a transaction's
  snapshot between the planning of a rollback and the restart), and when it names a `previous`
  rollback the chain before it is unknown — then only its own snapshot and what came after it
  are certain;
- the replaced root's record could not be read when a rollback was made: `earlier` is `null`
  and stays so in every later record;
- a list that cannot have happened (a rollback to a snapshot newer than `after`, `after` going
  backwards) decides nothing.

Not covered: snapshots taken between a rollback and its restart are snapshots of the replaced
root but count as taken in the new one (`rachi-tx` takes none then; a timeline snapshot could
be); a root exchanged by hand leaves no record; snapper gives the number of a deleted newest
snapshot to the next one, and the records know snapshots by number.

### Secure Boot

The machine counts as set up for Secure Boot when the running root has a signing certificate
(`/var/lib/sbctl/keys/db/db.pem`), or the firmware enforces Secure Boot, or the running image
carries a signature. Then, before anything is copied: the running root must have the
certificate, and the snapshot must hold the same one (its hooks sign every image the new root
builds later). `/etc/systemd/tpm2-pcr-public-key.pem` of the snapshot must equal the running
one when the running system has it. After the image is built it must carry a signature that
names the machine's certificate: the hook of sbctl signs it during the build when the copy has
the keys; if it did not, `sbctl sign <side image>` is run on the running system and the image
is read again. Without the signature the rollback stops before the exchange and cleans up.
The check reads the certificate table of the EFI program (`sbctl verify` exits 0 for an
unsigned file); it shows whose signature is there, not that the firmware accepts it.

### What was run for real

The tests here run on `btrfs::model::Machine`. `scripts/vmtest-core.sh` runs the same code on an
installed system in a VM: a rollback of an open and of a closed transaction with a restart after
each, the contract, a power cut after the copy, after the image, after the exchange and after
the renaming of the image, a rollback right after a kernel update without a restart and one
after it (`tx_rollback_other_kernel`, a second kernel package), a cut after the exchange in
that state, a rollback under a firmware that enforces Secure Boot, and the
refusal of a snapshot without the machine's keys. Never run for real: an image builder that outlives its `rachi`, hibernation
after a rollback, a torn write on the boot partition, a power cut of real hardware.

## The model and the contract on btrfs

`btrfs::model::Machine::installed()` is a machine as the installer leaves it. Its snapper
answers the commands of `Btrfs` with the output of the real one (the unit tests of the model
compare it with the fixtures: the list of a fresh installation byte for byte, the lines of
`status`, every refusal with its exit code). Its `reboot()` fails with the reason when the
machine would not come up: no subvolume `@`, no image, an image the firmware refuses, a root
without the modules of the image's kernel. `Machine::installed_on(BootScheme::Bios)` is the
same machine with the boot partition at `boot`: there `reboot()` reads the main `limine.conf`,
the spare one only when the main one is gone, and fails when a named file is missing, has
another checksum than named, or the initramfs was built for another kernel.

`tests/rollback.rs`: the transcript of a clean rollback (snapshot file); a power cut before
every changing call, then restart, `settle`, a repeated rollback — the machine starts, no
subvolume that was there is lost, the result equals a clean rollback — on a fresh root, on a
root rolled back before, with another kernel version, with Secure Boot; one failed call at a
time; the Secure Boot refusals; the modules copy and its removal.

`tests/boot_uki.rs`, `tests/boot_pair.rs`: the two switches (see "The boot switch").
`tests/rollback_kernel_not_started.rs`: a kernel updated and not started yet, on both layouts:
the rollback works, the modules carried over are those of the kernel on the partition, a cut
right after the exchange starts the new root with that kernel, `spare_modules` names the
directory only once the new root runs another kernel; the refusals `kernel_unreadable` and
`modules_missing`. The cut before every changing call in that state is in `tests/rollback.rs`
and `tests/rollback_bios.rs`.

`tests/rollback_bios.rs`: the rollback on the BIOS machine of the model. The transcript of a
clean rollback; a power cut before every changing call, then restart, `settle`, a repeated
rollback (fresh root, another kernel in the snapshot, a root rolled back before); a second cut
at every changing call of the `settle` that follows a first cut; the main configuration lost
at a cut; `finish` owed with `@.next` already renamed; litter; the refusals (`boot_space`,
`loader_config`, `image_unknown`); keys of Secure Boot and measurements deciding nothing.
After every cut the machine must start, which is the invariant "the main or the spare
configuration names a whole pair whose modules are in the root that starts".

`tests/contract_btrfs.rs` runs the contract on the model. The same file has an ignored test
for a real system; it takes and deletes snapshots of the root and writes under
`/var/lib/rachi-contract`, so run it in a test machine only, as root:

```
RACHI_SNAP_CONTRACT_REAL=1 cargo test -p rachi-snap --test contract_btrfs -- --ignored
```

It runs every case but the rollback, which needs a restart between the call and the look at
its result.

## Check

```
cargo test -p rachi-snap
```
