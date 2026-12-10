# rachi-host

What `rachi` asks of the running system: run a command, read and write a file, rename. Code
written against it runs the same on a real machine and on a model of one.

## What is inside

| Part | For |
|---|---|
| `Host` | the trait: `run` a command that changes the system, `query` one that only reads; `read`, `exists`, `write_atomic`, `create_dir`, `remove`, `rename`, `exchange`, `sync`; `effective_uid`, `boot_id` |
| `Output` | a finished command: exit status, stdout, stderr; `checked` turns a non-zero status into an error |
| `HostError` | a request that was not carried out: what was asked and why it failed |
| `RealHost` | the machine itself; commands get the `C` locale, `exchange` is `renameat2` with `RENAME_EXCHANGE`, `sync` is `syncfs` |
| `FakeHost`, `FakeTree` | a machine in memory with a transcript |

## The fake

Every changing call adds one line to the transcript (`run: …`, `write: …`, `mkdir: …`,
`remove: …`, `rename: … -> …`, `exchange: … <-> …`, `sync: …`); reading calls add none.
`fail_on(prefix)` makes the next changing call whose line starts with the prefix fail without
effect, once: a power cut just before that call. Failing on each line of a clean run's
transcript in turn walks through every point where an operation can be interrupted.

Commands are answered by `reply(prefix, output)`, or by a `handle` closure that may also change
the files: that is how a model of a tool is put on the machine. A changing command nobody
answers succeeds and prints nothing; a reading one is an error, so a test cannot pass on output
it never scripted. A clone of a `FakeHost` is a second handle to the same machine. It is
single-threaded.

## Check

```
cargo test -p rachi-host
```

`RealHost` is tested in a temporary directory, without root: `exchange` there swaps two
ordinary directories. Whether it swaps two btrfs subvolumes, one of them mounted, is a
question for a VM, not for this crate.
