#!/usr/bin/env bash
# The only way a change leaves this machine. jj has no hooks, so the checks a
# hook would run live here: secrets first, then the same checks CI repeats.
#
# What goes out is one thing only: the development branch, moved forward to
# the finished change. Task bookmarks (hub/*, agent/*), stable and everything
# else stay here; a release has its own script.
#
#   PUSH_DRY_RUN=1      run every check and stop before the push
#   PUSH_BASE=<rev>     compare against this revision instead of trunk()
#   PUSH_REMOTE=<name>  the remote to push to instead of github
set -euo pipefail

cd "$(dirname "$0")/.."
base="${PUSH_BASE:-trunk()}"
remote="${PUSH_REMOTE:-github}"
branch="development"

step() { printf '\n== %s\n' "$1"; }
refuse() { printf 'push refused: %s\nnothing was changed\n' "$1" >&2; exit 1; }
commit_of() { jj log --no-graph --ignore-working-copy -r "$1" -T 'commit_id' 2>/dev/null; }
short_of() { jj log --no-graph --ignore-working-copy -r "$1" -T 'commit_id.short(12)'; }

step "what goes out"
# The working copy is usually the empty change on top of the finished one:
# that one is what goes out.
revision="@"
if [ -n "$(jj log --no-graph -r '@ & empty() & description(exact:"")' -T 'change_id')" ]; then
    revision="@-"
fi
target="$(commit_of "$revision")"
[ -n "$target" ] || refuse "cannot tell which commit $revision is"
jj git fetch --remote "$remote" --branch "$branch"
published="$(commit_of "present($branch@$remote)")"
[ -n "$published" ] || refuse "$branch@$remote does not exist; the first push of $branch is made by hand"

if [ "$target" = "$published" ]; then
    echo "nothing new: $branch@$remote is already at $(short_of "$target")"
    exit 0
fi
if [ -z "$(commit_of "$published:: & $target")" ]; then
    if [ -n "$(commit_of "$target:: & $published")" ]; then
        refuse "$(short_of "$target") is behind $branch@$remote ($(short_of "$published")); there is nothing of yours to push"
    fi
    refuse "$(short_of "$target") is not a descendant of $branch@$remote ($(short_of "$published")); rebase onto it first: jj rebase -d $branch@$remote"
fi
echo "$branch@$remote: $(short_of "$published") -> $(short_of "$target")"
jj log --no-graph -r "$published..$target" -T 'commit_id.short(12) ++ " " ++ description.first_line() ++ "\n"'

step "secret scan of what goes out"
command -v gitleaks >/dev/null || { echo "gitleaks is missing: run 'mise install'" >&2; exit 1; }
jj diff --from "$base" --to @ --git | gitleaks stdin --no-banner --redact
# Every commit is published, also one whose content a later one takes back.
gitleaks git --no-banner --redact --log-opts="$published..$target"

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
    printf '\nall checks passed; PUSH_DRY_RUN=1, nothing was pushed (%s@%s would go %s -> %s)\n' \
        "$branch" "$remote" "$(short_of "$published")" "$(short_of "$target")"
    exit 0
fi

step "push"
# Only the development bookmark moves and only it is pushed: no --change (it
# makes a push-<id> branch) and no --revisions (it takes every bookmark on the
# commit, task bookmarks included).
before="$(commit_of "present($branch)")"
jj bookmark set "$branch" -r "$target"
if ! jj git push --remote "$remote" --bookmark "$branch"; then
    if [ -n "$before" ]; then
        jj bookmark set "$branch" -r "$before" --allow-backwards
    else
        jj bookmark forget "$branch"
    fi
    echo "push failed: $branch is back where it was, $remote is untouched" >&2
    exit 1
fi
printf '\npushed %s@%s: %s -> %s\n' "$branch" "$remote" "$(short_of "$published")" "$(short_of "$target")"
