#!/usr/bin/env bash
# Builds a live image from a profile under distributions/arch/iso/.
#
#   iso-build.sh <profile> <out-dir> [--test-agent <binary>]
#
# Needs root and archiso, so it runs in CI or in a privileged Arch container,
# never on a developer's host. With --test-agent the image also carries the
# guest agent of the VM harness and logs to the serial console: that is the
# test image, and the agent is the one recorded difference from a release one.
set -euo pipefail

profile_name="${1:?usage: iso-build.sh <profile> <out-dir> [--test-agent <binary>]}"
out_dir="$(realpath -m "${2:?missing <out-dir>}")"
agent=""
if [ "${3:-}" = "--test-agent" ]; then
    agent="$(realpath "${4:?--test-agent needs a binary}")"
fi

cd "$(dirname "$0")/.."
source_profile="distributions/arch/iso/$profile_name"
[ -f "$source_profile/profiledef.sh" ] || { echo "no profile at $source_profile" >&2; exit 1; }
[ "$(id -u)" = "0" ] || { echo "mkarchiso needs root; run this in CI or a privileged container" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp -a "$source_profile" "$work/profile"

if [ -n "$agent" ]; then
    root="$work/profile/airootfs"
    install -D -m 0755 "$agent" "$root/usr/local/bin/rachi-testagent"
    install -d "$root/etc/systemd/system/multi-user.target.wants"
    cat > "$root/etc/systemd/system/rachi-testagent.service" <<'UNIT'
[Unit]
Description=Guest agent of the VM test harness (test images only)

[Service]
ExecStart=/usr/local/bin/rachi-testagent
Restart=always
RestartSec=1

[Install]
WantedBy=multi-user.target
UNIT
    ln -sf ../rachi-testagent.service "$root/etc/systemd/system/multi-user.target.wants/rachi-testagent.service"
    {
        echo 'kernel_params_x86_64="console=tty0 console=ttyS0,115200"'
        echo 'file_permissions+=(["/usr/local/bin/rachi-testagent"]="0:0:755")'
        echo 'iso_name="rachios-test"'
    } >> "$work/profile/profiledef.sh"
fi

mkdir -p "$out_dir"
mkarchiso -v -w "$work/build" -o "$out_dir" "$work/profile"
ls -lh "$out_dir"/*.iso
