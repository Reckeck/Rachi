#!/usr/bin/env bash
# Boots a test live image in a VM and checks that it reaches a working session.
# Runs where QEMU and OVMF are available: inside the development container.
#
#   vmtest-live.sh <image.iso> [<screenshot-dir>]
set -euo pipefail

iso="$(realpath "${1:?usage: vmtest-live.sh <image.iso> [<screenshot-dir>]}")"
screenshots="$(realpath -m "${2:-.}")"
cd "$(dirname "$0")/.."
mkdir -p "$screenshots"
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable, falling back to emulation (slow)" >&2; export VMTEST_NO_KVM=1; }

ovmf_dir="${VMTEST_OVMF_DIR:-/usr/share/edk2/x64}"
VMTEST_ISO="$iso" VMTEST_SCREENSHOT_DIR="$screenshots" \
    VMTEST_OVMF_CODE="$ovmf_dir/OVMF_CODE.4m.fd" VMTEST_OVMF_VARS="$ovmf_dir/OVMF_VARS.4m.fd" \
    cargo test -p rachi-vmtest --test live -- --ignored --nocapture
