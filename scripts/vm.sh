#!/usr/bin/env bash
# Opens a live image in a VM window, for looking at it by hand.
#
#   vm.sh <image.iso>
#
# QEMU runs inside the development container; its window is shown through the
# Wayland socket of the host session, which is the only thing of the session
# passed in. The VM has no disk: everything is gone when the window closes.
#
#   VM_MEMORY_MB  guest memory (default 4096)
#   VM_CPUS       guest CPUs (default 4)
set -euo pipefail

iso="$(realpath "${1:?usage: vm.sh <image.iso>}")"
cd "$(dirname "$0")/.."
case "$iso" in
    "$PWD"/*) ;;
    *) echo "the image must be inside the repository (e.g. out/): only the repository is mounted into the container" >&2; exit 1 ;;
esac
: "${WAYLAND_DISPLAY:?no Wayland session: run this from a terminal of your desktop}"
socket="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
[ -S "$socket" ] || { echo "no Wayland socket at $socket" >&2; exit 1; }

DEV_SHELL_TTY= DEV_SHELL_ARGS="--volume $socket:/tmp/wayland-0 --env XDG_RUNTIME_DIR=/tmp --env WAYLAND_DISPLAY=wayland-0 --env GDK_BACKEND=wayland" \
    scripts/dev-shell.sh bash -euc '
        ovmf=/usr/share/edk2/x64
        vars="$(mktemp)"
        cp "$ovmf/OVMF_VARS.4m.fd" "$vars"
        accel=kvm; cpu=host
        [ -w /dev/kvm ] || { accel=tcg; cpu=max; echo "no KVM: emulation will be slow" >&2; }
        exec qemu-system-x86_64 \
            -machine q35,accel=$accel -cpu $cpu -m '"${VM_MEMORY_MB:-4096}"' -smp '"${VM_CPUS:-4}"' \
            -drive if=pflash,format=raw,readonly=on,file=$ovmf/OVMF_CODE.4m.fd \
            -drive if=pflash,format=raw,file="$vars" \
            -drive file="$1",media=cdrom,readonly=on \
            -device virtio-vga-gl -display gtk,gl=on \
            -device qemu-xhci -device usb-tablet -device usb-kbd \
            -nic user,model=virtio-net-pci \
            -name "RachiOS live"
    ' vm "/work/${iso#"$PWD"/}"
