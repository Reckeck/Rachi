# Files of the privileged package helper

What the system needs to start `rachi-pkg-helper` (`tools/rachi-pkgd`) on the first call and to ask a person before it
changes anything.

| File | Goes to | Does |
|---|---|---|
| `dev.rachios.Pkg1.service` | `/usr/share/dbus-1/system-services/` | the system bus starts the unit when somebody calls the name |
| `dev.rachios.Pkg1.conf` | `/usr/share/dbus-1/system.d/` | only root may own the name, anybody may call it |
| `org.rachi.pkg.policy` | `/usr/share/polkit-1/actions/` | the action `org.rachi.pkg.system`; the question shows the whole operation with every package name |
| `rachi-pkg-helper.service` | `/usr/lib/systemd/system/` | the unit, never enabled: the bus starts it and it ends after a minute without a call |

The binary goes to `/usr/bin/rachi-pkg-helper`.

**Nothing installs these files yet**: there is no `rachi` package. The VM scenarios of the package milestone copy them
into the guest.

A confirmation is kept for a few minutes (`auth_admin_keep`), and it belongs to the process that called, which is the
user's `rachi-pkgd`. Every program of that user can reach that daemon, so within those minutes any of them can change
system packages without a question. Whether to ask every time instead is the maintainer's decision.

## Check

`cargo test -p rachi-pkgd --test helper_files` compares the names in these files with those in the code. That the bus,
polkit and systemd accept them is shown by the VM scenarios `pkg_pacman_tx` and `polkit_pkg_denied`.
