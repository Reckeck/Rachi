#!/usr/bin/env bash
# Installs a system from a test image in a VM, puts `rachi`, the package daemon
# and the privileged helper built from the working copy into it and runs the
# scenarios of crates/rachi-vmtest/tests/pkg.rs. The guest has no network: its
# packages come from the disk scripts/pkg-fixtures.sh makes.
# Runs where QEMU and OVMF are available: inside the development container.
#
#   vmtest-pkg.sh <image.iso> <pkg-fixtures.img> [<test filter>...]
#
#   VMTEST_INSTALLED=<dir>  keep the installed machine there: the next run goes
#                           back to its saved state instead of installing again
set -euo pipefail

usage="usage: vmtest-pkg.sh <image.iso> <pkg-fixtures.img> [<test filter>...]"
VMTEST_ISO="$(realpath "${1:?$usage}")"
VMTEST_FIXTURES="$(realpath "${2:?$usage}")"
export VMTEST_ISO VMTEST_FIXTURES
cd "$(dirname "$0")/.."
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable, falling back to emulation (slow)" >&2; export VMTEST_NO_KVM=1; }

ovmf_dir="${VMTEST_OVMF_DIR:-/usr/share/edk2/x64}"
export VMTEST_OVMF_CODE="$ovmf_dir/OVMF_CODE.4m.fd" VMTEST_OVMF_VARS="$ovmf_dir/OVMF_VARS.4m.fd"
# The release build: it has none of the hidden test switches.
cargo build -q --release -p rachi -p rachi-pkgd -p rachi-pkg-backend-flatpak \
    -p rachi-pkg-backend-mise -p rachi-pkg-backend-oci -p rachi-pkg-backend-mem
VMTEST_PROGRAMS="$(realpath "${CARGO_TARGET_DIR:-target}/release")"
export VMTEST_PROGRAMS

if [ -z "${VMTEST_INSTALLED-}" ]; then
    VMTEST_INSTALLED="$(mktemp -d)"
    trap 'rm -rf "$VMTEST_INSTALLED"' EXIT
fi
export VMTEST_INSTALLED
cargo test -p rachi-vmtest --test pkg -- --ignored --nocapture --test-threads=1 "${@:3}"
