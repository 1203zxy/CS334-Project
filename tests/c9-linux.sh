#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Run the same static RV64 binary in a disposable Alpine initramfs.
set -euo pipefail
out=$(realpath "${1:?provide the c9_probe.py output directory}")
rootfs=${2:?provide Alpine minirootfs tar.gz}
boot=${3:?provide Alpine uboot tar.gz}
test -x "$out/c9"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
python3 - "$rootfs" "$boot" "$tmp/Image" <<'PYTHON'
import gzip
import hashlib
import json
from pathlib import Path
import sys
import tarfile

ref = json.loads(Path("versions.json").read_text())["linux_reference"]
for path, key in zip(sys.argv[1:], ("rootfs", "boot_archive")):
    if hashlib.sha256(Path(path).read_bytes()).hexdigest() != ref[key]["sha256"]:
        sys.exit(f"unexpected digest: {path}")
with tarfile.open(sys.argv[2]) as archive:
    image = gzip.decompress(archive.extractfile("./boot/vmlinuz-lts").read())
if hashlib.sha256(image).hexdigest() != ref["image_sha256"]:
    sys.exit("unexpected kernel image")
Path(sys.argv[3]).write_bytes(image)
PYTHON
mkdir "$tmp/root"
tar --no-same-owner -xf "$rootfs" -C "$tmp/root"
cp "$out/c9" "$tmp/root/c9"
cat > "$tmp/root/init" <<'INIT'
#!/bin/sh
mount -t devtmpfs devtmpfs /dev
exec </dev/console >/dev/console 2>&1
mount -t proc proc /proc
chmod 1777 /tmp
uname -r
cat /etc/alpine-release
addgroup -g 1000 trial && adduser -D -u 1000 -G trial trial &&
    su trial -c 'cd /tmp && id && /c9' && echo 'C9 Linux passed'
poweroff -f
INIT
chmod +x "$tmp/root/init"
(cd "$tmp/root" && find . -print0 | cpio --null -o -H newc --owner=0:0) > "$tmp/initrd"
timeout 45 qemu-system-riscv64 -machine virt -m 256M -smp 2 -nographic -nic none \
    -kernel "$tmp/Image" -initrd "$tmp/initrd" -append 'console=ttyS0 quiet' \
    | tr -d '\r' > "$out/linux.log"
grep -aFx 'c9 ok' "$out/linux.log"
grep -aFx 'C9 Linux passed' "$out/linux.log"
