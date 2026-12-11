# Manifests of the modules

What tells `rachi module` that a backend is installed. A manifest goes to `/usr/share/rachi/modules/<kind>/<id>.toml`;
the format is described in [rachi-module](../../../../crates/rachi-module/README.md).

| File | Module | Its program |
|---|---|---|
| `pkg/flatpak.toml` | Flatpak applications of the user | `/usr/bin/rachi-pkg-backend-flatpak` |
| `pkg/mise.toml` | tools of the user, managed by `mise` | `/usr/bin/rachi-pkg-backend-mise` |
| `pkg/oci.toml` | containers as services of the user | `/usr/bin/rachi-pkg-backend-oci` |

None of them is enabled by being installed: `rachi module enable pkg.flatpak` does that, for one user. `pacman` is no
module: the package daemon always has it. The backends for `distrobox` and the AUR have no manifest until they work.

**Nothing installs these files yet**; the VM scenarios of the packages (`crates/rachi-vmtest/tests/pkg.rs`) copy them
into the guest. `cargo test -p rachi-module --test shipped` checks that each one is sound and lies under its own name.
