#!/usr/bin/env bash
# Runs rachi-vm with QEMU, which lives in the development container.
#
#   RACHI_VM_DIR=<dir> vm.sh <rachi-vm arguments>
#
#   RACHI_VM_DIR=<dir> vm.sh start --image out/<image>.iso --window
#   RACHI_VM_DIR=<dir> vm.sh console
#   RACHI_VM_DIR=<dir> vm.sh --firmware bios start    a machine with SeaBIOS
#   vm.sh down                      stop the container, and every machine in it
#
# All the work is rachi-vm's (tools/rachi-vm). This only keeps one container
# open for it, because a QEMU machine lives as long as its container: the
# first call starts the container, later calls run inside it, `down` ends it.
# The container sees the repository, the machines' directory and, when there
# is one, the Wayland socket of the host session (for --window). An image
# given with --image or --read-only-disk must therefore be inside the repository
# or the machines' directory. VirtualBox needs none of this: there rachi-vm runs on the host.
set -euo pipefail

container="rachios-vm"
cd "$(dirname "$0")/.."
repository="$PWD"

if [ "${1-}" = down ]; then
    podman rm --force --ignore --time 0 "$container" >/dev/null
    exit 0
fi

: "${RACHI_VM_DIR:?say where the machines live: RACHI_VM_DIR=<dir>}"
mkdir -p "$RACHI_VM_DIR"
machines="$(realpath "$RACHI_VM_DIR")"

if [ "$(podman inspect --format '{{.State.Running}}' "$container" 2>/dev/null)" != true ]; then
    podman rm --force --ignore "$container" >/dev/null
    mounts="--detach --name $container --volume $machines:/vm"
    mounts="$mounts --env RACHI_VM_DIR=/vm --env RACHI_VM_HYPERVISOR=qemu"
    mounts="$mounts --env RACHI_VM_FIRMWARE_DIR=${RACHI_VM_FIRMWARE_DIR:-/usr/share/edk2/x64}"
    socket="${XDG_RUNTIME_DIR-}/${WAYLAND_DISPLAY-}"
    if [ -n "${WAYLAND_DISPLAY-}" ] && [ -S "$socket" ]; then
        mounts="$mounts --volume $socket:/tmp/wayland-0 --env XDG_RUNTIME_DIR=/tmp"
        mounts="$mounts --env WAYLAND_DISPLAY=wayland-0 --env GDK_BACKEND=wayland"
    fi
    DEV_SHELL_TTY= DEV_SHELL_ARGS="$mounts" scripts/dev-shell.sh sleep infinity >/dev/null
fi

# A path of the host as the container sees it.
inside() {
    local path
    path="$(realpath "$1")"
    case "$path" in
        "$repository"/*) echo "/work/${path#"$repository"/}" ;;
        "$machines"/*) echo "/vm/${path#"$machines"/}" ;;
        *) echo "$1 is outside the repository and $RACHI_VM_DIR: the container cannot see it" >&2
           return 1 ;;
    esac
}

arguments=()
while [ $# -gt 0 ]; do
    case "$1" in
        --image | --read-only-disk)
            arguments+=("$1" "$(inside "${2:?$1 needs a path}")")
            shift 2 ;;
        *)
            arguments+=("$1")
            shift ;;
    esac
done

exec podman exec --workdir /work "$container" cargo run --quiet -p rachi-vm -- "${arguments[@]}"
