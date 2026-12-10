#!/usr/bin/env bash
# shellcheck disable=SC2034
# Live image of RachiOS: boots to a niri session of the user `live`.
# It starts on UEFI (systemd-boot) and on BIOS (syslinux); both entries get
# the same kernel arguments.

iso_name="rachios"
iso_label="RACHIOS_$(date --date="@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y%m)"
iso_publisher="RachiOS"
iso_application="RachiOS live"
iso_version="$(date --date="@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y.%m.%d)"
install_dir="rachios"
bootmodes=('bios.syslinux' 'uefi.systemd-boot')
pacman_conf="pacman.conf"
airootfs_image_type="squashfs"
# zstd: the image is rebuilt and booted on every test run, so build and boot
# time matter more than the last megabytes.
airootfs_image_tool_options=('-comp' 'zstd' '-Xcompression-level' '15' '-b' '1M')
file_permissions=(
  ["/etc/sudoers.d/live"]="0:0:440"
)
