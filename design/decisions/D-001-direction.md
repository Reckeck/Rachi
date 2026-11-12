# D-001. Direction: quiet glass

## Status
Accepted.

## Date
2026-11-12

## Question
What the overall visual language of the system is — the thing the palette, radii, effects and every screen are derived from. The decision was tested against four reference screens: the desktop with the bar and an open panel, Hub, the installer layout, and the lock screen.

## Options

**A. Strict and flat.** No blur, crisp one-pixel borders, small radii, high-contrast dividers. Borders carry the structure.
For: predictable, equally fast on any hardware, nothing to break. Against: drier; across four screens in a row it reads as a set of tables rather than one system.

**B. Quiet glass.** One continuous surface. A dense opaque bar, with blur only on floating layers — panels, launcher, dialogs, lock screen. Elevation is expressed by surface tone rather than by shadow. Few borders; spacing and tone do their job. One accent, used rarely.

**C. Soft and warm.** Large radii, a warm neutral ramp, visible shadows, islands instead of a continuous bar, more motion.
For: friendlier. Against: it rests on its effects — turn them off and it falls apart; shadows and large radii cost more on a weak GPU; a warm ramp sits badly next to arbitrary wallpaper.

## Decision
Option **B, quiet glass**.

Five principles follow from it. They are binding for all UI, and they are checked rather than declared.

1. **An effect is an addition, not a structure.** At the `reduced` and `none` levels the geometry and layout are unchanged: only blur, shadows and springs disappear. Check: a screenshot at all three effect levels differs in effects and in nothing else.
2. **An element stays quiet while it has nothing to say.** A module declares a resting state and an active one; at rest it is hidden by default. At rest the bar shows the clock, workspaces, network, volume and battery — everything else appears when it happens.
3. **One card, three places.** A domain (volume, network, power) is drawn once and placed in the bar panel, in Control Center and on a Hub page. A second interface for the same domain does not exist.
4. **No action without a name.** Every menu item, hotkey and button is an entry in the action registry. The launcher, the hotkey cheat sheet, the settings page and the agent tooling all grow from it (D-004).
5. **The user layer stores only the difference.** Edits to a theme, to the bar and to settings are always a diff against the base, never a snapshot. That way improvements to the base reach the user on their own, and the user's edits survive an update.

## Rationale
The first principle decided it. The system has to work on software rendering and inside a virtual machine, where effects are switched off automatically. Option C has to be re-cut when effects are off — which would mean maintaining two versions of the same screen. Option B degrades without losing structure: a blurred panel becomes a dense one, and nothing else changes.

The second argument is the two compositors. The bar, panels and dialogs must look the same under niri and Hyprland, and blur behind a layer is enabled by a compositor rule in both. In B, blur exists only where it arrives by that route; in C it would have to be faked inside the client.

Option A was rejected not for how it looks but because borders as the main building material scale badly: on dense screens such as Hub there end up being so many that they stop separating anything.

## Consequences
- Radii are medium, not large: panel 16, window and card 12, button and field 8 (D-002).
- Few shadows, and soft ones; layer order is conveyed primarily by surface tone.
- The accent is used rarely — focus, selection, and one primary action per screen. That is a constraint, not a recommendation.
- Every new screen must have a screenshot at all three effect levels, otherwise the first principle is not being checked.
- Transparency and blur must never make text unreadable over any wallpaper: contrast is checked against both a light and a dark backdrop.

## Open questions
1. The bar's default opacity and how it combines with the `floating`, `islands` and `blobs` archetypes — to be settled on the D3 mockups.
2. Whether a shader desktop background belongs here as an optional extra, or the direction does without one.
