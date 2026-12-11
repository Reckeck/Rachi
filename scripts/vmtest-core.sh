#!/usr/bin/env bash
# Installs a system from a test image in a VM, puts `rachi` built from the
# working copy into it and runs the scenarios of crates/rachi-vmtest/tests/core.rs.
# Runs where QEMU, OVMF and SeaBIOS are available: inside the development container.
#
#   vmtest-core.sh <image.iso> [<test filter>...]
#
#   VMTEST_INSTALLED=<dir>  keep the installed machines there: the next run
#                           goes back to their saved state instead of
#                           installing again. Without it they live for one run
#   VMTEST_FIRMWARE=bios    run on a machine that starts through SeaBIOS
#                           instead of UEFI; it has an installation of its
#                           own. tx_rollback_secure_boot is left out there,
#                           bios_loader_refuses_a_damaged_side_file on UEFI
#   VMTEST_OTHER_KERNEL=<package>  a package `linux` of another version than
#                           the image's, for tx_rollback_other_kernel and the
#                           cut points KernelCopied and
#                           ExchangedKernelNotStarted; left out without
#   VMTEST_CUT_POINTS=A,B   tx_rollback_power_cut cuts only at these points
#   VMTEST_INSTALLER=1      install with rachi-install built from the working
#                           copy instead of the one in the image
set -euo pipefail

iso="$(realpath "${1:?usage: vmtest-core.sh <image.iso> [<test filter>...]}")"
cd "$(dirname "$0")/.."
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable, falling back to emulation (slow)" >&2; export VMTEST_NO_KVM=1; }

ovmf_dir="${VMTEST_OVMF_DIR:-/usr/share/edk2/x64}"
target="${CARGO_TARGET_DIR:-target}"
export VMTEST_ISO="$iso"
export VMTEST_OVMF_CODE="$ovmf_dir/OVMF_CODE.4m.fd" VMTEST_OVMF_VARS="$ovmf_dir/OVMF_VARS.4m.fd"
# The Secure Boot build; with the empty variable store it starts in Setup Mode.
export VMTEST_OVMF_SECBOOT_CODE="$ovmf_dir/OVMF_CODE.secboot.4m.fd"
if [ -n "${VMTEST_INSTALLER-}" ]; then
    cargo build -q --release -p rachi-install
    export VMTEST_INSTALLER="$target/release/rachi-install"
fi
# The release build: it has none of the hidden test switches.
cargo build -q --release -p rachi
export VMTEST_RACHI="$target/release/rachi"
# The contract of the snapshot trait, to be run on the guest's own btrfs.
VMTEST_CONTRACT="$(cargo test -q --release -p rachi-snap --test contract_btrfs --no-run --message-format=json \
    | sed -n 's/.*"name":"contract_btrfs".*"executable":"\([^"]*\)".*/\1/p')"
[ -x "$VMTEST_CONTRACT" ] || { echo "the contract test binary was not built" >&2; exit 1; }
export VMTEST_CONTRACT

if [ -z "${VMTEST_INSTALLED-}" ]; then
    VMTEST_INSTALLED="$(mktemp -d)"
    trap 'rm -rf "$VMTEST_INSTALLED"' EXIT
fi
export VMTEST_INSTALLED
# One machine with 4 GiB at a time; the scenarios share the installations.
cargo test -p rachi-vmtest --test core -- --ignored --nocapture --test-threads=1 "${@:2}"
