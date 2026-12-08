# rachi-testagent

The guest side of the VM test harness. It runs inside a test VM, listens on a virtio-serial
port and does what the host asks: runs commands, reads and writes files, powers the machine
off.

It gives whoever holds the port full control of the guest, so it is **never part of a release
image**. Test images carry it; that is the one recorded difference between the two.

## Protocol

JSON lines over the port `org.rachios.testagent`, defined in `rachi-vmtest` (`protocol`):
`ping`, `exec`, `read_file`, `write_file`, `poweroff`.

## Check

```
cargo test -p rachi-testagent
mise run vmtest
```
