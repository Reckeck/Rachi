# rachi-dbus

What the privileged services of RachiOS share. Whatever needs root is a D-Bus service on the
system bus named `dev.rachios.<Service>1`: the bus tells who is calling, so the permission
check does not depend on a process id that can be reused.

## What is inside

**A skeleton.** The modules are declared and empty; they are filled by one later task.

| Module | Will hold | State |
|---|---|---|
| `polkit` | the trait `Authority`: the real check through polkit and a fake one for tests | empty |
| `error` | the error envelope of `rachi-agent` as a D-Bus error and back | empty |

The D-Bus library is `zbus` 6. It has no blocking interface any more: a call is a future that
the calling thread drives to its end with the library's own `block_on`, so this crate stays on
plain threads without an async runtime of ours. The dependency is declared already so that the
lock file does not change when the code arrives; nothing calls it yet.

## Check

```
cargo test -p rachi-dbus
```

There are no tests yet: the command only proves that the crate builds.
