# rachi-dbus

What the privileged services of RachiOS share. Whatever needs root is a D-Bus service on the
system bus named `dev.rachios.<Service>1`: the bus tells who is calling, so the permission
check does not depend on a process id that can be reused.

## What is inside

| Module | Holds |
|---|---|
| `polkit` | `Authority`, the one question "may this caller (unique bus name) do this action, with these details for the dialog, with or without asking a person". `SystemAuthority` asks polkit over a `zbus::Connection`; `FakeAuthority` answers the same to everything and records the questions. `Answer` is `Allowed`, `Refused` (a person was asked and did not confirm) or `NoAgent` (nobody could be asked); `Answer::into_result` turns the last two into `auth.required` (3) with `details.reason` `refused` / `no_agent` and `details.action` |
| `error` | `BusError`, the D-Bus error a service method returns, and `from_bus` / `from_zbus`, what the client turns a failed call into |

`Authority::check` returns `impl Future + Send`, so the trait is not object safe: a service is
generic over its authority (`Service<A: Authority>`), a test gives it `FakeAuthority`.

The D-Bus library is `zbus` 6. It has no blocking interface: a call is a future that the thread
blocked in `zbus::block_on` drives, and that thread also serves the connection. Nothing that is
called from a method may block it; a long operation runs on a thread of its own and the method
waits for it asynchronously (the experiment E1 of milestone M5 is the proof: a service that
parked its thread never answered).

## The error on the bus

One error name for the project, `dev.rachios.Error.Envelope`. Its text is the envelope of
`rachi-agent` as JSON (`{"error":{code,id,message,details}}`), so the client gets the id, the
message, the code and the details the service raised; the code comes from the client's own
catalogue (`ErrorCatalog`), details are kept as they came. A reply with another name, or a
connection that failed, is `internal.error` whose message names the bus error; an envelope whose
id the client's catalogue does not know is `internal.error` too, naming the id.

## Check

```
cargo test -p rachi-dbus
```

`tests/peer.rs` runs a service and a client on a socket pair (zbus's `p2p`, no bus daemon): the
refusal arrives as the same `auth.required`, and `SystemAuthority` talks to a fake polkit
interface and reads its flags. Not covered: the real polkit and the real system bus; the VM
scenarios of milestone M5 do that.
