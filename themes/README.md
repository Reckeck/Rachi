# themes — system themes

The system theme catalogue. Each theme is a subdirectory with its own manifest; the `rachi-themes` package lays them out into the system theme directory.

```
themes/<id>/
  manifest.toml     id, name, author, licence, version, contract, what it overrides
  tokens.json       token overrides — a diff only, never a snapshot of every value
  background/       the background, or a reference to it with a hash
  preview/          thumbnails for the theme list
```

Format rules:

- **Overrides only.** A theme does not store the full set of tokens: new design-system tokens arrive from the base, so adding one does not make the theme stale.
- **Contract version.** `contract` in the manifest is the version of the token space the theme depends on. If it is older than the system's, the theme is not loaded and the system falls back to the default theme: someone else's theme cannot be fixed silently without knowing what its author intended.
- **A theme contains no executable code.** It can only declare plugins — those are installed the usual way, with permissions and confirmation. Shaders are marked as executable content and are off by default.
- **A licence is mandatory.** Wallpapers and fonts without a compatible licence do not enter the repository; a theme does not ship typefaces.
- Binary content (video backgrounds, large wallpapers) is kept out of git history: a theme references the file by hash.

The format does not depend on location: themes are looked up along a list of directories (system, the user's `~/.local/share/rachi/themes/`, and in dev mode the working tree). Your own themes are created and checked with the same tooling as the system ones, and can be installed from any repository.
