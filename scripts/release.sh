#!/usr/bin/env bash
# Publishes a version: moves `stable` forward to a commit of `development` and
# tags it. This is the only way `stable` ever moves, so every rule about that
# branch is checked here rather than trusted to whoever runs it.
#
#   release.sh <version> [<commit>]      commit defaults to origin/development
#
#   RELEASE_REMOTE   remote to publish to (default: origin)
#   RELEASE_DRY_RUN  1 = check everything, print the plan, push nothing
#   RELEASE_NOTES    file to write the release notes to (default: release-notes.md)
set -euo pipefail

version="${1:?usage: release.sh <version> [<commit>]}"
remote="${RELEASE_REMOTE:-origin}"
notes_file="${RELEASE_NOTES:-release-notes.md}"
tag="v$version"

fail() { echo "release: $1" >&2; exit 1; }

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] \
    || fail "'$version' is not a version like 1.2.3 or 1.2.3-rc.1"

git fetch --quiet --tags "$remote" '+refs/heads/*:refs/remotes/'"$remote"'/*'

development="$(git rev-parse --verify --quiet "refs/remotes/$remote/development")" \
    || fail "the remote has no development branch"
commit="$(git rev-parse --verify --quiet "${2:-$development}^{commit}")" \
    || fail "'${2:-}' is not a commit"

git rev-parse --verify --quiet "refs/tags/$tag" >/dev/null && fail "tag $tag already exists"

# Only what has been through development may be released.
git merge-base --is-ancestor "$commit" "$development" \
    || fail "$commit is not on development"

# stable only moves forward: the release must contain everything already released.
if stable="$(git rev-parse --verify --quiet "refs/remotes/$remote/stable")"; then
    [ "$stable" != "$commit" ] || fail "stable is already at $commit"
    git merge-base --is-ancestor "$stable" "$commit" \
        || fail "stable ($stable) is not an ancestor of $commit: this would move it backwards or sideways"
    range="$stable..$commit"
    previous="stable at ${stable:0:12}"
else
    range="$commit"
    previous="nothing: this is the first release and creates stable"
fi

# Notes come from `Note:` trailers, the lines written for users; a release
# without any falls back to commit subjects so the notes are never empty.
{
    echo "## $tag"
    echo
    trailers="$(git log --reverse --format='%(trailers:key=Note,valueonly,separator=%x0A)' "$range" | sed '/^$/d')"
    if [ -n "$trailers" ]; then
        echo "$trailers" | sed 's/^/- /'
    else
        git log --reverse --format='- %s' "$range"
    fi
} > "$notes_file"

echo "version   $version (tag $tag)"
echo "commit    $commit"
echo "replaces  $previous"
echo "changes   $(git rev-list --count "$range") commit(s)"
echo "notes     $notes_file"

if [ "${RELEASE_DRY_RUN:-0}" = "1" ]; then
    echo "RELEASE_DRY_RUN=1, nothing was pushed"
    exit 0
fi

git tag --annotate "$tag" "$commit" --message "RachiOS $version"
# One atomic push: stable and the tag move together or not at all. No force:
# the remote refuses anything that is not a fast-forward.
git push --atomic "$remote" "$commit:refs/heads/stable" "refs/tags/$tag"
echo "published $tag, stable is at $commit"
