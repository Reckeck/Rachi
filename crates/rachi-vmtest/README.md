# rachi-vmtest

The VM test harness: one interface to a test machine, whichever hypervisor runs it, and an
agent inside the guest. A scenario is an ordinary Rust test that boots something and asks the
guest what happened; `tools/rachi-vm` is the same interface as a command.

## What is inside

| Part | For |
|---|---|
| `Machine` | the interface: `start`, `power_off`, `cut_power`, `wait_off`, `eject_image`, `agent`, `console`, `screenshot`, `press`, `type_text`, `snapshot`, `restore`, `delete`, `plan` |
| `machine(hypervisor, spec)` | the factory: the one place that knows which adapters exist |
| `MachineSpec` | the machine, described once for every hypervisor: its firmware, one disk, optionally a second read-only one (`read_only_disk`: a raw host file, attached read-only, never copied or saved; QEMU gives it the serial `fixtures`, so the guest finds it at `Machine::guest_read_only_disk`, `/dev/disk/by-id/virtio-fixtures`; the VirtualBox adapter refuses to start with one, as it cannot attach a raw image read-only without a writable converted copy), a drive, memory, CPUs. `firmware` is a `FirmwareKind`: `Uefi`, `UefiSecureBoot` (QEMU only; VirtualBox gives plain UEFI) or `Bios` (SeaBIOS in QEMU). `QemuHost` holds what QEMU needs for it: the UEFI code and variable store files (none for the BIOS), and `volatile_disk`, which says the disk is a throw-away |
| `qemu_machine::QemuMachine` | adapter: a QEMU process driven over QMP, found again through its socket |
| `virtualbox::VirtualBoxMachine` | adapter: `VBoxManage` commands, behind the `Tool` trait so tests record them; the agent's channel is the second serial port, a socket `agent.sock` in the machine's folder |
| `keys` | key names shared by both, and their scancodes |
| `disk_prompt` | the disk passphrase prompt as the serial console shows it: `type_answer` types a passphrase and reads what became of it (`Opened`, `Refused`), `unlock` repeats a lost one within the tries the system gives and prints every repeat |
| `AgentClient` | the guest side: `ping`, `exec`, `read_file`, `write_file`, `poweroff` |
| `MachineConfig`, `Vm`, `Qmp` | the QEMU layer underneath: command line, process, protocol; the self-check boots a bare kernel with it |
| `protocol` | the JSON-lines protocol shared with `rachi-testagent`, and the names of the two ports it travels over |

A new hypervisor is a new adapter and one more arm in the factory; scenarios do not change.

## Scenarios

| Test | Checks |
|---|---|
| `tests/selfcheck.rs` | the harness itself: a kernel and an initramfs with the agent, on BIOS and UEFI; the guest also sees the read-only disk: its serial, `ro` set, its content, a write refused, the host file unchanged (the initramfs has no udev, so the by-id path itself is not looked at) |
| `tests/live.rs` | the live image boots to a niri session with a picture on the screen, on the firmware it was started with |
| `tests/install.rs` `install_erase_uefi` | the installer puts a system on an empty disk from the test answers; it boots from the disk to a niri session, on the planned subvolumes, with no failed unit |
| `tests/install.rs` `install_erase_bios` | on SeaBIOS, whatever the run is on: the table is the loader's partition, `RACHI_BOOT` and the root; with the image taken out the machine starts from its disk through Limine; the kernel and the initramfs are files on the vfat `/boot`; `/proc/cmdline` is the menu entry's line, the spare menu is the same file, `resume_offset` is the swap file's; the record says `firmware = "bios"`; `rachi state` (built from the working copy, `VMTEST_RACHI`) says the scheme is `bios` and `rachi doctor` has no critical finding |
| `tests/install.rs` `install_resume_bios_initramfs` | on SeaBIOS: the installer is killed while the initramfs is built, `--resume` skips what was done and finishes; the installed system installs the kernel package again (the hook writes both files on `/boot`, the menus are untouched) and starts again from its disk |
| `tests/install.rs` `install_hibernate_resume` | the swap file is as large as the memory and in use, the kernel was told to resume from where it starts; the machine hibernates, and after the passphrase it is the same boot with a process from before and the same session; on a machine without the 3D card (see Notes) |
| `tests/install.rs` `install_secure_boot` | on a Secure Boot build of OVMF in Setup Mode (`VMTEST_OVMF_SECBOOT_CODE`) the installer enrols the machine's keys; the installed system starts with Secure Boot on, its image carries the signed measurements, and an image changed after signing is not started |
| `tests/install.rs` `install_luks` | nothing but the boot partition is readable on the disk; a wrong passphrase does not open it, the right one does; the system's own journal records as many refusals as questions came again |
| `tests/install.rs` `install_resume_after_failure` | the package manager is killed in the middle of a package (after `VMTEST_KILL_AFTER` recorded ones, 30 by default); `--resume` finishes without partitioning or formatting again, and the system boots with every package whole |
| `tests/core.rs` `doctor_clean` | on a fresh installation `rachi doctor --json` is one document without a critical finding, for root and for a normal user; `rachi state --json` names the root `@`, a disk installation, no failed unit |
| `tests/core.rs` `doctor_fix_stray_image` | a file `rachios.efi.rollback-<id>` put on the boot partition (on BIOS: `vmlinuz-linux.rollback-<id>`) is found by doctor (`rollback.stray_image`) and removed by `doctor --fix`; the image the machine starts (on BIOS: the kernel, the initramfs and both menus) is byte for byte the same |
| `tests/core.rs` `tx_rollback_root` | a transaction creates, changes and deletes files in the root and writes to `/home` and `/var/log`; `rachi tx rollback` asks for a reboot and refuses changes until then; after the reboot the root is `@` with the old content, the files outside it are kept, the replaced root is a `@backup-*` with the changes, nothing is left half-way, and doctor does not call the snapshot gone back to an orphan; then a committed transaction leaves a pre/post pair, is taken back by its id and is listed as `rolled_back` before and after the second reboot, with both replaced roots kept. On BIOS the transaction also marks the initramfs (a file under `/etc/modprobe.d` and `mkinitcpio -P`): after the rollback, before and after the restart, the initramfs on `/boot` is without the mark, no side or temporary file is left, the menu and its spare copy are the same text and name the usual kernel and initramfs without a checksum, `/proc/cmdline` is the menu's line, and the kernel on the partition is the one whose modules the root holds |
| `tests/core.rs` `tx_rollback_other_kernel` | only with `VMTEST_OTHER_KERNEL=<package>`, a package `linux` of another version than the image's: a transaction installs it and is taken back at once, with no restart: the rollback works, the restart brings the snapshot's kernel with its own modules, doctor names the modules of the other kernel (`rollback.spare_modules`) and `doctor --fix` removes them; then the same transaction committed, a restart with the other kernel, the rollback by its id, and the bridge gone once the next transaction is closed. `tx_rollback_power_cut` gets the point `ExchangedKernelNotStarted` with the same variable: the cut after the exchange in the not-restarted state starts the new root with the installed kernel and its carried modules, `doctor --fix` completes, the next restart brings the snapshot's kernel |
| `tests/core.rs` `bios_loader_refuses_a_damaged_side_file` | BIOS only: the rollback is stopped after the menu was renamed, one byte of the side initramfs is changed and the power cut; the boot loader stops with its checksum message and no kernel starts (the picture goes to `VMTEST_SCREENSHOT_DIR`) |
| `tests/core.rs` `fs_contract_btrfs` | the contract tests of the snapshot trait (`rachi-snap`, `contract_btrfs`) pass as root on the guest's own snapper and btrfs, and leave no snapshot behind |
| `tests/core.rs` `tx_rollback_power_cut` | the power is cut while a rollback stands after one of four steps (the copy, the built image, the exchange of the roots, the renamed image; `VMTEST_CUT_POINTS` picks some): the system starts from `@`, `rachi doctor --fix` leaves wholly the old root (the transaction open, taken back again) or wholly the new one, and no second root, image or mount. On BIOS the points are `CopyMade`, `ImageBuilt` (the side initramfs), `SideWritten` (side kernel, initramfs and menu), `Exchanged`, `MenuRenamed`, `Finished` (usual names, side files gone, the replaced root not renamed yet) and, with `VMTEST_OTHER_KERNEL`, `KernelCopied` (the new kernel under its usual name, the old initramfs still under its own); at each the boot partition must show exactly the files of that point before the cut |
| `tests/core.rs` `tx_rollback_secure_boot` | installed in Setup Mode as `install_secure_boot`: after a rollback the machine starts with Secure Boot on and the old content, its image signed and with the signed measurements; a rollback to a snapshot without the machine's signing keys is refused and changes nothing |

The firmware is an axis, not a second set of scenarios: `VMTEST_FIRMWARE` (`uefi` by default,
`bios`, `uefi-secure-boot`) names what the machines of a run get (`tests/common`, `firmware`),
and a scenario that is about one firmware names it itself (`on_firmware`). `vmtest-live.sh`
starts the live image once per firmware of `VMTEST_FIRMWARES` (`uefi bios` by default; the
BIOS picture is `live_boots_rachios_bios.png`; empty for none) and runs the installations on
UEFI, but the two BIOS ones, which ask for SeaBIOS themselves (`live_machine_on`);
`VMTEST_INSTALL_FIRMWARE=bios` puts the others on SeaBIOS, which is how
`install_hibernate_resume` is run there. `vmtest-core.sh` runs on the firmware `VMTEST_FIRMWARE`
names: `tx_rollback_secure_boot` is left out on BIOS and
`bios_loader_refuses_a_damaged_side_file` on UEFI.

All are ignored by default: they need QEMU, firmware images and a guest. `scripts/vmtest.sh`
runs the self-check, `scripts/vmtest-live.sh <image.iso>` the live image and the
installations, `scripts/vmtest-core.sh <image.iso>` the scenarios of `tests/core.rs`, inside
the development container; a test filter may follow, and `VMTEST_INSTALLER=1` installs with
`rachi-install` built from the working copy instead of the one in the image. The installation
scenarios plant the guest agent in the installed system themselves, after the installer has
finished, so that they can ask it what happened; the installer knows nothing of it.

The scenarios of `tests/core.rs` do not install each for itself. The first one that needs a
machine installs it, plants the agent and saves the state as `installed`; the others go back
to that state (`tests/common`, `installed_machine`). `vmtest-core.sh` keeps the machines for
one run; with `VMTEST_INSTALLED=<directory>` they stay there, and a later run with the same
image starts from the saved state at once. There are three machines: `core`, `core-bios` for
a run on BIOS, and `core-secureboot` with the keys enrolled in its firmware. `rachi` is no package yet, so
`vmtest-core.sh` builds it (release) and a scenario puts it into the started system, as it
puts the contract test binary of `rachi-snap` there; `rachi` runs as the guest agent does, a
service of root without `HOME`.

`scripts/vmtest-pkg.sh <image.iso> <pkg-fixtures.img>` runs the scenarios of `tests/pkg.rs`: packages through
`rachi pkg`, its daemon as a unit of the user, the privileged helper and the real polkit. The guest has no network;
its packages come from the disk `scripts/pkg-fixtures.sh` makes, attached read only. The machine is called `pkg` and
is kept as those of `tests/core.rs` are.

| Scenario | Shows |
|---|---|
| `pkg_pacman_tx` | a package installed, updated and removed, each in a transaction; a dry run changes nothing; the helper ends by itself |
| `pkg_sync_idempotent` | a second `sync` changes nothing, with `--prune` too; only `--prune` removes |
| `polkit_pkg_denied` | nobody to ask: code 3 and nothing changed; in a terminal the password decides |
| `pkg_backend_crash_mid_install` | a backend process dies, the daemon goes on; the package manager is killed, the root is rolled back |
| `pkg_reboot_guard` | until the restart after a rollback neither `pacman` nor `rachi` changes packages |
| `pkg_module_disabled_sync` | a section of a module that is off is a warning; `--via` it is code 6, an unknown one 2 |
| `module_enable_tx` | the user's module without root; the system's only as root, taken back by a rollback |
| `pkg_all_backends` | `pacman`, `flatpak`, `mise` and `oci` each install and remove a package that works |

## Power cuts

`tx_rollback_power_cut` stops `rachi tx rollback` between two steps from outside; the product
has no switch for it.

| Point | How the rollback is stopped there |
|---|---|
| the copy of the snapshot is made | a stand-in for `btrfs` first in `PATH`: it runs the real command and never returns from `subvolume snapshot` |
| the image of the copy is built | the same for `chroot`, which runs `mkinitcpio` |
| the roots have changed names | a watcher made of bash built-ins reads `/proc/self/mountinfo` until the running root is called `/@.next`, then sends `SIGSTOP` |
| the new image has the first one's name | the watcher sees the second image on the boot partition and then sees it gone |
| BIOS: the side files are written | the watcher sees the side menu, the last of the three to be written |
| BIOS: the menu is renamed | the watcher sees the side menu and then sees it gone |
| BIOS: the kernel is copied | the watcher sees the temporary file of the write of the usual kernel and then sees it gone |
| BIOS: the usual names hold the pair | the watcher sees the side kernel, the last file to be removed, and then sees it gone |

A stand-in stops `rachi` exactly: it waits for a command that does not end, and the stand-in
syncs first, so the disk holds the state the point names. A watcher is as fast as a loop of
built-ins: the step in flight is over when the signal lands, the next one may have begun, so
the scenario looks at the disk (the running root's name, `@.next`, the images) and fails when
the rollback is not where it was to stop. The signal may also land before `rachi` has synced
the step it just made, and the cut then finds the disk one step back (seen once: the exchange
was lost and the system came up wholly old); the scenario therefore syncs in the guest before
it cuts at these two points. Steps that are system calls without a visible trace
of their own (the record written into the copy, the exchange before its `syncfs` returns, the
backup's name before its sync) cannot be held from outside.

`Machine::cut_power` kills the QEMU process, so QEMU writes nothing out: what the guest had
flushed is in the disk file, what it had not may be gone. `power_off` asks QEMU to quit, which
closes the disk in order and keeps even writes the guest never flushed; that is no power cut.

The scenarios' disks are thrown away with their machines and run with `cache=unsafe`
(`QemuHost::volatile_disk`): a flush of the guest reaches the host's page cache and is not
forced to the host's disk. With the default cache a guest on a busy host waited minutes for
one flush (`/efi` not mounted in 90 s, journald killed by its watchdog). For a power cut made
by killing QEMU this costs nothing: the page cache of the host outlives the process, and the
order of the guest's flushes is kept. It would cost the proof only if the host itself lost
power in the middle, and then the run is lost anyway. `rachi-vm` machines keep the default.

## Notes

A Wayland compositor in the guest needs `Graphics::Gl` to draw, and QEMU then needs a render
node on the host. QEMU cannot dump the screen of that card, so such scenarios take their
screenshot inside the guest. Only `tests/live.rs` looks at a picture and asks for the card;
the machines of the other scenarios have the plain one (`-display none`), where the session
starts and the compositor draws nothing.

The off-screen display of the 3D card is `-display dbus,p2p=yes,gl=on` with nobody connected,
not `egl-headless`. With `egl-headless` QEMU 11.1 crashes (SIGSEGV in Mesa, called from
`ui-opengl.so` while the display is torn down) on every exit that is not a kill: QMP `quit`,
SIGTERM, a guest that powers off; with or without the 3D card, with a hardware or a software
renderer. Every such exit left a core dump as large as the guest's memory in use. The D-Bus
display sets EGL up the same way and exits cleanly; firmware and console screens are still
dumped through QMP.

Two things of QEMU stand in the way of hibernation, and neither is the installed system's:

- Linux refuses to hibernate on the 3D card (`virtio_gpu`: "S4 not allowed when VIRGL is
  enabled"; `systemctl hibernate` fails and the machine stays up). A scenario that hibernates
  sets `MachineSpec::accelerated_3d = false`: the session starts, the compositor draws nothing.
- The board's watchdog (iTCO) reads as running although nothing started it. Linux adopts it
  and feeds it, a kernel restored from hibernation feeds it too late, and the machine is reset
  a moment after "hibernation exit" (QMP event `WATCHDOG`, action `reset`). Every QEMU machine
  here is therefore started with `-global ICH9-LPC.noreboot=on`: the watchdog cannot reset it.

The passphrase prompt on the serial console is not the keyboard's prompt. The installed system
asks on every console (`console=tty0 console=ttyS0`), each through a process of its own; a
scenario reads the serial one and types on the keyboard. Keys pressed before the keyboard's
side has taken its terminal are dropped, and what is left, with Enter, is refused as a wrong
passphrase: the journal says `Failed to activate with specified passphrase` and the question
comes again. The prompt is printed once for a question and never drawn again, so a second one
is always a refusal. `disk_prompt::unlock` therefore reads what became of what it typed and
types it again when it was refused or not answered, at most as often as the system asks
(three times), and prints a line starting with `repeat:` each time. Typing at
`Starting Cryptography Setup`, before any prompt, loses the passphrase every time; typing at
the prompt lost it once in a run of the `iso` workflow and in none of 34 local boots.

Waiting for the agent makes a new connection for every ping. A connection made before the
guest was ready may never be answered: one opened while the boot kernel was still loading a
hibernation image stayed silent, and a new one was answered at once.

## Check

```
cargo test -p rachi-vmtest          # unit tests, no VM
mise run vmtest                     # the self-check in a VM
```
