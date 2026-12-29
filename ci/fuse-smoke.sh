#!/bin/sh
set -eu
d=$(mktemp -d)
mkdir "$d/mnt"
pid=
finish() {
    if mountpoint -q "$d/mnt"; then fusermount3 -u "$d/mnt" || return; fi
    if [ -n "$pid" ]; then wait "$pid" || true; fi
    rm -rf "$d"
}
trap finish EXIT
mount_image() {
    agefs-fuse "$d/data" "$d/mnt" "$@" &
    pid=$!
    for _ in $(seq 1 100); do
        if mountpoint -q "$d/mnt"; then return; fi
        kill -0 "$pid"
        sleep 0.05
    done
    echo "FUSE mount timeout" >&2
    exit 1
}
unmount_image() {
    fusermount3 -u "$d/mnt"
    wait "$pid"
    pid=
}
mkfs.agefs "$d/data" 32 zstd
mount_image --nvme
python3 - "$d/mnt" <<'PY'
import os,sys,pathlib
root=pathlib.Path(sys.argv[1])
p=root/'nested'
p.mkdir()
f=p/'a'
with f.open('wb') as h:
    h.write(bytes(range(251))*1300)
    h.seek(524288)
    h.write(b'AGE2')
    h.flush()
    os.fsync(h.fileno())
assert f.read_bytes()==bytes(range(251))*1300+bytes(524288-251*1300)+b'AGE2'
os.link(f,root/'link')
f.rename(p/'b')
assert (p/'b').stat().st_nlink==2
assert (p/'b').stat().st_ino==(root/'link').stat().st_ino
os.truncate(p/'b',8193)
os.chmod(p/'b',0o640)
os.utime(p/'b',ns=(10**9,20**9))
assert (root/'link').stat().st_mtime_ns==20**9
assert (root/'link').read_bytes()==(bytes(range(251))*1300)[:8193]
assert set(os.listdir(root))=={'nested','link'}
(root/'link').unlink()
(root/'empty').mkdir()
(root/'empty').rmdir()
assert os.statvfs(root).f_bsize==4096
PY
unmount_image
fsck.agefs -n "$d/data"
mount_image --ro --smr
test "$(wc -c < "$d/mnt/nested/b")" = 8193
if touch "$d/mnt/forbidden" 2>/dev/null; then exit 1; fi
unmount_image
echo "FUSE mount, POSIX operations and read-only remount passed"
