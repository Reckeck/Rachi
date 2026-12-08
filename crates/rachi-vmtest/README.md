# rachi-vmtest

The VM test harness: it starts QEMU, controls it over QMP and talks to an agent inside the
guest. A scenario is an ordinary Rust test that boots something and asks the guest what
happened.

## What is inside

| Part | For |
|---|---|
| `MachineConfig` | the machine: memory, firmware (`Bios`, `Uefi`), what to boot (`Kernel`, `Cdrom`, `Disk`), graphics (`Framebuffer`, `Gl`) |
| `Vm` | a running machine: `agent`, `qmp`, `screenshot`, `console_log`, `wait_exit`, `kill` |
| `AgentClient` | the guest side: `ping`, `exec`, `read_file`, `write_file`, `poweroff` |
| `protocol` | the JSON-lines protocol shared with `rachi-testagent` |

## Scenarios

| Test | Checks |
|---|---|
| `tests/selfcheck.rs` | the harness itself: a kernel and an initramfs with the agent, on BIOS and UEFI |
| `tests/live.rs` | the live image boots to a niri session with a picture on the screen |

Both are ignored by default: they need QEMU, firmware images and a guest. `scripts/vmtest.sh`
and `scripts/vmtest-live.sh` run them inside the development container.

## Notes

A Wayland compositor in the guest needs `Graphics::Gl`, and QEMU then needs a render node on
the host. QEMU cannot dump the screen of that card, so such scenarios take their screenshot
inside the guest.

## Check

```
cargo test -p rachi-vmtest          # unit tests, no VM
mise run vmtest                     # the self-check in a VM
```
