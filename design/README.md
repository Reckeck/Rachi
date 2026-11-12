# design — the RachiOS design system

The source of truth for how the system looks. Tokens here are built into a theme (`rachi theme build` → `theme.toml`) and from there into configuration for the shell, the compositors, GTK, Qt, terminals and editors. No numeric value should exist in code outside this directory.

```
design/
  tokens/          tokens (W3C Design Tokens) — source of truth
  decisions/       D-NNN.md — accepted design decisions
  mockups/         HTML mockups of variants; they live while a decision is open
  exports.toml     manifest of reference screenshots: name, hash, source, link
  exports/         the PNG files themselves — not committed (.gitignore), filled from cache
```

## Tokens

| File | Contents |
|---|---|
| [tokens/color.json](tokens/color.json) | primitives: neutral ramp, accent, status hues |
| [tokens/theme-dark.json](tokens/theme-dark.json) | dark theme color roles |
| [tokens/theme-light.json](tokens/theme-light.json) | light theme color roles |
| [tokens/typography.json](tokens/typography.json) | families, sizes, weights, line heights |
| [tokens/space.json](tokens/space.json) | grid, radii, density, control sizes |
| [tokens/motion.json](tokens/motion.json) | durations, easings, delays, springs |
| [tokens/effects.json](tokens/effects.json) | shadows, blur, effect levels |

Rules:

- **A component reads a role, not a primitive.** `role.fg.primary` is fine; `color.neutral.980` inside a component is a lint error.
- **No numbers outside tokens.** Sizes, spacing, radii, durations and easings all come from here.
- **Light is not an inversion of dark:** it has its own steps, chosen for contrast.
- **A theme stores overrides only**, never a full snapshot: adding a token to the base does not make a theme stale.
- Every text-on-background pair holds WCAG AA and is checked automatically.

## Decisions

| Decision | Subject |
|---|---|
| [D-001](decisions/D-001-direction.md) | the "quiet glass" direction and the five principles that bind all UI |
| [D-002](decisions/D-002-color-type.md) | palette: a neutral ramp and a single accent; the type scale |
| [D-003](decisions/D-003-motion-icons.md) | restrained motion; Lucide as the primary icon set, Nerd Fonts Symbols as a glyph source |
| [D-004](decisions/D-004-hotkeys-actions.md) | hotkey planes, the action registry, the launcher as a single entry point |

A decision records the variants considered, the one chosen, and why. The test for what belongs here: if a decision involves schedules, infrastructure or business, it is not a design decision and belongs in the private specification repository. The specification is private for the sake of plans, not for the sake of how buttons look — these files are exactly what explains the interface to an outside contributor.

## References

Reference screenshots exist for visual review, not for pixel tests, so they can be re-captured and are not committed. The repository keeps a text manifest instead, [exports.toml](exports.toml): name, hash, which mockup and which change it was captured from, and a link to the published file.
