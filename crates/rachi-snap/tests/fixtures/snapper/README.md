# snapper fixtures

Raw output of snapper 0.13.2 (`version.stdout`), taken in a QEMU guest installed from a test
image: root subvolume `@`, snapper configuration `root`, time zone UTC. Host name and user are
the guest's own (`root`); nothing comes from a real machine.

| File | Command |
|---|---|
| `list-json.stdout` | `snapper --no-dbus --jsonout -c root list` with snapshots 1 (the installer's), 2 (pre), 3 (post of 2), 4 (single) |
| `list-before-json.stdout` | `snapper --no-dbus --jsonout -c root list` right after the installation: snapshot 1 only |
| `list-configs-json.stdout` | `snapper --no-dbus --jsonout list-configs` |
| `status-pre-post.stdout` | `snapper --no-dbus -c root status 2..3` |
| `create-pre.stdout` | `snapper --no-dbus -c root create --type pre --print-number …` |
| `get-config-json.stdout` | `snapper --no-dbus --jsonout -c root get-config` |
| `err-unknown-number-delete.stderr` | `snapper --no-dbus -c root delete 999`, exit 1 |
| `err-bad-number.stderr` | `snapper --no-dbus -c root delete abc`, exit 1 |
| `err-unknown-config-list.stderr` | `snapper --no-dbus --jsonout -c nosuch list`, exit 1 |
| `status-same.stderr` | `snapper --no-dbus -c root status 3..3`, exit 1 |
| `user-list-configs-json.stdout`, `user-list-configs.stderr` | `snapper --no-dbus --utc --jsonout list-configs` as a normal user, exit **0**: the configuration file is readable by root only, so none is listed |
| `user-config-root.stderr` | any `snapper --no-dbus --utc -c root …` (`list`, `create`, `status`, `delete`, `get-config`) as a normal user, exit 1: the configuration that exists is called not found, there is no "permission denied" |

`df-handmade.stdout` is **not** captured from the guest: it is the output format of
`df -B1 --output=size,used,avail` written by hand, until a capture replaces it.
