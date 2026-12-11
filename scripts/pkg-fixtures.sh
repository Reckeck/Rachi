#!/usr/bin/env bash
# Builds out/pkg-fixtures.img: the "fixtures" disk that package scenarios of the
# VM harness attach as a second, read-only drive, so that a guest without a
# network can still install a package of every source.
#
#   pkg-fixtures.sh            build the image unless its inputs are unchanged
#   pkg-fixtures.sh --force    build it again
#   pkg-fixtures.sh --check    prove the content works: offline, in a fresh container
#
# Needs podman and, for a build, a network (the tool packages are downloaded).
# Nothing runs as root on the host: both steps run in a throw-away container of
# the development image, and the filesystem is made with `mke2fs -d` from a
# directory, so no loop device and no mount is involved. The image is ext4 without
# a journal, which every kernel of RachiOS mounts read-only.
#
# One ext4 filesystem, label RACHI_FIXTURES:
#
#   repo/               pacman repository `rachi-test`: rachi-test-a 1.0, rachi-test-b 1.0
#                       (depends on a), rachi-test-slow 1.0 (its post_install sleeps 120 s,
#                       to be killed in the middle)
#   repo-next/          the same repository with rachi-test-a 2.0, for an update
#   tools/              repository `rachi-tools`: flatpak, mise and podman with every
#                       dependency, taken from a fresh database so nothing is assumed installed.
#                       The packages of the distrobox and AUR parts (distrobox, paru, base-devel)
#                       come with their backends.
#   flatpak/repo/       ostree repository: runtime org.rachi.Test.Platform and application
#                       org.rachi.Test, branch 1, installable from a file:// remote
#   mise/               rachi-hello-1.0.0.tar.gz and its checksum in rachi-hello-1.0.0.tar.gz.sha256
#   oci/                podman save archive of localhost/rachi-test:1: a web server that stays up,
#                       declaring VOLUME /data
#   fixtures.json       names, versions, paths (relative to the image root) and checksums
#
# Whether to rebuild is decided by a hash of this script (kept next to the image);
# the downloaded packages are whatever the mirrors serve at that moment, so use
# --force to refresh them. No host path and no personal data is written into the image.
set -euo pipefail

usage="usage: pkg-fixtures.sh [--force | --check]"
dev_image="localhost/rachios-dev:latest"
label="RACHI_FIXTURES"
slow_seconds=120

if [ "${1-}" = "--inside" ]; then
    mode="inside-${2:?}"
else
    case "${1-}" in
        "") mode=build ;;
        --force) mode=force ;;
        --check) mode=check ;;
        *) echo "$usage" >&2; exit 1 ;;
    esac
fi

# ---------------------------------------------------------------------------
# Inside the container: shared helpers
# ---------------------------------------------------------------------------

export LC_ALL=C
fixed_time=1700000000

# make_package <name> <version> <dependencies> <output-dir> [install-script]
# A package without makepkg: a tree with one script, .PKGINFO, .MTREE, optional .INSTALL.
make_package() {
    local name="$1" version="$2" dependencies="$3" output="$4" install_script="${5-}"
    local stage size dependency members=".PKGINFO"
    stage="$work/stage/$name-$version"
    rm -rf "$stage"
    mkdir -p "$stage/usr/bin" "$stage/usr/share/$name"
    printf '#!/bin/sh\necho %s %s\n' "$name" "$version" >"$stage/usr/bin/$name"
    chmod 755 "$stage/usr/bin/$name"
    echo "$version" >"$stage/usr/share/$name/version"
    find "$stage" -exec touch -h -d "@$fixed_time" {} +
    size="$(du -sb "$stage" | cut -f1)"
    {
        echo "pkgname = $name"
        echo "pkgbase = $name"
        echo "xdata = pkgtype=pkg"
        echo "pkgver = $version-1"
        echo "pkgdesc = RachiOS test package $name"
        echo "url = https://example.invalid/$name"
        echo "builddate = $fixed_time"
        echo "packager = RachiOS test <test@example.invalid>"
        echo "size = $size"
        echo "arch = any"
        echo "license = MIT"
        for dependency in $dependencies; do echo "depend = $dependency"; done
    } >"$stage/.PKGINFO"
    if [ -n "$install_script" ]; then
        printf '%s\n' "$install_script" >"$stage/.INSTALL"
        members="$members .INSTALL"
    fi
    touch -d "@$fixed_time" "$stage/.PKGINFO" "$stage/.INSTALL" 2>/dev/null || true
    (
        cd "$stage"
        # shellcheck disable=SC2046,SC2086
        bsdtar -czf .MTREE --format=mtree \
            --options='!all,use-set,type,uid,gid,mode,time,size,sha256,link' $members $(ls)
        # shellcheck disable=SC2046,SC2086
        bsdtar --uid 0 --gid 0 -cf - .MTREE $members $(ls) | zstd -q -T0 \
            >"$output/$name-$version-1-any.pkg.tar.zst"
    )
}

# pacman_config <file> <repository> <directory>: a configuration with one local repository.
pacman_config() {
    cat >"$1" <<CONF
[options]
Architecture = auto
SigLevel = Never
LocalFileSigLevel = Never

[$2]
Server = file://$3
CONF
}

# install_tools <fixtures-root>: the three tool packages, from the image content only.
install_tools() {
    local config="$work/tools.conf"
    pacman_config "$config" rachi-tools "$1/tools"
    pacman --config "$config" -Sy --noconfirm --needed --disable-sandbox flatpak mise podman >/dev/null
}

# ---------------------------------------------------------------------------
# Inside the container: build
# ---------------------------------------------------------------------------

# touch_database <directory> <epoch>: pacman -Sy keeps its database when the new one is not newer,
# so repo-next/ must be clearly newer than repo/ however fast the build was.
touch_database() {
    touch -h -d "@$2" "$1"/rachi-test.db "$1"/rachi-test.db.tar.gz "$1"/rachi-test.files "$1"/rachi-test.files.tar.gz
}

build_pacman_repositories() {
    local packages="$work/packages"
    mkdir -p "$packages" "$content/repo" "$content/repo-next"
    make_package rachi-test-a 1.0 "" "$packages"
    make_package rachi-test-b 1.0 "rachi-test-a" "$packages"
    make_package rachi-test-slow 1.0 "" "$packages" \
        "post_install() { echo 'slow: post_install begins'; sleep $slow_seconds; echo 'slow: post_install ends'; }"
    cp "$packages"/*.pkg.tar.zst "$content/repo/"
    repo-add --quiet "$content/repo/rachi-test.db.tar.gz" "$content"/repo/*.pkg.tar.zst
    rm -f "$content"/repo/*.old
    touch_database "$content/repo" "$fixed_time"

    make_package rachi-test-a 2.0 "" "$packages"
    cp "$packages"/*.pkg.tar.zst "$content/repo-next/"
    rm "$content/repo-next/rachi-test-a-1.0-1-any.pkg.tar.zst"
    repo-add --quiet "$content/repo-next/rachi-test.db.tar.gz" "$content"/repo-next/*.pkg.tar.zst
    rm -f "$content"/repo-next/*.old
    touch_database "$content/repo-next" $((fixed_time + 86400))
}

build_tools_repository() {
    mkdir -p "$content/tools" "$work/tools-db"
    # Mirrors are sometimes slow; files fetched by an earlier attempt stay in the cache.
    local attempt
    for attempt in 1 2 3 4; do
        pacman -Syw --noconfirm --disable-sandbox --dbpath "$work/tools-db" --cachedir "$content/tools" \
            flatpak mise podman && break
        [ "$attempt" -lt 4 ] || return 1
    done
    rm -f "$content"/tools/*.sig
    repo-add --quiet "$content/tools/rachi-tools.db.tar.zst" "$content"/tools/*.pkg.tar.*
    rm -f "$content"/tools/*.old
}

build_flatpak_repository() {
    local arch runtime="$work/flatpak/runtime" app="$work/flatpak/app"
    arch="$(flatpak --default-arch)"
    mkdir -p "$runtime/files" "$runtime/usr/bin" "$app/files/bin" "$app/export/share/applications"
    cp /usr/bin/busybox "$runtime/usr/bin/busybox"
    ln -s busybox "$runtime/usr/bin/sh"
    cat >"$runtime/metadata" <<META
[Runtime]
name=org.rachi.Test.Platform
runtime=org.rachi.Test.Platform/$arch/1
sdk=org.rachi.Test.Platform/$arch/1
META
    printf '#!/bin/sh\necho rachi-test-flatpak\n' >"$app/files/bin/rachi-test"
    chmod 755 "$app/files/bin/rachi-test"
    cat >"$app/export/share/applications/org.rachi.Test.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Rachi test
Exec=rachi-test
DESKTOP
    cat >"$app/metadata" <<META
[Application]
name=org.rachi.Test
runtime=org.rachi.Test.Platform/$arch/1
sdk=org.rachi.Test.Platform/$arch/1
command=rachi-test
META
    mkdir -p "$content/flatpak"
    flatpak build-export --runtime "$content/flatpak/repo" "$runtime" 1 >/dev/null
    flatpak build-export "$content/flatpak/repo" "$app" 1 >/dev/null
    flatpak build-update-repo "$content/flatpak/repo" >/dev/null
}

build_mise_archive() {
    local source="$work/mise/rachi-hello-1.0.0"
    mkdir -p "$source/bin" "$content/mise"
    printf '#!/bin/sh\necho rachi-hello 1.0.0\n' >"$source/bin/rachi-hello"
    chmod 755 "$source/bin/rachi-hello"
    find "$source" -exec touch -h -d "@$fixed_time" {} +
    tar -C "$work/mise" --owner=0 --group=0 --numeric-owner --sort=name -czf \
        "$content/mise/rachi-hello-1.0.0.tar.gz" rachi-hello-1.0.0
    (cd "$content/mise" && sha256sum rachi-hello-1.0.0.tar.gz >rachi-hello-1.0.0.tar.gz.sha256)
}

build_oci_archive() {
    local rootfs="$work/oci/rootfs"
    mkdir -p "$rootfs/bin" "$rootfs/srv" "$rootfs/data" "$content/oci"
    cp /usr/bin/busybox "$rootfs/bin/busybox"
    ln -s busybox "$rootfs/bin/sh"
    echo "rachi-test" >"$rootfs/srv/index.html"
    tar -C "$rootfs" -cf "$work/oci/rootfs.tar" .
    podman --storage-driver vfs import \
        --change 'CMD ["/bin/busybox","httpd","-f","-p","8080","-h","/srv"]' \
        --change 'VOLUME /data' \
        --change 'EXPOSE 8080' \
        "$work/oci/rootfs.tar" localhost/rachi-test:1 >/dev/null
    podman --storage-driver vfs save --output "$content/oci/rachi-test-1.tar" localhost/rachi-test:1
}

write_manifest() {
    local manifest="$content/fixtures.json"
    CONTENT="$content" LABEL="$label" SLOW_SECONDS="$slow_seconds" python3 -I - >"$manifest" <<'PYTHON'
import hashlib, json, os, re

root = os.environ["CONTENT"]

def sha256(relative):
    digest = hashlib.sha256()
    with open(os.path.join(root, relative), "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()

def package_files(directory):
    files = {}
    for name in sorted(os.listdir(os.path.join(root, directory))):
        match = re.match(r"(.+)-([^-]+-\d+)-any\.pkg\.tar\.zst$", name)
        if match:
            files[match.group(1)] = {"version": match.group(2), "file": f"{directory}/{name}",
                                     "sha256": sha256(f"{directory}/{name}")}
    return files

tools = sorted(name for name in os.listdir(os.path.join(root, "tools")) if ".pkg.tar." in name)
manifest = {
    "label": os.environ["LABEL"],
    "pacman": {
        "repository": "rachi-test",
        "directory": "repo",
        "next_directory": "repo-next",
        "database": "rachi-test.db",
        "packages": package_files("repo"),
        "next_packages": package_files("repo-next"),
        "slow_package": "rachi-test-slow",
        "slow_post_install_seconds": int(os.environ["SLOW_SECONDS"]),
    },
    "tools": {
        "repository": "rachi-tools",
        "directory": "tools",
        "database": "rachi-tools.db",
        "packages": ["flatpak", "mise", "podman"],
        "files": tools,
    },
    "flatpak": {
        "repository": "flatpak/repo",
        "remote": "rachi-test",
        "application": "org.rachi.Test",
        "runtime": "org.rachi.Test.Platform",
        "branch": "1",
    },
    "mise": {
        "tool": "rachi-hello",
        "version": "1.0.0",
        "archive": "mise/rachi-hello-1.0.0.tar.gz",
        "sha256": sha256("mise/rachi-hello-1.0.0.tar.gz"),
        "sha256_file": "mise/rachi-hello-1.0.0.tar.gz.sha256",
        "executable": "rachi-hello",
    },
    "oci": {
        "archive": "oci/rachi-test-1.tar",
        "sha256": sha256("oci/rachi-test-1.tar"),
        "image": "localhost/rachi-test:1",
        "volume": "/data",
        "port": 8080,
    },
}
print(json.dumps(manifest, indent=2))
PYTHON
}

# make_image <directory> <image>: the smallest ext4 the content fits in.
make_image() {
    local directory="$1" image="$2" inodes bytes
    inodes=$(( $(find "$directory" | wc -l) + 64 ))
    bytes=$(( $(du -s --block-size=4096 "$directory" | cut -f1) * 4096 ))
    bytes=$(( bytes + bytes / 50 + 2 * 1024 * 1024 ))
    while :; do
        rm -f "$image"
        truncate -s "$bytes" "$image"
        if mke2fs -q -t ext4 -L "$label" -O ^has_journal -m 0 -b 4096 -N "$inodes" \
            -E root_owner=0:0 -d "$directory" "$image" 2>"$work/mke2fs.log"; then
            break
        fi
        bytes=$(( bytes + bytes / 20 ))
    done
}

inside_build() {
    work="$(mktemp -d)"
    content="$work/content"
    mkdir -p "$content"
    build_pacman_repositories
    build_tools_repository
    install_tools "$content"
    build_flatpak_repository
    build_mise_archive
    build_oci_archive
    write_manifest
    make_image "$content" /out/pkg-fixtures.img.tmp
    mv /out/pkg-fixtures.img.tmp /out/pkg-fixtures.img
    echo "fixtures image: $(du -h --apparent-size /out/pkg-fixtures.img | cut -f1)"
}

# ---------------------------------------------------------------------------
# Inside the container: check (no network)
# ---------------------------------------------------------------------------

failures=0
# step <title> <command...>: one line of verdict per step, command output only on failure.
step() {
    local title="$1"
    shift
    if "$@" >"$work/step.log" 2>&1; then
        echo "ok    $title"
    else
        echo "FAIL  $title"
        sed 's/^/      /' "$work/step.log"
        failures=$((failures + 1))
    fi
}

# json_value <key path...>: a value of fixtures.json.
json_value() {
    python3 -I -c 'import json, sys
value = json.load(open(sys.argv[1]))
for key in sys.argv[2:]:
    value = value[key]
print(value)' "$fixtures/fixtures.json" "$@"
}

check_no_network() {
    ! timeout 5 bash -c 'exec 3<>/dev/tcp/1.1.1.1/53' 2>/dev/null
}

check_label() {
    [ "$(dumpe2fs -h "$image" 2>/dev/null | sed -n 's/^Filesystem volume name: *//p')" = "$label" ]
}

check_pacman() {
    local root="$work/pacman-root" repo next version
    repo="$(json_value pacman directory)"
    next="$(json_value pacman next_directory)"
    # The update is only seen when the newer repository has a newer database file.
    [ "$(stat -c %Y "$fixtures/$next/rachi-test.db.tar.gz")" -ge \
        $(( $(stat -c %Y "$fixtures/$repo/rachi-test.db.tar.gz") + 86400 )) ]
    mkdir -p "$root/var/lib/pacman" "$work/pacman-cache" "$work/pacman-hooks"
    pacman_config "$work/repo.conf" rachi-test "$fixtures/$repo"
    pacman_config "$work/next.conf" rachi-test "$fixtures/$next"
    local common=(--root "$root" --dbpath "$root/var/lib/pacman" --cachedir "$work/pacman-cache"
        --hookdir "$work/pacman-hooks" --noconfirm --disable-sandbox)
    pacman "${common[@]}" --config "$work/repo.conf" -Sy rachi-test-b
    local query=(pacman --config "$work/repo.conf" --root "$root" --dbpath "$root/var/lib/pacman" -Q)
    "${query[@]}" rachi-test-a rachi-test-b
    version="$("${query[@]}" rachi-test-a)"
    [ "$version" = "rachi-test-a 1.0-1" ]
    pacman "${common[@]}" --config "$work/next.conf" -Syu
    version="$("${query[@]}" rachi-test-a)"
    [ "$version" = "rachi-test-a 2.0-1" ]
    "${query[@]}" rachi-test-b
    pacman --config "$work/next.conf" --dbpath "$root/var/lib/pacman" -Ss '^rachi-test-slow$' \
        | grep -q rachi-test-slow
}

check_tools_installed() {
    flatpak --version && mise --version && podman --version
}

check_flatpak() {
    local application remote
    application="$(json_value flatpak application)"
    remote="$(json_value flatpak remote)"
    flatpak remote-add --user --no-gpg-verify "$remote" "file://$fixtures/$(json_value flatpak repository)"
    flatpak install --user --noninteractive "$remote" "$application"
    flatpak list --user --app --columns=application | grep -qx "$application"
}

check_flatpak_run() {
    [ "$(flatpak run --user "$(json_value flatpak application)")" = "rachi-test-flatpak" ]
}

check_mise() {
    local tool version archive sum
    tool="$(json_value mise tool)"
    version="$(json_value mise version)"
    archive="$fixtures/$(json_value mise archive)"
    sum="$(json_value mise sha256)"
    (cd "$fixtures/mise" && sha256sum --check --quiet "$(basename "$(json_value mise sha256_file)")")
    MISE_YES=1 mise use --global "http:${tool}[url=file://$archive,checksum=sha256:$sum]@$version"
    [ "$(MISE_YES=1 mise exec -- "$(json_value mise executable)")" = "$tool $version" ]
}

check_oci() {
    local archive image container="rachi-fixture-service" status
    archive="$fixtures/$(json_value oci archive)"
    image="$(json_value oci image)"
    podman --storage-driver vfs load --input "$archive"
    podman --storage-driver vfs image exists "$image"
    podman --storage-driver vfs image inspect --format '{{json .Config.Volumes}}' "$image" \
        | grep -q '"/data"'
    podman --storage-driver vfs run --detach --name "$container" --pull never --network none "$image"
    sleep 3
    status="$(podman --storage-driver vfs inspect --format '{{.State.Status}}' "$container")"
    podman --storage-driver vfs rm --force "$container" >/dev/null
    [ "$status" = "running" ]
}

inside_check() {
    work="$(mktemp -d)"
    fixtures="$work/fixtures"
    image=/out/pkg-fixtures.img
    mkdir -p "$fixtures"
    export HOME="$work/home" XDG_RUNTIME_DIR="$work/run"
    mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
    chmod 700 "$XDG_RUNTIME_DIR"

    step "no network in this container" check_no_network
    step "filesystem label is $label" check_label
    # The image cannot be mounted without root: read it out with debugfs.
    step "content read out of the image" debugfs -R "rdump / $fixtures" "$image"
    step "pacman: install b with its dependency a from repo/, update a to 2.0 from repo-next/" check_pacman
    step "tools/: flatpak, mise and podman install from the rachi-tools repository only" install_tools "$fixtures"
    step "flatpak --user: install the application and its runtime from the file:// remote" check_flatpak
    step "flatpak run (needs nested namespaces; a failure here is a limit of the container)" check_flatpak_run
    step "mise use: install the tool from file:// with its checksum, run it" check_mise
    step "podman: load the image, it declares VOLUME /data and stays up" check_oci
    echo "not checked here: booting the image in a guest, mounting it, quadlet and systemd units"
    [ "$failures" -eq 0 ]
}

# ---------------------------------------------------------------------------
# On the host
# ---------------------------------------------------------------------------

run_in_container() { # <inside mode> <extra podman arguments...>
    local inside="$1"
    shift
    exec podman run --rm --privileged --security-opt label=disable \
        --volume "$script:/pkg-fixtures.sh:ro" --volume "$out_dir:/out" "$@" \
        "$dev_image" timeout 1800 bash /pkg-fixtures.sh --inside "$inside"
}

host_main() {
    script="$(realpath "$0")"
    cd "$(dirname "$0")/.."
    out_dir="$PWD/out"
    local image="$out_dir/pkg-fixtures.img" stamp="$out_dir/pkg-fixtures.img.inputs" inputs
    mkdir -p "$out_dir"
    podman image exists "$dev_image" || podman build --quiet --tag "$dev_image" scripts/dev-shell >/dev/null
    if [ "$mode" = check ]; then
        [ -f "$image" ] || { echo "no $image: build it first with scripts/pkg-fixtures.sh" >&2; exit 1; }
        run_in_container check --network none
    fi
    inputs="$(sha256sum "$script" | cut -d' ' -f1)"
    if [ "$mode" = build ] && [ -f "$image" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$inputs" ]; then
        echo "up to date: $image ($(du -h --apparent-size "$image" | cut -f1)); --force rebuilds"
        exit 0
    fi
    rm -f "$stamp"
    podman run --rm --privileged --security-opt label=disable \
        --volume "$script:/pkg-fixtures.sh:ro" --volume "$out_dir:/out" \
        "$dev_image" timeout 1800 bash /pkg-fixtures.sh --inside build
    echo "$inputs" >"$stamp"
}

case "$mode" in
    inside-build) inside_build ;;
    inside-check) inside_check ;;
    *) host_main ;;
esac
