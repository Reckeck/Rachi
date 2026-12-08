#!/usr/bin/env bash
# Builds a live image from a profile under distributions/arch/iso/.
#
#   iso-build.sh <profile> <out-dir> [--installer <binary>] [--test-agent <binary>]
#
# Needs root and archiso, so it runs in CI or in a privileged Arch container,
# never on a developer's host.
#
# --installer puts rachi-install on the image together with a package
# repository holding everything an installation needs, so installing works
# without a network. The list of packages is asked of the installer itself.
#
# --test-agent makes the test image: it also carries the guest agent of the
# VM harness, logs to the serial console, and has answers with known
# passwords for trying the installer. None of that is in a release image.
set -euo pipefail

usage="usage: iso-build.sh <profile> <out-dir> [--installer <binary>] [--test-agent <binary>]"
profile_name="${1:?$usage}"
out_dir="$(realpath -m "${2:?$usage}")"
shift 2
agent=""
installer=""
while [ $# -gt 0 ]; do
    case "$1" in
        --test-agent) agent="$(realpath "${2:?--test-agent needs a binary}")"; shift 2 ;;
        --installer) installer="$(realpath "${2:?--installer needs a binary}")"; shift 2 ;;
        *) echo "$usage" >&2; exit 1 ;;
    esac
done

cd "$(dirname "$0")/.."
source_profile="distributions/arch/iso/$profile_name"
[ -f "$source_profile/profiledef.sh" ] || { echo "no profile at $source_profile" >&2; exit 1; }
[ "$(id -u)" = "0" ] || { echo "mkarchiso needs root; run this in CI or a privileged container" >&2; exit 1; }

work="$(mktemp -d)"
# pacman downloads as an unprivileged user, which must be able to reach the repository below.
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
cp -a "$source_profile" "$work/profile"
root="$work/profile/airootfs"

if [ -n "$installer" ]; then
    install -D -m 0755 "$installer" "$root/usr/local/bin/rachi-install"
    echo 'file_permissions+=(["/usr/local/bin/rachi-install"]="0:0:755")' >> "$work/profile/profiledef.sh"

    # A fresh database makes pacman fetch every dependency, not only what the
    # build machine happens to lack.
    repository="$root/usr/share/rachios/repo"
    mkdir -p "$repository" "$work/pacman-db"
    mapfile -t packages < <("$installer" packages)
    pacman -Syw --noconfirm --dbpath "$work/pacman-db" --cachedir "$repository" "${packages[@]}"
    repo-add --quiet "$repository/rachi-offline.db.tar.zst" "$repository"/*.pkg.tar.zst
    echo "offline repository: $(find "$repository" -name '*.pkg.tar.zst' | wc -l) packages, $(du -sh "$repository" | cut -f1)"
fi

if [ -n "$agent" ]; then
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

    # Answers for trying the installer in a VM. The passwords are public on
    # purpose: user "rachi" / "rachi", disk passphrase "rachi-test".
    tests="$root/usr/share/rachios/test"
    install -d "$tests"
    printf 'rachi-test\n' > "$tests/disk-passphrase"
    openssl passwd -6 rachi > "$tests/user-password-hash"
    cat > "$root/usr/local/bin/rachi-test-install" <<'SCRIPT'
#!/usr/bin/env bash
# Installs on the given disk with the test answers. Test images only.
#   rachi-test-install <disk> [rachi-install options…]
set -euo pipefail
disk="${1:?usage: rachi-test-install <disk> [rachi-install options…]}"
shift
answers="$(mktemp --suffix=.toml)"
cat > "$answers" <<TOML
schema = 1
mode = "disk"
locale = "en_US.UTF-8"
keymap = ["us", "ru"]
timezone = "UTC"
hostname = "rachios-test"

[disk]
target = "$disk"
scenario = "erase"
[disk.encryption]
password_file = "/usr/share/rachios/test/disk-passphrase"

[[users]]
name = "rachi"
password_hash_file = "/usr/share/rachios/test/user-password-hash"
admin = true
TOML
exec rachi-install --answers "$answers" --kernel-arg console=tty0 --kernel-arg console=ttyS0,115200 "$@"
SCRIPT
    {
        echo 'kernel_params_x86_64="console=tty0 console=ttyS0,115200"'
        echo 'file_permissions+=(["/usr/local/bin/rachi-testagent"]="0:0:755")'
        echo 'file_permissions+=(["/usr/local/bin/rachi-test-install"]="0:0:755")'
        echo 'iso_name="rachios-test"'
    } >> "$work/profile/profiledef.sh"
fi

mkdir -p "$out_dir"
mkarchiso -v -w "$work/build" -o "$out_dir" "$work/profile"
ls -lh "$out_dir"/*.iso
