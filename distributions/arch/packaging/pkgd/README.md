# Units of the package daemon

`rachi-pkgd` (`tools/rachi-pkgd`) runs for a user from the first connection to its socket until nobody was connected
and nothing ran for five minutes.

| File | Goes to |
|---|---|
| `rachi-pkgd.socket` | `/usr/lib/systemd/user/`, enabled for every user (`systemctl --global enable`) |
| `rachi-pkgd.service` | `/usr/lib/systemd/user/`, started by the socket |

The binary goes to `/usr/bin/rachi-pkgd`, the `rachi-pkg-backend-*` programs next to it: the daemon looks for them in
its own directory.

The service manager makes the listening socket, so the credentials a client reads from its connection may name the
service manager. A client that needs the process of the daemon (an agent that asks for a password) asks `pkg.daemon`.

**Nothing installs these files yet**: the VM scenarios of the packages (`crates/rachi-vmtest/tests/pkg.rs`) copy them
into the guest, where the socket starts the daemon on the first call. Every place is listed in [files.toml](../files.toml).
