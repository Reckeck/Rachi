# install-jobs

The steps of an installation.

## What is inside

| Part | For |
|---|---|
| `Job` | one step: `check` says whether its result is in place, `run` does the work, `cleanup` releases what it holds |
| `Context` | what a step works with: the system, the secrets, where the target is mounted |
| `Secrets` | the disk passphrase and the password hashes, read once and never written |

## The rule of `check`

`check` is the only source of truth about whether a step is done. It looks at the disk, the
open containers, the mounts and the files of the target; it changes nothing and relies on no
record of earlier runs. Resuming an installation is walking the plan again and running the
steps whose `check` says "not done".

## Check

```
cargo test -p install-jobs
```
