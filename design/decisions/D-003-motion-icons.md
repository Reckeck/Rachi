# D-003. Motion character and icon set

## Status
Accepted.

## Date
2026-11-12

## Question
Two decisions that are convenient to take together, because both set the system's handwriting: how the system moves, and which marks it speaks with.

## Options: motion

**A. Springy.** Springs with overshoot, visible entrances, motion as feedback.
**B. Restrained.** Short transitions, deceleration towards the end, no bounce. Springs only where the user drags the element themselves.
**C. Instant.** No animation at all; state changes immediately.

## Options: icons

**A. Lucide** — ISC, 24 grid, a single 1.5 stroke, an even and modestly sized set, SVG.
**B. Phosphor** — MIT, six weights, the widest set.
**C. Material Symbols** — Apache 2.0, a variable font with fill and weight axes.

## Decision
Motion — **option B, restrained**. Icons — **option A, Lucide**, as the primary interface set; **Nerd Fonts Symbols** stays as a second source, for glyphs rather than for system UI.

### Motion
- Durations: 0, 120, 200, 320 ms. 320 is the ceiling: nothing in the interface animates for longer.
- Easings: `standard` by default, `decelerate` on entry, `accelerate` on exit, `emphasized` when a large layer appears, `linear` for endless loops.
- Springs only under direct manipulation: a slider, dragging a bar module, a swipe. Overshoot in the interface is forbidden.
- Show and hide delays for transient elements (tooltip, busy indicator, OSD) come from the `motion.delay` tokens rather than being picked on the spot — otherwise elements flicker.
- The `ui.motion = reduced` level removes movement and scaling, leaving opacity.

### Icons
- The primary set is Lucide, SVG, recolored by a color role. Sizes 16, 20, 24.
- System UI and the `Rachi.Ui` components use only this set.
- Nerd Fonts Symbols glyphs (`ttf-nerd-fonts-symbols`) are available to themes, plugins and bar widgets — workspace marks, statuses, labels. A text alternative for a glyph is mandatory: it lives in the Unicode private use area and is not read by screen readers.
- One set per screen. Mixing a set icon and a glyph in the same row is not allowed.

## Rationale
Motion is seen fifty times a day, not once. So the least noticeable of the workable options was chosen: overshoot that looks lively in a demo reads as lag on the hundredth repetition. Option C was rejected not on aesthetics — without a short transition the user loses track of where a panel came from and where a window went; 120 ms is enough to keep that link.

Lucide was chosen for its evenness: one grid, one stroke, a predictable result when recolored. Phosphor has six weights, which is a standing invitation to mix them in one interface, and the set drifts apart. Material Symbols pulls in a whole variable font, weighs more, and brings a borrowed feel that argues with everything else.

Nerd Fonts was added precisely as a second source rather than the primary one. It covers what does not exist as a set and never will — marks for tools, languages and services — and there it is irreplaceable. But it is an assembly of many fonts with different grids and different strokes: as the language of a system interface it looks inconsistent, while as a glyph vocabulary for the bar and for themes it works well.

## Consequences
- Lucide is not packaged in the Arch repositories, so the set ships in our own icon package: the version and the update procedure need pinning down.
- Duration and easing values live only in tokens; a literal inside a component is a lint error.
- Motion tokens are carried into both compositors' configuration; niri takes springs exactly, and for Hyprland they are approximated with a curve.
- Any new mark is first looked for in the set; adding one's own mark means amending the set, not dropping a file next to a component.
- A glyph without a text alternative does not pass lint.

## Open questions
1. The name and update procedure for the icon package, and how the Lucide version is pinned.
2. How a glyph is named in a theme and in a widget: a code point or a name from the Nerd Fonts table, and what happens when the table changes between font versions.
3. Whether the system needs a mark of its own (a logo in the bar and on the login screen), and whether it is drawn on the same grid.
