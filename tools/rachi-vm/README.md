# rachi-vm

Test machines in QEMU or VirtualBox, through one set of commands: start a machine from an
image, drive it, look at it. It is the only tool for virtual machines in the repository.

```
rachi-vm --hypervisor qemu|virtualbox --dir <machines> <command>
```

| Command | Does |
|---|---|
| `start [--image <iso>] [--read-only-disk <raw>] [--window] [--memory-mb --cpus --disk-gb]` | starts the machine; it and its disk are made first if they are missing |
| `stop` | cuts the power |
| `status` | says whether it is running |
| `eject` | takes the image out of the drive: the next start boots the disk |
| `screenshot <file>` | saves the screen as a PNG |
| `press <key>...` | presses keys together, by name: `meta_l t` |
| `type [<text>] [--file <file>] [--enter]` | types on the keyboard; `--file` for passphrases |
| `console [--lines <n>]` | the last lines of the guest's serial console |
| `wait --expect <text> [--seconds <n>]` | waits until the console has printed the text |
| `exec -- <command>...` | runs a command in the guest through its agent (test images) |
| `put <file> <guest-path> [--mode <octal>]`, `get <guest-path> <file>` | copies a file into or out of the guest through its agent (test images) |
| `snapshot <label>`, `restore <label>` | saves the machine's state, goes back to it |
| `check [--expect --seconds --settle --screenshot --keep-running]` | start, wait, screenshot, power off |
| `delete` | removes the machine with its disk |
| `schema errors\|output` | the JSON Schemas |

`--hypervisor` (or `RACHI_VM_HYPERVISOR`) defaults to `qemu`; `--dir` (or `RACHI_VM_DIR`) is
where the machines live, each in `<dir>/<name>/`; `--name` defaults to `rachios-test`.
`--json` and `--dry-run` work as in every tool; a dry run of `start` lists the hypervisor's
own commands.

`--firmware uefi|uefi-secure-boot|bios` (or `RACHI_VM_FIRMWARE`, `uefi` by default) says what
starts the machine. The machine keeps the firmware it was first started with (the file
`firmware` in its folder, written when `start` or `check` has run): a later command need not
say it, and a contradicting `--firmware` is refused (`vm.firmware_mismatch`); delete the
machine to make it again. `bios` is
SeaBIOS in QEMU and the legacy BIOS in VirtualBox; `uefi-secure-boot` is QEMU's Secure Boot
build of OVMF, in Setup Mode on a new machine, and plain UEFI in VirtualBox.

`--read-only-disk <raw-image>` (on `start` and `check`) attaches a raw image file of the host
as a second disk, read-only: the hypervisor never writes it, nothing copies it, snapshots
leave it out and `delete` leaves the file. The first disk stays the one the machine boots from
and keeps its path. QEMU only: its path in the guest is `/dev/disk/by-id/virtio-fixtures`
(the output's `guest_read_only_disk`), whatever the order of the disks. A missing file is an
error before anything is made. QEMU machines remember the image (the file `read-only-disk` in
the machine's folder), so a later `start` without the option attaches it again. VirtualBox
refuses (`vm.unsupported`): it cannot attach a raw image read-only without converting it into
a medium of its own, a copy that can be written; a `--dry-run` there does not show the refusal.

## How it is built

The tool is wiring. A machine is `rachi_vmtest::Machine`; the factory `rachi_vmtest::machine`
makes the adapter for the hypervisor that was asked for, and nothing here knows which one it
got. See [`crates/rachi-vmtest`](../../crates/rachi-vmtest/README.md).

## The two hypervisors

| | QEMU | VirtualBox |
|---|---|---|
| Runs | in the development container: `scripts/vm.sh <arguments>` or `mise run vm -- <arguments>` | on the host, directly |
| Needs | for UEFI, `--firmware-dir` / `RACHI_VM_FIRMWARE_DIR` (the launcher sets it); nothing for `--firmware bios` | VirtualBox installed, `vboxdrv` loaded |
| Guest disk | `/dev/disk/by-id/virtio-target` | `/dev/sda` |
| `--read-only-disk` | `/dev/disk/by-id/virtio-fixtures` | refused |
| `exec`, `put`, `get` | yes, on images built with the test agent; over virtio-serial | yes, on images built with the test agent; over the second serial port (`agent.sock` in the machine's folder), one client at a time |
| `screenshot` | firmware and console screens; a compositor's picture is taken in the guest | yes |
| `snapshot` | machine must be off | any time |

> **Status:** both sides were run for real. VirtualBox 7.2.22, an installed system: restore a
> snapshot, eject, start, wait for the passphrase prompt, type it, open a terminal, screenshot,
> stop, snapshot. QEMU in the container: a clean installation through `exec`, then eject, boot
> from the disk, the passphrase typed, the login prompt; snapshot, restore, delete. VirtualBox,
> the live image with the agent started by hand: `exec`, `put`, `get` (a 300 kB file came back
> identical). QEMU, `--firmware bios`: `start` on an empty disk, the screenshot shows SeaBIOS
> with "No bootable device"; `stop`, `snapshot`, `restore`, `delete`. VirtualBox, a test image built with the serial-port agent (the `iso` workflow's):
> `start --image`, and `exec -- uname -r` is answered by the image's own agent service 14 s
> later with nothing done by hand; `delete`. Not run: `--window` on QEMU through the launcher,
> `--firmware bios` on VirtualBox.

## Check

```
cargo test -p rachi-vm
```
