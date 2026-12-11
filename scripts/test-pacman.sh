#!/usr/bin/env bash
# Runs the helper's core over a real pacman: tools/rachi-pkgd/tests/real_pacman.rs.
#
# The test changes the packages of the machine it runs on, so it gets one of
# its own: a container that is thrown away, with no network and nothing of
# the host but the test binary, which is read only.
set -euo pipefail

cd "$(dirname "$0")/.."
image="localhost/rachios-dev:latest"

podman image exists "$image" || podman build --quiet --tag "$image" scripts/dev-shell >/dev/null
test_binary="$(cargo test -q -p rachi-pkgd --test real_pacman --no-run --message-format=json \
    | sed -n 's/.*"name":"real_pacman".*"executable":"\([^"]*\)".*/\1/p')"
[ -x "$test_binary" ] || { echo "the test binary was not built" >&2; exit 1; }

exec podman run --rm --network none --security-opt label=disable \
    --volume "$test_binary":/real_pacman:ro \
    "$image" timeout 600 /real_pacman --ignored --nocapture --test-threads=1 "$@"
