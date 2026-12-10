# rachi-agent

The agent contract of every RachiOS binary: the same exit codes, the same error envelope and
the same `--json` output everywhere, so a program can drive any tool without reading its text.

## What is inside

| Part | For |
|---|---|
| `ExitCode` | the exit codes 0–6 and what each means |
| `ErrorSpec`, `ErrorCatalog` | stable dotted error ids with the fields of their `details` |
| `AgentError` | one error: its id, a message, the details |
| `Report`, `emit` | printing a result as text or JSON, and exiting with the right code |
| `OutputFlags`, `DryRunFlag` | the `--json` and `--dry-run` flags, ready for `clap` |
| `parse` | the command line through `clap`: a line it refuses is `input.invalid` (2), the envelope under `--json` and the parser's text without it; help and the version are code 0 |
| `errors_schema`, `output_schema` | what `schema errors` and `schema <command>` print |
| `testing` | assertions on a tool's JSON output for its tests |

## Use

A binary builds its catalog from the core errors plus its own, returns `Report`s, and hands
them to `emit`. Its own error ids go into a snapshot test over `errors_schema`, so a renamed or
lost id shows up in review.

## Check

```
cargo test -p rachi-agent
```
