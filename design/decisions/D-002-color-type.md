# D-002. Palette and typography

## Status
Accepted.

## Date
2026-11-12

## Question
Which colors and type sizes the system is assembled from: how many accents, how the neutral ramp works, what components read, and what the type scale is.

## Options

**Palette A. A neutral ramp and one accent.** One cool grey ramp, one accent color, four status hues.
**Palette B. Two accents** — a primary and a secondary for second-level emphasis.
**Palette C. Colors derived from the wallpaper** — the whole palette comes from the image, with no fixed colors.

**Typography A. A large scale** (15px base), fewer levels, more room.
**Typography B. A dense scale** (13px base), seven sizes, three levels per screen.

## Decision
Palette — **option A**; typography — **option B**.

### Color
- The neutral ramp has 14 steps and is slightly cool (8–12% blue undertone), from `neutral.0` to `neutral.1000`.
- One accent: a calm azure, five steps `accent.300…700`.
- Status hues are `success`, `warning`, `danger`; `info` reuses the accent, because a separate "informational" color adds nothing to the interface.
- **A component reads a role, not a primitive.** Roles (`role.bg.*`, `role.fg.*`, `role.border.*`, `role.accent.*`, `role.state.*`, `role.status.*`) are defined separately for the dark and light themes. A primitive inside a component is a lint error.
- **Light is not an inversion of dark:** its steps are chosen separately. Inverting produces grey text that cannot hold contrast on a light background.
- The "colors from wallpaper" mode substitutes color roles and nothing else — radii, sizes and spacing still come from the base.
- Every text-on-background pair holds WCAG AA and is checked automatically. The palest step allowed for text on a dark background is `neutral.800`; anything lighter is not used as a text role.
- The two border roles are separated by requirement: `border.strong` is the boundary of an interactive element (field, unchecked box) and holds 3:1 against any background in the theme (WCAG 1.4.11); `border.subtle` is a divider, carries no meaning, and that requirement does not apply to it. Confusing the two is not allowed — this is exactly the pair where the check catches the mistake.

### Typography
- Sizes: 11, 12, 13, 15, 17, 20, 28. The interface base is 13.
- Weights: 400, 500, 600. 700 is not used in the interface.
- Line heights: 1.2 for headings, 1.35 for interface text, 1.5 for description paragraphs.
- **No more than three sizes on a single shell screen.** Hierarchy is built with tone and spacing, not with one more size.
- Families are fixed by the specification (Inter, JetBrains Mono) and are not chosen by this decision.

### Rationale
A single accent follows from the principle that the accent is used rarely (D-001). A second accent immediately becomes a way of not deciding what is primary on a screen; in a system where a bar, a panel and an application window share one screen, that ends in noise. The status hues already supply the extra colors where extra color is meaningful.

A palette derived entirely from the wallpaper was rejected as the base: it offers no contrast guarantee and makes reference screenshots impossible. The wallpaper mode stays, but as a layer over the roles rather than in place of them.

A cool neutral ramp was chosen because it does not fight arbitrary wallpaper: warm grey next to a cool image looks dirty, whereas the reverse rarely does.

A 13px base rather than 15px was chosen for the dense screens: the Hub section list, package rows, the bar panel. At 15px they need scrolling where at 13px they fit whole, and Inter stays legible at 13px from 1× at 96 dpi upwards.

## Consequences
- Adding a second accent requires a separate decision and a revision of this one — it is not a setting.
- A theme overrides roles; it may override primitives too, but then it owns the contrast question, and the contrast check will not forgive it.
- Every new color pair enters the automatic contrast check; a pair that fails AA is not accepted.
- Seven sizes is the ceiling. A new size is added only by amending this decision.

## Open questions
1. The exact accent hue: azure is settled, but the shade may shift after the mood board and a check against wallpaper of varying saturation.
2. Whether a separate role is needed for placeholder text in an empty field, or `fg.muted` is enough.
3. Type behavior under fractional scaling: round to a whole pixel or leave it to the rasterizer — to be tested at 1.25× and 1.5×.
