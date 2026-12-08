# rachi-testagent

The guest side of the VM test harness. It runs inside a test VM, listens on a virtio-serial
port (QEMU) or, where there is none, on the machine's second serial port (VirtualBox), and
does what the host asks: runs commands, reads and writes files, powers the machine off.

It gives whoever holds the port full control of the guest, so it is **never part of a release
image**. Test images carry it; that is the one recorded difference between the two.

## Protocol

JSON lines, defined in `rachi-vmtest` (`protocol`): `ping`, `exec`, `read_file`, `write_file`,
`poweroff`.

## Port

| Where | Port | Found by |
|---|---|---|
| QEMU | the virtio-serial port `org.rachios.testagent` | its name under `/sys/class/virtio-ports` |
| VirtualBox | `/dev/ttyS1`, the second serial port | no virtio port, and `/sys/class/tty/ttyS1/type` is not 0 |

The virtio port wins when both are there; `--port <path>` overrides the search. A serial line
is put into raw mode with `stty` first (`raw -echo clocal -hupcl -crtscts 115200`): no echo,
no rewriting of line ends, and no waiting for a carrier or for flow control that the other
side may never raise.

## Check

```
cargo test -p rachi-testagent
mise run vmtest
```
