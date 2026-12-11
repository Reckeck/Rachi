# rachi-ipc

The protocol between a user daemon of RachiOS and its clients: one JSON document per line over
a unix socket in the user's runtime directory. Nothing that needs root travels here; that is
D-Bus, in `rachi-dbus`.

## What is inside

The messages and their lines are written; the socket is **a skeleton** still.

| Module | Holds | State |
|---|---|---|
| `types` | `Message`, the envelope (`v`, `id`, `kind`, `topic`, `data`) with its makers `request`, `event`, `response`, `refusal`; `Hello` (the server's first event); `Topics` (the data of `sub` and `unsub`); `schemas()`; the error ids `ipc.frame_too_large`, `ipc.invalid_message`, `ipc.unknown_topic`, `ipc.slow_consumer` in `errors` | written |
| `codec` | `encode` and `decode` of one line, `write_message` and `read_message` over a stream, the limit `MAX_LINE_BYTES` (1 MiB without the line end) | written |
| `server` | the socket's server side: the peer's uid, `hello` first, a queue per connection, a snapshot on `sub` | empty |
| `client` | the client side | empty |

What the written half guarantees:

- A field nobody knows is ignored; a `kind` nobody knows is read as `Kind::Unknown`, for the
  reader to drop. A message without `data` has `null` there.
- A refusal is a response whose `data` is the envelope of the command line,
  `{"error":{code,id,message,details}}`; `Message::error` reads it back.
- The limit is checked while reading: a line that never ends is refused with
  `ipc.frame_too_large` after at most the limit was read. After a protocol error the stream
  stands in the middle of a line, so the connection is to be closed.
- Empty lines are skipped; the end of the stream between two lines is `None`, in the middle of
  one it is `ipc.invalid_message`.
- `CodecError` tells a failed stream (`Io`) from a broken protocol (`Protocol`, the error to
  answer with).

Not here yet: the ids of messages are whatever the caller passes (nothing generates them),
topic patterns (`pkg.*`) are not matched, the version `v` is carried and not checked.

Threads of the standard library, no async runtime.

## Check

```
cargo test -p rachi-ipc
```

`tests/protocol.rs`: what is written is read back (proptest), snapshots of the schemas and of
the error ids, the tolerance for unknown fields and kinds, the limit.
