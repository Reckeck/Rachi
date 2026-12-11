#!/usr/bin/env bash
# Boots a test live image in a VM and checks that it reaches a working session,
# then installs from it on empty disks and boots what was installed. The
# installations run on UEFI but the two that are about a BIOS machine
# (install_erase_bios, install_resume_bios_initramfs): those start SeaBIOS
# and look at what was installed with `rachi` built from the working copy.
# Runs where QEMU and OVMF are available: inside the development container.
#
#   vmtest-live.sh <image.iso> [<screenshot-dir>] [<test filter>...]
#
#   VMTEST_INSTALLER=1  install with rachi-install built from the working copy
#                       instead of the one in the image
#   VMTEST_KILL_AFTER=N  install_resume_after_failure kills the package manager
#                       once N packages are recorded (30 by default)
#   VMTEST_FIRMWARES="uefi bios"  the firmwares the live image is started on
#                       (both by default; empty for none)
#   VMTEST_INSTALL_FIRMWARE=bios  the firmware of the installations that are
#                       not about one firmware (UEFI by default):
#                       install_hibernate_resume runs on either
set -euo pipefail

iso="$(realpath "${1:?usage: vmtest-live.sh <image.iso> [<screenshot-dir>]}")"
screenshots="$(realpath -m "${2:-.}")"
cd "$(dirname "$0")/.."
mkdir -p "$screenshots"
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable, falling back to emulation (slow)" >&2; export VMTEST_NO_KVM=1; }

ovmf_dir="${VMTEST_OVMF_DIR:-/usr/share/edk2/x64}"
export VMTEST_ISO="$iso" VMTEST_SCREENSHOT_DIR="$screenshots"
export VMTEST_OVMF_CODE="$ovmf_dir/OVMF_CODE.4m.fd" VMTEST_OVMF_VARS="$ovmf_dir/OVMF_VARS.4m.fd"
# The Secure Boot build; with the empty variable store it starts in Setup Mode.
export VMTEST_OVMF_SECBOOT_CODE="$ovmf_dir/OVMF_CODE.secboot.4m.fd"
if [ -n "${VMTEST_INSTALLER-}" ]; then
    cargo build -q --release -p rachi-install
    export VMTEST_INSTALLER="${CARGO_TARGET_DIR:-target}/release/rachi-install"
fi
for firmware in ${VMTEST_FIRMWARES-uefi bios}; do
    echo "== the live image on $firmware"
    VMTEST_FIRMWARE="$firmware" cargo test -p rachi-vmtest --test live -- --ignored --nocapture "${@:3}"
done
# `rachi` is no package yet: the BIOS scenarios put this one into the system.
cargo build -q --release -p rachi
export VMTEST_RACHI="${CARGO_TARGET_DIR:-target}/release/rachi"
export VMTEST_FIRMWARE="${VMTEST_INSTALL_FIRMWARE:-uefi}"
# Each installation has a machine of its own with 4 GiB: one at a time.
cargo test -p rachi-vmtest --test install -- --ignored --nocapture --test-threads=1 "${@:3}"
