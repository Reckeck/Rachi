#!/usr/bin/env bash
# Runs the VM scenarios: builds the guest agent and the minimal guest image,
# then the ignored tests that need them. Meant to run where QEMU and a kernel
# are available — inside `mise run dev-shell`, which is what `mise run vmtest`
# does. Arguments are passed to the test binary as filters.
set -euo pipefail

cd "$(dirname "$0")/.."
command -v qemu-system-x86_64 >/dev/null || {
    echo "QEMU is missing here; run 'mise run vmtest', which uses the development container" >&2
    exit 1
}
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable, falling back to emulation (slow)" >&2; export VMTEST_NO_KVM=1; }

image_dir="${CARGO_TARGET_DIR:-target}/vmtest"
cargo build -q -p rachi-testagent
scripts/vmtest-initramfs.sh "${CARGO_TARGET_DIR:-target}/debug/rachi-testagent" "$image_dir"

ovmf_dir="${VMTEST_OVMF_DIR:-/usr/share/edk2/x64}"
VMTEST_KERNEL="$image_dir/vmlinuz" VMTEST_INITRD="$image_dir/initramfs.img" \
    VMTEST_OVMF_CODE="$ovmf_dir/OVMF_CODE.4m.fd" VMTEST_OVMF_VARS="$ovmf_dir/OVMF_VARS.4m.fd" \
    cargo test -p rachi-vmtest --test selfcheck -- --ignored --nocapture "$@"
