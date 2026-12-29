#!/bin/sh
# Run only in a disposable Debian 13 build environment.
set -eu
cd "$(dirname "$0")/.."
. /etc/os-release
test "$VERSION_ID" = 13
test "$(dpkg --print-architecture)" = amd64
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends build-essential cargo rustc libfuse3-dev fuse3 libzstd-dev pkg-config python3 llvm-19 util-linux
mkdir -p dist coverage
cargo test --locked --offline --release --features volume,host-zstd -- --nocapture
cargo test --locked --offline --release --manifest-path host/Cargo.toml
cargo build --locked --offline --release --manifest-path host/Cargo.toml
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
pkg="$root/pkg"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/sbin" "$pkg/usr/bin" "$pkg/usr/share/doc/agefs"
for t in mkfs fsck; do
    install -m755 "host/target/release/$t-agefs" "$pkg/usr/sbin/$t.agefs"
done
cc -std=c11 -O2 -Wall -Wextra -Werror $(pkg-config --cflags fuse3) host/fuse.c \
    host/target/release/libagefs_host.a $(pkg-config --libs fuse3) -lzstd -ldl -lpthread -lm -o "$pkg/usr/bin/agefs-fuse"
strip --strip-unneeded "$pkg/usr/bin/agefs-fuse" "$pkg/usr/sbin/"*.agefs
cp README.md AGE2.md NTFS2000.md vendor/blake3/LICENSE_CC0 "$pkg/usr/share/doc/agefs/"
version="0.1.0~exp+${GITHUB_SHA:-${CI_COMMIT_SHORT_SHA:-local}}"
# Resolve the exact SONAME package names in the build distribution.
mkdir "$root/debian"
printf 'Source: agefs\n\nPackage: agefs\nArchitecture: amd64\n' > "$root/debian/control"
deps=$(cd "$root" && dpkg-shlibdeps -O pkg/usr/bin/agefs-fuse pkg/usr/sbin/*.agefs)
case "$deps" in shlibs:Depends=*) deps=${deps#shlibs:Depends=} ;; *) exit 1 ;; esac
test -n "$deps"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: agefs
Version: $version
Section: admin
Priority: optional
Architecture: amd64
Maintainer: AgeFS contributors <1151390+D4rk4@users.noreply.github.com>
Depends: $deps, fuse3
Description: Experimental AgeFS image tools and foreground FUSE3 mount
 CoW filesystem for disposable AGE2 disk images. Development build.
CONTROL
deb="dist/agefs_${version}_amd64.deb"
dpkg-deb --root-owner-group --build "$pkg" "$deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
dpkg -i "$deb"
(cd dist && sha256sum "$(basename "$deb")" > SHA256SUMS)
mkfs.agefs "$root/check" 8 zle
fsck.agefs -n "$root/check"
if [ "${EXPORT_FUSE:-0}" = 1 ]; then
    d="$PWD/target/fuse-runtime"
    mkdir -p "$d"
    cp /usr/bin/agefs-fuse /usr/sbin/*.agefs "$d/"
    # All symlinks resolve inside the packaging container.
    ldd /usr/bin/agefs-fuse /usr/sbin/*.agefs | awk '/=> \// {print $3}' | sort -u |
        while read -r lib; do cp -L "$lib" "$d/"; done
    cp -L /lib64/ld-linux-x86-64.so.2 "$d/"
    cc -std=c11 -O0 -g --coverage $(pkg-config --cflags fuse3) -c tests/fuse_callbacks.c -o coverage/fuse_callbacks.o
    cc --coverage coverage/fuse_callbacks.o host/target/release/libagefs_host.a $(pkg-config --libs fuse3) -lzstd -ldl -lpthread -lm -o "$d/agefs-fuse.coverage"
elif [ "${REQUIRE_FUSE:-0}" = 1 ]; then
    test -c /dev/fuse
    sh ci/fuse-smoke.sh
else
    echo "No live mount requested on this runner. Set REQUIRE_FUSE=1 with /dev/fuse."
fi
LLVM_COV=llvm-cov-19 LLVM_PROFDATA=llvm-profdata-19 sh ci/coverage.sh
