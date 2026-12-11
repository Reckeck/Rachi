# rachi-ipc

The protocol between a user daemon of RachiOS and its clients: one JSON document per line over
a unix socket in the user's runtime directory. Nothing that needs root travels here; that is
D-Bus, in `rachi-dbus`.

## What is inside

| Module | Holds |
|---|---|
| `types` | `Message`, the envelope (`v`, `id`, `kind`, `topic`, `data`) with its makers `request`, `event`, `response`, `refusal`; `Hello` (the server's first event); `Topics` (the data of `sub` and `unsub`); `Subscribed` (the answer to `sub`: the state by topic, and one error per topic nobody knows); `schemas()`; the error ids `ipc.frame_too_large`, `ipc.invalid_message`, `ipc.unknown_topic`, `ipc.slow_consumer` in `errors` |
| `codec` | `encode` and `decode` of one line, `write_message` and `read_message` over a stream, `write_document` and `read_document` for a protocol with messages of its own, the limit `MAX_LINE_BYTES` (1 MiB without the line end) |
| `server` | `Server` on a socket, the trait `Service` a daemon answers with, `Reply` (the one answer to one request, now or later from another thread), `Publisher` (events), `Stopper` (ends the server, counts who is connected), `Options` (queue, the user served) |
| `client` | `Client`: `connect` waits for `hello`, `request`, `request_with` (events go to a callback), `subscribe`, `unsubscribe`, `next_event`; `ClientError` |
| `topics` | `matches`: what `pkg.*` means |

Messages and lines:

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

The socket:

- It is for one user: the directory is made with mode 0700, the socket with 0600, and a peer of
  another uid (`SO_PEERCRED`) is closed without a word. A socket left by a dead daemon is
  replaced; `AddrInUse` when one answers there.
- `hello` comes first; a request of another version of the protocol than `hello` names, or a
  broken line, ends the connection. The error a server closes with answers no request: its `id`
  and `topic` are empty (`Message::farewell`).
- Requests of one connection reach the service in order, and the next one waits until
  `Service::request` returns: long work goes to a thread that keeps the `Reply`. A `Reply`
  dropped unanswered answers `internal.error`. An answer longer than a line becomes the refusal
  `ipc.frame_too_large`.
- `sub` answers with the state of every topic meant, then sends their events. Events are held
  back while the state is read: one may repeat what the state shows, none is lost. A topic
  without a state (`Service::state` is `None`) cannot be subscribed to.
- A connection keeps at most `Options::queue` messages (256). One more, and what waits is
  dropped for `ipc.slow_consumer` and the connection closes; `Publisher::publish` never waits.
- `Client` does one request at a time. To cancel it, open a second connection.

Not here: merging equal events and limiting their rate, which the specification asks of a
service with streams; no service has one yet. The benchmark of the specification is not
written.

Threads of the standard library, no async runtime.

## Check

```
cargo test -p rachi-ipc
```

`tests/protocol.rs`: what is written is read back (proptest), snapshots of the schemas and of
the error ids, the tolerance for unknown fields and kinds, the limit. `tests/socket.rs`: a real
server and real clients in a temporary directory, one test per rule above.
