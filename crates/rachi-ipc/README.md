# rachi-ipc

The protocol between a user daemon of RachiOS and its clients: one JSON document per line over
a unix socket in the user's runtime directory. Nothing that needs root travels here; that is
D-Bus, in `rachi-dbus`.

## What is inside

**A skeleton.** The modules are declared and empty; each is filled by its own task.

| Module | Will hold | State |
|---|---|---|
| `types` | the envelope (`v`, `id`, `kind`, `topic`, `data`), `hello`, `sub` and `unsub`, the error ids `ipc.*` | empty |
| `codec` | one message per line, the limit of 1 MiB on a line | empty |
| `server` | the socket's server side: the peer's uid, `hello` first, a queue per connection, a snapshot on `sub` | empty |
| `client` | the client side | empty |

Threads of the standard library, no async runtime.

## Check

```
cargo test -p rachi-ipc
```

There are no tests yet: the command only proves that the crate builds.
