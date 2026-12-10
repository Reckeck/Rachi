# install-engine

Runs the steps of an installation in order.

## What it does

- Asks each step whether its result is in place; skips it if so, runs it otherwise.
- Stops at the first failure, or between two steps when asked to cancel.
- Whatever the outcome, releases what the steps hold (mounts, open containers), last step
  first, so the disk can be taken away or the run repeated.
- Reports everything as `Event`s: a user interface draws progress from them, the log is them.

The engine keeps no record of progress. A resumed run is the same walk as a first one: the
steps that are done say so themselves.

## Check

```
cargo test -p install-engine
```

`tests/installation.rs` runs a whole installation against the fake machine, once started by
UEFI firmware and once by BIOS: the transcript of a clean run is a snapshot, and the run is
interrupted at every single call and resumed. On BIOS the resumed run has to end with what the
machine starts from in place: the loader, the kernel, the initramfs, and a menu and its spare
that name them with the offset of the swap file on the disk.
