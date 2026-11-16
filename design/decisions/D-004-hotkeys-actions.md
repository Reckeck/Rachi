# D-004. Hotkey planes and the action registry

## Status
Accepted.

## Date
2026-11-12

## Question
How hotkeys are arranged so that they can be memorised and extended, and where the menu entries, launcher rows, hotkey cheat sheet and the agent's list of actions all come from.

## Options: modifiers

**A. `Shift` means applications, `Alt` means a variant.** `Super` for the system, `Super+Shift` to launch applications, `Super+Ctrl` for panels; adding `Alt` gives a variant of the same action.
**B. `Ctrl` and `Alt` select the plane, `Shift` always means "stronger".** `Super` for windows and workspaces, `Super+Shift` the same over an object, `Super+Ctrl` for panels, `Super+Alt` for applications, `Super+Ctrl+Alt` for summaries and toggles.
**C. No planes** — a mnemonic per action, with no relationship between modifiers.

## Options: where entries come from

**A. The menu and the launcher are separate interfaces.** A hierarchical action menu on one side, application search on the other.
**B. A single entry point.** The launcher is the menu: its empty state is a grid of actions, and typing filters everything at once.

## Decision
Modifiers — **option B**. Entry point — **option B, a single one**. The source for both is a shared action registry.

### Planes

| Plane | Meaning | Examples |
|---|---|---|
| `Super` | windows, columns, workspaces; three entrances | `Space` launcher, `Return` terminal, `Escape` session, `W` close, `F` fullscreen, `1…9` workspaces |
| `Super+Shift` | the same action, but over an object | move window, send to workspace, force close |
| `Super+Ctrl` | system surfaces | `A` audio, `N` network, `B` Bluetooth, `D` displays, `P` power, `C` Control Center, `V` clipboard, `L` lock |
| `Super+Alt` | summon an application | `B` browser, `F` files, `E` editor, `T` monitor, `S` Hub, `G` gallery |
| `Super+Ctrl+Alt` | summaries and toggles | time, battery, weather, do not disturb, night light, keep awake |

Two axes, and they do not overlap: `Ctrl` and `Alt` choose the plane, while `Shift` inside any plane means "stronger, over an object, or a variant". For example `Super+Alt+B` is the browser and `Super+Alt+Shift+B` is a private window.

The rule for adding one: the plane follows from the meaning of the action, then the mnemonic. An existing binding is never moved to make room. `Print`, the media keys and `Alt+Tab` behave as they do everywhere.

### The action registry
One entry describes one action: an identifier, a title and description for display, an icon, the plane and binding, availability given the machine's `caps`, and the command that performs it.

The registry has several consumers in common:
- the launcher and its grid of actions in the empty state;
- the hotkey cheat sheet (`Super+K`) — it is generated rather than written by hand, so it cannot drift from reality;
- the "Keyboard shortcuts" page in Hub;
- the CLI — every action has a command;
- the agent tooling: the agent sees exactly the list a person sees.

### The launcher and the menu are one
`Super+Space` opens the launcher. At rest it shows the grid of actions and whatever is pinned; typing filters applications, actions, files and windows at once. Prefixes switch mode: `>` actions, `/` files, `=` calculation, `@` windows, `#` packages, `:` emoji. Launching goes through the shared summon path: if a window for the application already exists it is focused instead of a second copy appearing.

## Rationale
Option A for modifiers was rejected over one concrete conflict: in tiling layouts `Super+Shift+arrow` has meant "move the window" for decades. Giving `Shift` to the applications plane would mean either breaking that binding or declaring it an exception — and an exception inside a system of rules costs more than it looks, because it stops the rule itself from working. In option B `Shift` always means the same thing, and moving a window turns out to be a special case of the general meaning rather than a caveat.

Option C was rejected because a mnemonic without a plane does not scale: by the thirtieth binding there are no free letters left and the choice becomes arbitrary.

A single entry point was chosen so that two overlapping interfaces do not have to be maintained. With two, every new action has to be added twice, and sooner or later they diverge. With one, an action appears in the registry and is immediately available everywhere.

The registry is also how the promise that every interface action is available as a command gets kept. Without it the promise rests on discipline; with it, any divergence is visible to a check: an action with no command, or a command with no entry, is an error.

## Consequences
- Every action must have a name, a description and an icon. That is a requirement on any new code, not a preference.
- The cheat sheet, the settings page and the agent's list are not maintained by hand — they are consequences of the registry.
- When the user rebinds a hotkey the registry changes, so the cheat sheet shows their bindings, not ours.
- Checks: every action has a command; every state-changing command has an entry; bindings do not conflict with each other.
- A shared hotkey format across compositors becomes mandatory as soon as a second compositor exists — otherwise the registry has to be maintained twice. Only one compositor is registered before v1.0, so this consequence does not apply yet; where the line falls between the shared description and the compositor-specific part is still open (question 1).

## Open questions
1. Where the line falls between the shared description of bindings and what stays compositor-specific — to be settled when the window-management layer is implemented.
2. Binding to a physical key or to a symbol: hotkeys must not drift under a second keyboard layout.
3. The full list for the "summaries and toggles" plane — which of them really deserve a binding and which are enough to find in the launcher.
4. What the grid of actions shows by default in the empty state, and how it learns from usage frequency.
