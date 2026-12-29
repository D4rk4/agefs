#!/bin/sh
# Exercise the exact Debian executables with their matching shared libraries.
# The unprivileged runner's fusermount3 handles kernel mounts outside Docker.
set -eu
d="$PWD/target/fuse-runtime"
mkdir -p "$d/bin"
for name in agefs-fuse mkfs.agefs fsck.agefs; do
    cat > "$d/bin/$name" <<'WRAPPER'
#!/bin/sh
set -eu
d=$(dirname "$0")/..
exec "$d/ld-linux-x86-64.so.2" --library-path "$d" "$d/$(basename "$0")" "$@"
WRAPPER
    chmod +x "$d/bin/$name"
done
export PATH="$d/bin:$PATH"
sh ci/fuse-smoke.sh
mv "$d/agefs-fuse.coverage" "$d/agefs-fuse"
export GCOV_PREFIX="$PWD/coverage" GCOV_PREFIX_STRIP=2
probe=$(mktemp -d)
trap 'rm -rf "$probe"' EXIT
mkfs.agefs "$probe/image" 1
agefs-fuse --probe "$probe/image"
fsck.agefs -n "$probe/image"
sh ci/fuse-smoke.sh
docker run --rm -v "$PWD:/src" -w /src debian:13-slim sh -ec '
apt-get update -qq
apt-get install -y --no-install-recommends gcc >/dev/null
gcov -b -c -o coverage tests/fuse_callbacks.c > coverage/gcov.txt
cat coverage/gcov.txt
mv fuse.c.gcov coverage/
test -s coverage/fuse.c.gcov
if grep -E "#####|=====" coverage/fuse.c.gcov; then exit 1; fi
rm -f coverage/fuse_callbacks.o'
