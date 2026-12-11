#!/usr/bin/env bash
# Runs the tests of the package helper and backend over a real pacman:
#   tools/rachi-pkgd/tests/real_pacman.rs      the core of the helper
#   tools/rachi-pkgd/tests/contract_pacman.rs  the backend contract of rachi-pkg-core
#   tools/rachi-pkgd/tests/guard_hook.rs       the guard hook of distributions/arch/hooks
#
# The tests change the packages of the machine they run on, so each binary gets
# a container of its own that is thrown away, with no network and nothing of
# the host but the test binary, which is read only. Extra arguments go to the
# test binaries.
set -euo pipefail

cd "$(dirname "$0")/.."
image="localhost/rachios-dev:latest"
suites=(real_pacman contract_pacman guard_hook)

podman image exists "$image" || podman build --quiet --tag "$image" scripts/dev-shell >/dev/null
built="$(cargo test -q -p rachi-pkgd --no-run --message-format=json)"

for suite in "${suites[@]}"; do
    test_binary="$(sed -n "s/.*\"name\":\"$suite\".*\"executable\":\"\([^\"]*\)\".*/\1/p" <<<"$built")"
    [ -x "$test_binary" ] || { echo "the test binary $suite was not built" >&2; exit 1; }
    echo "== $suite"
    podman run --rm --network none --security-opt label=disable \
        --volume "$test_binary":/suite:ro \
        "$image" timeout 600 /suite --ignored --nocapture --test-threads=1 "$@"
done
