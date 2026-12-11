#!/usr/bin/env bash
# Builds the smallest thing a VM can boot that still has the guest agent in it:
# the kernel of the build environment plus an initramfs with busybox, the
# virtio modules and rachi-testagent. It checks the harness, KVM and the agent,
# not the distribution; the real live image comes with the first milestone
# that has one.
#
#   vmtest-initramfs.sh <agent-binary> <out-dir>
#
# Writes <out-dir>/vmlinuz and <out-dir>/initramfs.img.
set -euo pipefail

agent="$(realpath "$1")"
out="$(realpath -m "$2")"
modules_root="${VMTEST_MODULES_ROOT:-/usr/lib/modules}"

kernel_version="$(find "$modules_root" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | sort -V | tail -n 1)"
[ -n "$kernel_version" ] || { echo "no kernel under $modules_root" >&2; exit 1; }
kernel="$modules_root/$kernel_version/vmlinuz"
[ -r "$kernel" ] || { echo "kernel image $kernel is missing" >&2; exit 1; }

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage"/{bin,dev,proc,sys,tmp,lib/modules,lib64,usr/lib}

cp "$(command -v busybox)" "$stage/bin/busybox"
for applet in sh mount insmod poweroff sync cat sleep ls echo printf head true false env; do
    ln -s busybox "$stage/bin/$applet"
done

# The agent with the shared libraries it links against.
cp "$agent" "$stage/bin/rachi-testagent"
ldd "$agent" | awk '$2 == "=>" && $3 ~ /^\// { print $3 } $1 ~ /^\// { print $1 }' | sort -u \
    | while read -r library; do
        mkdir -p "$stage$(dirname "$library")"
        cp -L "$library" "$stage$library"
    done

# Modules for the virtio-serial port and the virtio disk of the read-only disk check, in load order, decompressed: busybox
# insmod reads plain .ko only. Built-in ones are simply absent from the list.
: > "$stage/lib/modules/order"
modprobe --dirname "${modules_root%/lib/modules}" --set-version "$kernel_version" \
        --show-depends --all virtio_pci virtio_console virtio_blk 2>/dev/null \
    | awk '$1 == "insmod" { print $2 }' | awk '!seen[$0]++' \
    | while read -r module; do
        name="$(basename "$module")"
        plain="${name%.zst}"
        if [ "$name" != "$plain" ]; then zstd -dqc "$module" > "$stage/lib/modules/$plain"; else cp "$module" "$stage/lib/modules/$plain"; fi
        echo "$plain" >> "$stage/lib/modules/order"
    done

cat > "$stage/init" <<'INIT'
#!/bin/sh
export PATH=/bin
mount -t devtmpfs dev /dev
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t tmpfs tmp /tmp
while read -r module; do
    insmod "/lib/modules/$module" || echo "vmtest-init: insmod $module failed"
done < /lib/modules/order
echo "vmtest-init: starting the agent"
rachi-testagent
echo "vmtest-init: the agent exited with $?"
poweroff -f
INIT
chmod +x "$stage/init"

mkdir -p "$out"
cp "$kernel" "$out/vmlinuz"
( cd "$stage" && find . -print0 | cpio --null --create --format=newc --quiet | zstd -q -3 ) > "$out/initramfs.img"
echo "kernel $kernel_version, $(wc -l < "$stage/lib/modules/order") module(s), initramfs $(du -h "$out/initramfs.img" | cut -f1)"
