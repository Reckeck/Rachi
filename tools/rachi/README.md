# rachi

The command line of RachiOS: inspects the system and changes it inside transactions. Wiring
only; the logic lives in the `rachi-*` crates so that other front ends share it.

## What is inside

| Command | Does | Exit codes | Root | Changes |
|---|---|---|---|---|
| `rachi state` | describes the system: versions, hardware, how it was installed, how it starts (`boot`: `uefi` or `bios` with the capabilities of that layout, `null` on a machine the installer did not set up), the root, failed units (`rachi-state`) | 0, 2 | no | nothing |
| `rachi doctor [--fix] [--dry-run]` | runs the checks of `rachi-doctor` and prints the findings, the worst first; `--fix` also applies the repairs marked automatic and lists under `fixed` what is gone afterwards | 0, 2, 3, 4 | only `--fix` | nothing; `--fix` settles an interrupted rollback and completes a decided commit; `--fix --dry-run` repairs nothing |
| `rachi tx begin [--who user\|agent\|app] [--description <text>] [--home] [--dry-run]` | opens a transaction (`rachi-tx`) | 0, 1, 2, 3, 5, 6 | yes | a pre snapshot of the root (and of the home directories), then the state file |
| `rachi tx commit [--dry-run]` | checks the configuration as `rachi config validate` does, then keeps the open transaction | 0, 1, 2, 3, 4, 5 | yes | the post snapshots; removes the state file |
| `rachi tx rollback [<id>] [--dry-run]` | takes back the open transaction, or a closed one by its id; prints `outcome`: `applied` or `needs_reboot` | 0, 1, 2, 3, 5 | yes | the root (and the home directories) return to the pre snapshot; removes the state file |
| `rachi tx list` | lists the transactions the snapshots remember and the open one; `state` is `open`, `committed` (its changes are in the root), `rolled_back` (they are not: rolled back while open, or committed and taken out by a later rollback) or `unknown` (committed once, and the record of the rollbacks cannot tell the rest) | 0, 1, 2 | no | nothing |
| `rachi config get <key>` | prints a key, a table or a whole file as the layers give it (`rachi-config`) | 0, 1, 2, 4 | no | nothing |
| `rachi config set <key> <value> [--dry-run]` | sets a key after checking the result | 0, 1, 2 | no | the user's layer |
| `rachi config validate` | checks the user's layer and the `schema` field of the machine's files | 0, 1, 2, 4 | no | nothing |
| `rachi config diff` | lists where the user's layer differs from the defaults | 0, 1, 2, 4 | no | nothing |
| `rachi config reset [<key>] [--dry-run]` | drops a key, a file or the whole user's layer | 0, 1, 2 | no | the user's layer |
| `rachi pkg search <query> [--via <id>]` | searches every enabled source; a source that could not answer is named under `unavailable` and the others stand | 0, 2, 6 | no | nothing |
| `rachi pkg info <package> [--via <id>]` | describes a package as each source knows it | 0, 2, 6 | no | nothing |
| `rachi pkg list [--via <id>]` | lists the packages that were asked for, not their dependencies | 0, 2, 6 | no | nothing |
| `rachi pkg diff` | compares the manifest (`~/.config/rachi/packages.toml`) with the system | 0, 2, 4 | no | nothing |
| `rachi pkg install <package>… [--via <id>] [--version <v>] [--set <key>=<value>] [--dry-run]` | installs, then writes the manifest. Without `--via` the source is the first by priority that has the package. `--image` is another name of `--version`, for `oci` | 0, 1, 2, 3, 4, 6 | asked through polkit for system packages | the packages, the manifest, the record of what was applied; system packages inside a transaction |
| `rachi pkg remove <package>… [--via <id>] [--dry-run]` | removes, then writes the manifest | 0, 1, 2, 3, 4, 6 | the same | the same |
| `rachi pkg update [--via <id>] [--dry-run]` | updates everything the sources have installed | 0, 1, 2, 3, 4, 6 | the same | the packages |
| `rachi pkg sync [--prune] [--dry-run]` | brings the system to the manifest and never writes it; the second run does nothing. `--prune` also removes what was installed from the manifest and left it since, never what was installed past `rachi` | 0, 1, 2, 3, 4 | the same | the packages, the record |
| `rachi module list [--kind <kind>]` | lists every installed module (`rachi-module`): address, the list that enables it (`system`, `user`, both or `no`), capabilities, the findings of its manifest; then the modules an enabled list names that are not installed, the files that are no manifest, and the findings over the whole set. Sorted by address. Findings do not change the exit code: telling them is `doctor`'s job. Without a home directory only the system's list is read, and the output says so (`user_list_read`) | 0, 2, 4 | no | nothing |
| `rachi module info <kind>.<id>` | prints the manifest of one module, the lists that enable it, its findings (own and over the set), the installed modules that require it and the ones it conflicts with (declared on either side). An address that is not `<kind>.<id>` is `input.invalid`, one nobody installed is `module.not_installed` | 0, 2, 4 | no | nothing |
| `rachi module enable <kind>.<id> [--dry-run]` | enables a module with the requirements that are not enabled yet (the plan of `rachi-module`: they come first, the module last) and prints the steps; a module that is enabled already gives no steps, so repeating it changes nothing. A `pkg` module goes into the user's list, every other kind into the system's. Nothing starts or stops a service | 0, 1, 2, 3 | the system's list only | the user's list (`~/.config/rachi/modules.toml`, no transaction) or the system's (`/etc/rachi/modules.toml`; guarded like `tx begin`, joins the open transaction) |
| `rachi module disable <kind>.<id> [--dry-run]` | disables one module and prints the step; its data stays. It refuses a module that another enabled module requires (`module.required_by`) and a protected one (`module.protected`): it never takes dependants down with it | 0, 1, 2, 3 | the system's list only | the same lists |
| `rachi schema errors\|state\|doctor\|tx\|config\|modules\|packages` | prints a JSON Schema: the exit codes and every error id with the fields of its `details`, or what the command prints (for `tx` the state file too, for `config` every configuration file, for `modules` the manifest, `list`, `info`, the findings over the set and the plan of `enable`/`disable`) | 0, 2 | no | nothing |

`rachi pkg` is a client of `rachi-pkgd`. It connects to the daemon of the session; where there is none (root, a system
without a session) it starts `rachi-pkgd` from its own directory on a private socket for this one command. The steps of
a change go to standard error, a line each. In a terminal, without `--json`, `pkttyagent` is started for the time of the
command, so that polkit can ask for the password there; without a terminal nobody is asked, and a step that needs a
confirmation is `auth.required` (3) unless a rule of polkit allows it. Ctrl-C asks the operation to stop and waits for
its answer, which says what was left; a second one leaves at once and the daemon goes on. `--root` is refused: the
daemon works on the running system. Never run yet: the password in a terminal, and root against the real helper.

All take `--json`. Under `--dry-run` a command changes nothing and gives the same refusals.

On btrfs only root reads the snapshots (snapper's configuration is root's): there `rachi tx
list` as a normal user is `auth.required` (3), and `rachi doctor` as a normal user reports the
checks that read snapshots as `doctor.check_failed` instead of findings. The boot partition is
closed to a normal user too: the check of the boot loader's configuration is one
`doctor.check_failed` for them. The table above gives the codes the contract test reaches, on
snapshots in memory.

What stands behind a code:

| Code | Command | Id, or what the data says |
|---|---|---|
| 1 | `tx begin` | `tx.busy`: a transaction is open; `tx.open`: one was left open by a crash or a reboot |
| 1 | `tx commit`, `tx rollback` | `tx.none`: no transaction is open |
| 1 | `tx begin`, `tx commit`, `tx rollback` | `system.busy`: another `rachi` is changing the system; `system.reboot_pending`: a rollback waits for its reboot |
| 1 | `module enable`, `module disable` | `module.conflict`, `module.has_findings`, `module.requires_cycle`, `module.required_by`, `module.protected`: the refusals of the plan, passed on; `tx.open`, `system.busy`, `system.reboot_pending` for a change of the system's list; `internal.error` when a user module has no home directory to keep its list in |
| 1 | any | `internal.error`: the snapshots cannot be read, the user's configuration has no place (neither `HOME` nor `XDG_CONFIG_HOME`, and the local user database names no home for the user) |
| 2 | any | `input.invalid`: an unknown flag, a missing argument, a value outside the list, `--root` without `--fs mem` |
| 2 | `config get`, `config set`, `config reset` | `config.unknown_key` |
| 2 | `module info`, `module enable`, `module disable` | `module.not_installed`: no installed manifest declares it; `input.invalid`: not a `<kind>.<id>`; for `enable` and `disable` also root changing a user module (below) |
| 2 | `tx rollback` | `tx.unknown`: no transaction with this id; `input.invalid`: not an id at all |
| 3 | `tx begin`, `tx commit`, `tx rollback`, `doctor --fix` | `auth.required`: not root |
| 3 | `module enable`, `module disable` | `auth.required` with `details.action` `org.rachi.module.manage`: the plan changes the system's list and the caller is not root (the polkit way comes with the helper) |
| 4 | `doctor` | no error: the report, with a finding that is a warning or worse |
| 4 | `config validate`, `config diff` | no error: the issues, the differences |
| 4 | `module list`, `module info` | `module.config_invalid`: a `modules.toml` cannot be read; it is left as it is |
| 4 | `config get`, `config diff`, `tx commit` | `config.invalid`: the user's file cannot be trusted; the transaction stays open |
| 5 | `tx begin`, `tx commit`, `tx rollback` | `system.snapshot_boot`: the system is booted from a snapshot |
| 6 | `tx begin --home` | `module.unsupported`: the home directories are not snapshotted on this system |
| 6 | `pkg …` | `module.deferred`: the skeleton of milestone M5; the arguments are parsed and nothing else happens |

The table lists what `tests/contract.rs` proves.

## The contract

- Under `--json` stdout is exactly one JSON document: the data on success, the envelope
  `{"error":{code,id,message,details}}` on failure, and the process exits with `error.code`.
  The codes, the envelope and the schemas come from `rachi-agent`.
- An error id is declared in the crate that raises it; `src/errors.rs` gathers them into the
  catalogue that `rachi schema errors` prints. Ids are added, never renamed.
- The output does not depend on the locale. `rachi state` leaves out what identifies the
  machine or its people.
- A key is `<file>.<path>`, as in `snapshots.snapboot.home`. A key nobody knows is
  `config.unknown_key`, a value the schema refuses is `input.invalid`: both exit code 2.
  `config validate` and `config diff` that find something print their data and exit with 4;
  a user file that cannot be trusted refuses `get` and `diff` with `config.invalid` (4).
- `rachi config` works on the layer of the user who runs it and needs no privileges.
- A command that changes the system needs root (`auth.required`, 3) and holds the lock of the
  system while it works: a second one at the same moment is refused with `system.busy` (1).
  A second `tx begin` while a transaction is open is `tx.busy` (1); after a crash or a reboot
  the transaction left open is `tx.open` (1) for everything but `tx commit` and `tx rollback`.
- `rachi module enable|disable` change the list of the user who runs them: a user module (kind `pkg`)
  without root, in `~/.config/rachi/modules.toml`; run as root it is refused (`input.invalid`, say to
  run it without `sudo`), because root's list is almost never what was meant. A module of any other
  kind changes the system's list and needs root. A plan that has both kinds is refused for each
  caller, one way or the other. `--dry-run` gives the refusals that depend on the plan and on who
  runs it, but takes no lock and does not look at the state of the transactions.
- `--dry-run` of `tx begin|commit|rollback` gives the same refusals as the command, takes no
  snapshot, no lock and writes nothing; what it prints has `dry_run: true` and `null` (or an
  empty list) where the result would be.
- `tx commit` validates the configuration layer of the user who runs it, which under `sudo` is
  root's, and the machine's files.
- A command line the parser refuses (an unknown flag, a missing argument, a value outside the
  list, no subcommand) is invalid input like any other: `input.invalid` (2) in the envelope
  under `--json`, the parser's text and usage on stderr without it. `--help` and `--version`
  are code 0. This is `rachi_agent::parse`.
- Code 2 is a name or a value nobody knows; code 6 is a known one this system cannot give:
  `tx begin --who nobody` against `tx begin --home` where the homes are not snapshotted.

## Tests

A debug build has a hidden global flag `--root <dir>`: the system paths then hang off that
directory, so a test describes a system in a temporary one. A release build does not have the
flag. The user's layer follows `XDG_CONFIG_HOME`, which the tests point into the same place.
With `--root` alone the commands `rachi state` asks of the system (`findmnt`, `systemctl`,
`lspci`) are still the host's own, so those tests assert on what comes from files and only
compare the rest; with `--fs mem` as well (below) nothing is asked of the host.

Where the user's layer is: `XDG_CONFIG_HOME`, else `HOME`, else the home directory the local user
database (`/etc/passwd`) names for the effective user, so `rachi tx commit` and `rachi config`
work from a system service, which has no `HOME`. The database is read as a file: a user it does
not list (systemd-homed, a directory service, `DynamicUser=`) still needs `HOME` or
`XDG_CONFIG_HOME`.

`--root` moves files only. `rachi tx` and `rachi doctor` would still ask the machine's own
snapshot tool and services, so with `--root` they also want the second hidden flag of a debug
build, `--fs mem` (`src/sandbox.rs`), and refuse with `input.invalid` without it:

- snapshots are `MemSnapshotFs`, kept between two runs in `<root>/sandbox/snapshots.json`;
- no command of the machine is run: a reading command is answered with the content of
  `<root>/sandbox/replies/<program>`, a changing one is an error;
- `<root>/sandbox/boot-id`, when present, is the id of the boot (a test "reboots" by writing it);
- `--euid <uid>` (needs `--fs`) is the uid the permission checks see.

`tests/common` builds such a system. `tests/contract.rs` is the table of exit codes: a row for
every code every subcommand can give in such a system, each refusal one `error` object with
an id of the catalogue. The subcommands are read from the binary's help, so a new one without
rows fails the test, and so does a row of the table above whose codes differ. `tests/tx.rs` runs the full circle on it, the refusals,
`--dry-run`, and eight `tx begin` at once of which exactly one may win; `tests/module.rs` the modules (snapshots of JSON and text for an empty system, several modules, broken files, an enabled module that is not installed; the refusals; no home directory; `enable` and `disable` on both lists, with root and without, the file byte for byte, `--dry-run`, the open transaction); `tests/doctor.rs` the
clean system, a transaction left open by another boot, and the two repairs of `--fix`.

## Check

```
cargo test -p rachi
```

The snapshots of `schema errors`, `schema state`, `schema config`, `schema tx`, `schema
doctor` and `schema modules` are in `tests/snapshots`:
a renamed or lost id or field shows up in review.
