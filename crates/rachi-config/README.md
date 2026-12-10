# rachi-config

RachiOS's own configuration files: the shipped defaults under the user's layer, with a schema
per file. Configuration of applications is not here. It is what `rachi config` runs.

## What is inside

| Part | For |
|---|---|
| `Config` | the configuration of one user on one system: `get`, `set`, `reset`, `diff`, `validate` |
| `Entry`, `Applied`, `Change`, `Difference`, `Issue`, `Layer` | what those return; all have a JSON Schema |
| `Snapshots` | the first file, `snapshots.toml`, with `snapboot.home = "rw" \| "overlay"` |
| `file_schemas()`, `known_keys()` | the schema of every file and every key that can be set |
| `ids`, `ERRORS`, `invalid(issues)` | the error ids `config.unknown_key` (exit code 2) and `config.invalid` (exit code 4) for a binary's catalogue; `invalid` is the refusal of an operation that needs a valid configuration, such as the commit of a transaction |

## Rules

- A key is `<file>.<path>`: `snapshots.snapboot.home`. `get` also reads a table
  (`snapshots.snapboot`) or a whole file (`snapshots`); `set` takes one value.
- The defaults are the `Default` of the file's type, so every key has one. No defaults file is
  read from the system yet. The user's layer is `<name>.toml` in the user's configuration
  directory and holds only what was set; a layer that becomes empty is removed.
- `set` checks the result against the file's type before writing. A key nobody knows is
  `config.unknown_key`; a value the type refuses is `input.invalid`; both are exit code 2 and
  write nothing. A string key takes the value as typed, any other key reads it as TOML.
- With `dry_run` `set` and `reset` return what would change and write nothing.
- `validate` returns findings instead of failing: a user file that is not TOML, a key that is
  not known, a value the type refuses, and for every TOML file of the machine's configuration
  directory a missing or malformed top-level `schema` number.
- `get` and `diff` refuse a user file whose values cannot be trusted with `config.invalid`.
  `set` repairs a wrong value; `reset` without a key removes even a file that is not TOML.
- No output carries a path of the user's directory: a file is named by its layer and file name.
- Writing replaces the file by rename. `set` and `reset` edit the user's text in place
  (`toml_edit`): comments, order and spelling of everything else stay. A key that is new goes
  after what is there. `reset` of a key also drops a table it leaves empty, unless a comment
  stands over that table; a file left with nothing in it is removed, and `reset` of a whole
  file removes the file with its comments.

## Check

```
cargo test -p rachi-config
```

The tests work in a temporary directory; two of them are property tests (`set` then `get`,
`diff` after `reset`). The file schemas are a snapshot in `tests/snapshots`.
