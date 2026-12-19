#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
sources=$(realpath "${1:?目录含 busybox.tar.bz2 与 sqlite.tar.gz}")
out=$(realpath -m "${2:?输出目录}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$out"
cd "$sources"
sha256sum -c - <<'SHA'
b8cc24c9574d809e7279c3be349795c5d5ceb6fdf19ca709f80cde50e47de314  busybox.tar.bz2
926ef8d3eab93fbf6e06011901273eec076b25594a4e1cdadd50c987f4f6d64e  sqlite.tar.gz
SHA
printf 'bcb4a3123b60db648e748837f5c46092e23a3b35d970f7da5e62c42809f18185  %s\n' "$root/speedtest1.c" | sha256sum -c -
tar -xf busybox.tar.bz2 -C "$work"
tar -xf sqlite.tar.gz -C "$work"
prefix=${CROSS_COMPILE:-riscv64-linux-gnu-}
"${prefix}gcc" --version | sed -n '1p'
cd "$work/busybox-1.36.1"
make allnoconfig >/dev/null
python3 - "$root/busybox-options.txt" <<'PY'
from pathlib import Path
import re, sys
options=Path(sys.argv[1]).read_text().splitlines()
f=Path('.config')
text=f.read_text()
for name in options:
    text,count=re.subn(rf'^(?:# {re.escape(name)} is not set|{re.escape(name)}=.*)$',f'{name}=y',text,flags=re.M)
    if count==0:
        text+=f'{name}=y\n'
f.write_text(text)
PY
make oldconfig </dev/null > "$out/busybox-config.log"
make -j4 CROSS_COMPILE="$prefix" KCONFIG_NOTIMESTAMP=1 > "$out/busybox-build.log" 2>&1
install -m755 busybox "$out/busybox"
cp .config "$out/busybox.config"
cp LICENSE "$out/BUSYBOX-LICENSE"
cd "$work/sqlite-autoconf-3540100"
"${prefix}gcc" -O2 -static -pthread -Wl,--build-id=none -DSQLITE_THREADSAFE=0 \
    -I . sqlite3.c "$root/speedtest1.c" -lm -ldl -o "$out/speedtest1"
(cd "$out" && sha256sum busybox speedtest1 busybox.config BUSYBOX-LICENSE > artifacts.txt)
