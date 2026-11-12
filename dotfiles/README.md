# dotfiles — the defaults layer

The `apps/` directory is the source of the defaults layer. The `rachi-defaults` package lays its contents out into the system defaults directory, while dev mode points the `~/.config/rachi/defaults` symlink straight at it. The tree under the symlink is the same either way, so relative includes in configuration files work both in an installed system and in the repository.

```
dotfiles/
  README.md        housekeeping; not shipped in the package
  apps/<app>/      the application's configuration and meta.toml
```

Rules:

- Only what the package ships goes into `apps/`. Housekeeping files live alongside it, outside `apps/`.
- `<app>` is the application identifier; where the application has its own directory under `~/.config/`, the names match.
- Every application directory contains a `meta.toml`: the identifier and the format version of the user layer.
- Links between files are always relative, resolved from the file that refers to them: includes, imports, `require`, schema references. Absolute paths are forbidden.
- Defaults are never edited on a user's machine. Edits live in `~/.config/rachi/<app>/` and survive a package update.

The `apps/.gitkeep` file keeps the directory in the repository until the first configuration files arrive.
