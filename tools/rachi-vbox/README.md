# rachi-vbox

Test machines in VirtualBox: create one from an image, drive it and look at it, from the
command line. It is a second place to try the system before it goes on real hardware. The
automated scenarios run on QEMU (`rachi-vmtest`); VirtualBox has other firmware, another
display adapter and a SATA disk, so it shows what QEMU does not.

It needs VirtualBox on the host (`VBoxManage` in `PATH`). Every command takes `--dry-run`, which
prints the `VBoxManage` commands and runs none of them, and `--json`.

> **Status:** run on VirtualBox 7.2.22 through a whole installation: live image, install on
> the machine's disk, boot from the disk with the passphrase typed in, niri session. Only
> `snapshot restore` and `delete` have not been run.

Starting a machine needs the VirtualBox kernel module: `sudo modprobe vboxdrv`.

## Use

```
export RACHI_VBOX_DIR=<where the machines live>      # may be an external drive

rachi-vbox create --image out/rachios-test.iso       # UEFI, 4 GiB, 4 CPUs, 64 GiB disk, 3D
rachi-vbox check --screenshot out/vbox-live.png      # boot, wait for the desktop, screenshot, power off
rachi-vbox start                                     # or look at it yourself
rachi-vbox snapshot take before-install
rachi-vbox image                                     # empty the drive: boot from the disk next
rachi-vbox start --headless
rachi-vbox type --file <passphrase file> --enter     # at the disk passphrase prompt
rachi-vbox screenshot out/vbox-installed.png
rachi-vbox console                                   # what the guest wrote to its serial port
rachi-vbox stop
rachi-vbox snapshot restore before-install           # and try again
rachi-vbox delete
```

| Command | Does |
|---|---|
| `create` | a machine with an empty disk; `--image`, `--memory-mb`, `--cpus`, `--disk-gb`, `--no-3d` |
| `image [<iso>]` | puts an image into the drive, or empties it |
| `start [--headless]`, `stop [--force]`, `status` | power |
| `check` | starts, waits until the console shows `--expect` (default: the graphical target), waits `--settle` seconds for the session to draw, takes `--screenshot`, powers off; exit code 4 when the text never comes |
| `screenshot <png>` | what is on the screen |
| `type [<text>] [--file <f>] [--enter]` | keyboard input; a passphrase goes in from a file, so it is never on a command line |
| `press <scancodes…>` | raw key presses for shortcuts, e.g. Super+T: `e0 5b 14 94 e0 db` |
| `console [--lines N]` | the tail of the serial console, kept in `<dir>/<name>/console.log` |
| `snapshot take\|restore\|list [<label>]` | snapshots of the whole machine |
| `delete` | removes the machine with its disk |

`--name` picks the machine (default `rachios-test`). In the guest the disk is a SATA SSD.

## Check

```
cargo test -p rachi-vbox
```
