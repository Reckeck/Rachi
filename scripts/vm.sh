#!/usr/bin/env bash
# Opens a VM window, for looking at an image or an installed system by hand.
#
#   vm.sh <image.iso>                      the live image, no disk
#   VM_DIR=<dir> vm.sh <image.iso>         the live image and a disk to install on
#   VM_DIR=<dir> vm.sh                     boot what was installed on that disk
#
# QEMU runs inside the development container; its window is shown through the
# Wayland socket of the host session, which is the only thing of the session
# passed in. Without VM_DIR the VM has no disk: everything is gone when the
# window closes. With it, the disk and the firmware settings are kept in that
# directory, which may be anywhere (an external drive, for one).
#
#   VM_DIR        where the machine's disk and firmware settings live
#   VM_DISK_GB    size of a new disk (default 64); it grows as it is filled
#   VM_MEMORY_MB  guest memory (default 4096)
#   VM_CPUS       guest CPUs (default 4)
#   VM_HEADLESS   set to run without a window (for checking the script itself)
#
# In the guest the disk is /dev/disk/by-id/virtio-target.
set -euo pipefail

usage="usage: [VM_DIR=<dir>] vm.sh [<image.iso>]"
iso=""
[ $# -ge 1 ] && iso="$(realpath "$1")"
[ -n "$iso" ] || [ -n "${VM_DIR-}" ] || { echo "$usage" >&2; exit 1; }
[ -z "$iso" ] || [ -f "$iso" ] || { echo "no image at $iso" >&2; exit 1; }
cd "$(dirname "$0")/.."

mounts=""
display="-display gtk,gl=on"
if [ -n "${VM_HEADLESS-}" ]; then
    display="-display egl-headless"
else
    : "${WAYLAND_DISPLAY:?no Wayland session: run this from a terminal of your desktop}"
    socket="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
    [ -S "$socket" ] || { echo "no Wayland socket at $socket" >&2; exit 1; }
    mounts="--volume $socket:/tmp/wayland-0 --env XDG_RUNTIME_DIR=/tmp --env WAYLAND_DISPLAY=wayland-0 --env GDK_BACKEND=wayland"
fi
if [ -n "$iso" ]; then
    mounts="$mounts --volume $iso:/vm/image.iso:ro"
fi
if [ -n "${VM_DIR-}" ]; then
    mkdir -p "$VM_DIR"
    mounts="$mounts --volume $(realpath "$VM_DIR"):/vm/state"
fi

DEV_SHELL_TTY= DEV_SHELL_ARGS="$mounts" scripts/dev-shell.sh bash -euc '
    ovmf=/usr/share/edk2/x64
    drives=()
    if [ -d /vm/state ]; then
        vars=/vm/state/firmware-vars.fd
        [ -f "$vars" ] || cp "$ovmf/OVMF_VARS.4m.fd" "$vars"
        [ -f /vm/state/disk.qcow2 ] || qemu-img create -q -f qcow2 /vm/state/disk.qcow2 "$1"G
        drives+=(-drive file=/vm/state/disk.qcow2,if=none,id=target,format=qcow2
                 -device virtio-blk-pci,drive=target,serial=target,bootindex=1)
    else
        vars="$(mktemp)"
        cp "$ovmf/OVMF_VARS.4m.fd" "$vars"
    fi
    if [ -f /vm/image.iso ]; then
        drives+=(-drive file=/vm/image.iso,if=none,id=live,media=cdrom,readonly=on
                 -device ide-cd,drive=live,bootindex=0)
    fi
    accel=kvm; cpu=host
    [ -w /dev/kvm ] || { accel=tcg; cpu=max; echo "no KVM: emulation will be slow" >&2; }
    exec qemu-system-x86_64 \
        -machine q35,accel=$accel -cpu $cpu -m "$2" -smp "$3" \
        -drive if=pflash,format=raw,readonly=on,file=$ovmf/OVMF_CODE.4m.fd \
        -drive if=pflash,format=raw,file="$vars" \
        "${drives[@]}" \
        -device virtio-vga-gl $4 \
        -device qemu-xhci -device usb-tablet -device usb-kbd \
        -nic user,model=virtio-net-pci \
        -name "RachiOS"
' vm "${VM_DISK_GB:-64}" "${VM_MEMORY_MB:-4096}" "${VM_CPUS:-4}" "$display"
