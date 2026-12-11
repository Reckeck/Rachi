# rachi-pkg-backend-aur

The package backend `pkg.aur`: packages built from the Arch User Repository. It will be a process the package daemon `rachi-pkgd`
starts on demand and talks to in JSON lines over stdin and stdout (the protocol is in
`rachi-pkg-core`).

## What is inside

**A skeleton.** The binary parses `--json`, `--help` and `--version`, answers
`module.deferred` (exit code 6, `details.module` is `pkg.aur`) and exits. It speaks no
protocol and runs no command yet.

## Check

```
cargo test -p rachi-pkg-backend-aur
cargo run -q -p rachi-pkg-backend-aur -- --json; echo $?
```

The second prints the envelope with `module.deferred` and `6`.
