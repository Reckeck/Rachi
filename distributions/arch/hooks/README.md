# Package manager hooks

Hooks of pacman (libalpm) that RachiOS ships for Arch Linux. They are data of the distribution:
the words of the package manager stay here and out of the code.

## What is inside

| File | Goes to | Does |
|---|---|---|
| `00-rachi-guard.hook` | `/usr/share/libalpm/hooks/` | before any transaction that installs, upgrades or removes a package, runs `pacman-guard`; a failure cancels the transaction (`AbortOnFail`) |
| `pacman-guard` | `/usr/share/rachi/hooks/`, executable | exits 1 with the reason on stderr while `/run/rachi/reboot-pending` or `/run/rachi/snapboot` exists, else 0 |

**Nothing installs these files yet.** There is no `rachi` package; the VM scenarios of the
package milestone will copy them into the guest. On an installed system the guard is absent
until then.

## Why

After a rollback of the root the running system still writes into the root that is being left,
and the hooks of a package rebuild the main boot image on the shared boot partition, over the
image the rollback has just put there. `rachi` itself refuses changes while the flag
`reboot-pending` exists; this hook is the same refusal for a package manager started without
`rachi`. A system booted from a snapshot is in the same position, hence the second flag. Both
flags live on a file system that is emptied at every start, so a restart lifts the refusal.

## What the guard does not stop

- A file of the same name in `/etc/pacman.d/hooks/` overrides the hook: the package manager's
  own rule, and a deliberate act of root.
- A boot image rebuilt without the package manager (`mkinitcpio -P`, dkms by hand).
- `pacman -Sy` without packages: no package is touched, so no hook of this trigger runs.
- `pacman -S --dbonly` (and `-R --dbonly`): it runs no hook at all, so the guard does not stop it. It touches only
  the database of installed packages, never files, but a script that uses it while a restart is awaited is not refused
  (observed on pacman 7.1 in the container test).

## Check

The script takes the directory of the flags as its argument, so it is tried without touching
the system:

```
dir=$(mktemp -d)
sh pacman-guard "$dir"; echo $?                           # 0
touch "$dir/reboot-pending"; sh pacman-guard "$dir"; echo $?   # 1, the reason on stderr
rm "$dir/reboot-pending"; touch "$dir/snapboot"
sh pacman-guard "$dir"; echo $?                           # 1
rm -r "$dir"
```

That the package manager really cancels its transaction on exit 1 **has** been run: `tools/rachi-pkgd/tests/guard_hook.rs`
(started by `scripts/test-pacman.sh`) copies both files to the places of the table in a throw-away container with a real
pacman 7.1. With `/run/rachi/reboot-pending` or `/run/rachi/snapboot` present, `pacman -S` and `pacman -R` exit 1 with the
reason in the output ("failed to commit transaction (failed to run transaction hooks)") and the package stays as it was;
without the flags the installation passes. The VM scenario `pkg_reboot_guard` is not written yet.
