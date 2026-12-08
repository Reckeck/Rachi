# hwprobe

Facts about a machine, read out of text. Every function takes what a command printed or what a
file of the kernel holds and returns plain data; nothing here runs a command or opens a file.
The caller decides where the text comes from: fixtures in tests, the live system in the
installer (`install-sys`, `Real`).

## What is inside

| Part | Reads | Gives |
|---|---|---|
| `block_devices` | `lsblk --json --bytes --output NAME,PATH,TYPE,SIZE,ROTA,RM,MODEL,TRAN,FSTYPE,LABEL` | `BlockDevice`: size in bytes, rotating, removable, transport, what is nested in it |
| `partition_table` | `sfdisk --json <disk>` | `PartitionTable` with its `Partition`s, `gpt` or `dos` |
| `signature` | `blkid -o export <device>` | `Signature`: kind, label, identifier |
| `memory_bytes` | `/proc/meminfo` | the total memory |
| `cpu_vendor` | `/proc/cpuinfo` | `CpuVendor`: Intel or AMD, `None` for anything else |
| `pci_devices` | `lspci -mm -n` | `PciDevice`: class, vendor and device numbers |
| `pci_device` | one `uevent` file under `/sys/bus/pci/devices` | the same, for one device |
| `gpu_vendors` | the devices | `GpuVendor` of each display adapter (class `03xx`): Intel, AMD, NVIDIA; other makers, a virtual machine's adapter among them, are left out |
| `Hardware` | processor table and devices | what decides the hardware packages of an installation |

Columns `lsblk` was not asked for come out empty, and its flags are read both as booleans and
as the `"0"`/`"1"` older versions print. Text that is not what the tool prints is a `ParseError`
naming the tool.

Which packages a piece of hardware gets is not decided here: that is `install-plan`.

## Check

```
cargo test -p hwprobe
```

The tests read the files in `tests/fixtures`: outputs shaped like the real ones, of a laptop
with two display adapters, a desktop, a virtual machine. They are made up, not copied from a
machine.
