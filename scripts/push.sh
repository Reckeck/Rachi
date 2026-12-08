#!/usr/bin/env bash
# The only way a change leaves this machine. jj has no hooks, so the checks a
# hook would run live here: secrets first, then the same checks CI repeats.
#
#   PUSH_DRY_RUN=1  run every check and stop before the push
#   PUSH_BASE=<rev> compare against this revision instead of trunk()
set -euo pipefail

cd "$(dirname "$0")/.."
base="${PUSH_BASE:-trunk()}"

step() { printf '\n== %s\n' "$1"; }

step "secret scan of the outgoing diff"
command -v gitleaks >/dev/null || { echo "gitleaks is missing: run 'mise install'" >&2; exit 1; }
jj diff --from "$base" --to @ --git | gitleaks stdin --no-banner --redact

step "format and lints"
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

step "dependency rule and isolation lint"
cargo run -q -p rachi-dev -- deps
cargo run -q -p rachi-dev -- lint

step "links"
python3 -I scripts/check-links.py .

step "tests of the affected packages"
filter="$(cargo run -q -p rachi-dev -- affected --base "$base" --json \
    | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["nextest_filter"])')"
if [ -z "$filter" ]; then
    echo "no package is affected"
elif cargo nextest --version >/dev/null 2>&1; then
    cargo nextest run --workspace -E "$filter"
else
    echo "cargo-nextest is missing, running the whole workspace instead"
    cargo test --workspace
fi

if [ "${PUSH_DRY_RUN:-0}" = "1" ]; then
    printf '\nall checks passed; PUSH_DRY_RUN=1, nothing was pushed\n'
    exit 0
fi

step "push"
# The working copy is usually the empty change on top of the finished one:
# that one is what goes out. A bookmark on it is pushed as it is; without one
# jj makes a branch named after the change.
revision="@"
if [ -n "$(jj log --no-graph -r '@ & empty() & description(exact:"")' -T 'change_id')" ]; then
    revision="@-"
fi
if [ -n "$(jj log --no-graph -r "$revision" -T 'local_bookmarks')" ]; then
    jj git push --revisions "$revision"
else
    jj git push --change "$revision"
fi
