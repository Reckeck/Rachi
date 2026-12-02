#!/usr/bin/env bash
# Opens a shell in the development container with only this repository mounted.
# Build caches live in a named volume, so they survive between runs and never
# land in the repository.
set -euo pipefail

cd "$(dirname "$0")/.."
image="localhost/rachios-dev:latest"

podman build --quiet --tag "$image" scripts/dev-shell >/dev/null
# A render node lets QEMU give a guest 3D graphics (virgl), which Wayland
# compositors in VM scenarios need. Passed in only where the host has one.
render_node=()
for node in /dev/dri/renderD*; do
    [ -c "$node" ] && [ -w "$node" ] && render_node+=(--device "$node")
done

exec podman run --rm --interactive ${DEV_SHELL_TTY---tty} \
    --userns=keep-id \
    --security-opt label=disable \
    ${DEV_SHELL_KVM---device /dev/kvm} \
    "${render_node[@]}" \
    ${DEV_SHELL_ARGS-} \
    --volume "$PWD":/work \
    --volume rachios-dev-cache:/cache \
    --env HOME=/cache/home \
    "$image" "$@"
