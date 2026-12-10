# install-sys

What the installer asks of the system. The steps of an installation talk to these traits
only, so they run the same against a real machine and against a model of one. This is a
platform crate: system paths and tool names live here, not in the steps.

## What is inside

| Part | For |
|---|---|
| `Probe`, `Disks`, `Crypt`, `Fs`, `Packages`, `Chroot`, `Files`, `Bootloader` | the traits, one per kind of request |
| `System` | all of them at once: what a step is given |
| `Real` | the system's own tools: `sfdisk`, `cryptsetup`, `mkfs`, `btrfs`, `mount`, `pacstrap`, `arch-chroot`; what they print and what the kernel's files hold is read by `hwprobe` |
| `Fake` | a model of a machine that records each changing call as a transcript line |
| `Swapfile` | a finished swap file as it lies on the disk: its size and where it starts, which is what the kernel resumes from; a file made again starts elsewhere, on `Fake` too |
| `TargetPaths` | where things are in the system being installed |
| `Secret` | a passphrase or hash that never reaches a log, a transcript or debug output |

## The fake

Files belong to the file system they were written to: unmounting hides them, formatting loses
them, a closed encrypted container hides what is inside. `fail_on` makes one chosen call fail,
which is how an interrupted installation is tested. A failed package installation leaves the
package manager's lock in the target, as a killed one does. `with_hardware` gives the machine a
processor and display adapters; without it there are none to install packages for.

## Check

```
cargo test -p install-sys
```

`Real` is tested here only for how it reads the tools' output. The tools themselves run in a
VM scenario: they need root and a disk.
