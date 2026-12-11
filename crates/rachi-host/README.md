# rachi-host

What `rachi` asks of the running system: run a command, read and write a file, rename. Code
written against it runs the same on a real machine and on a model of one.

## What is inside

| Part | For |
|---|---|
| `Host` | the trait: `run` a command that changes the system, `query` one that only reads; `read`, `exists`, `list` (the names in a directory), `lock`, `write_atomic`, `create_dir`, `remove`, `rename`, `exchange`, `sync`; `effective_uid`, `boot_id` |
| `FileLock` | an exclusive lock on a file (`flock`), taken without waiting: `lock` answers `None` when somebody else holds it; released when the value is dropped or the process ends |
| `Output` | a finished command: exit status, stdout, stderr; `checked` turns a non-zero status into an error |
| `Watch`, `Host::follow` | a command that is watched: whole lines (`\n` or `\r` ends one) reach `Watch::line` as they are printed; when `Watch::cancelled` turns true the process group gets SIGINT once and the command is waited for, never killed, with no timeout on silence; after the command exits the pipes are waited for a few seconds at most, so a background grandchild cannot hang the call |
| `HostError` | a request that was not carried out: what was asked and why it failed |
| `RealHost` | the machine itself; commands get the `C` locale (a followed one also has no stdin and its own process group), `exchange` is `renameat2` with `RENAME_EXCHANGE`, `sync` is `syncfs` |
| `FakeHost`, `FakeTree` | a machine in memory with a transcript |

`&mut H` and `Box<H>` are hosts too, so a caller can lend its host or hold one whose type is
chosen at run time.

## The fake

Every changing call adds one line to the transcript (`run: …`, `write: …`, `mkdir: …`,
`remove: …`, `rename: … -> …`, `exchange: … <-> …`, `sync: …`); reading calls add none, and
neither does `lock`, which also puts no file into the tree: a lock is held by one handle and
seen as taken by every other handle of the same machine until it is dropped.
A followed command adds the line of `run`; the lines of the scripted reply (stdout, then stderr) go to the watch, and a watch that is cancelled by the end adds `interrupt: <command>`.
`set_root_only(path)` refuses anybody but root a listing of the directory and a look at or a
read of anything under it, as `HostError::is_denied` tells.
`fail_on(prefix)` makes the next changing call whose line starts with the prefix fail without
effect, once: a power cut just before that call. Failing on each line of a clean run's
transcript in turn walks through every point where an operation can be interrupted.
`fail_at(position)` does the same to the call that would be line `position` of the transcript:
it tells two calls with the same line apart, and a line that begins another.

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
