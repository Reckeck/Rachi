# rachi-paths

Where RachiOS keeps its files. This is one of the few crates allowed to spell system paths as
literals; everything else asks it, which keeps the knowledge of the file system layout in one
place and lets tests point a tool at a temporary root.

## What is inside

| Part | For |
|---|---|
| `SystemPaths::new(root)` | system-wide files under a root: configuration, the install record, module and plugin directories, state and runtime directories, `os-release`, the boot partition, the snapshots directory |
| transactions and rollback | `tx_state_file` (the open transaction), `rollback_record` (what the last rollback did), `snapboot_flag` and `reboot_flag` (while they exist, changes are refused), `top_level_mount` (where the top of the root file system is mounted during a rollback), `lock_file` (held by the one rachi that is changing the system) |
| the kernel's tables | `kernel_release`, `cpu_table`, `memory_table`, `swap_table`, `efi_interface` |
| how the system starts | `kernel_preset` |
| `UserPaths::from_env()` | a user's files by the XDG rules: configuration and `config_file(name)` in it, state, data, the defaults link, service sockets |
| `UserPaths::from_env_or_home(home)`, `SystemPaths::user_database`, `home_in_database(text, uid)` | the same for a process without `HOME` (a system service): the environment wins, then the home directory the local user database names for the uid. Only that file is read: users of systemd-homed or of a directory service are not in it |

## Use

Production code passes `/` as the root; a test passes a temporary directory and gets the same
layout under it.

## Check

```
cargo test -p rachi-paths
```
