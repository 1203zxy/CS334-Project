#!/usr/bin/env bash
# Download Ubuntu's pinned ApacheBench and APR libraries without installing packages.
set -euo pipefail
[[ $# == 1 ]] || { echo "用法：scripts/prepare-benchmark-tools.sh 输出目录" >&2; exit 2; }
output=$(realpath -m -- "$1")
root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo "固定 ApacheBench 工件使用 Ubuntu x86_64" >&2; exit 3; }
mkdir -- "$output"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
python3 - "$root/versions.json" > "$work/packages" <<'PY'
from pathlib import Path
import json
import sys
spec = json.loads(Path(sys.argv[1]).read_text())["apachebench"]
for pin in (spec, *spec["libraries"].values()):
    print(f"{pin['package']}={pin['version']}")
PY
cd "$work"
mapfile -t packages < packages
apt-get download "${packages[@]}"
dpkg-deb -x "$(find . -maxdepth 1 -name 'apache2-utils_*.deb' -print -quit)" "$work/extract"
for deb in libapr*.deb; do dpkg-deb -x "$deb" "$work/extract"; done
install -Dm755 "$work/extract/usr/bin/ab" "$output/bin/ab"
mkdir "$output/lib"
for lib in libapr-1.so.0 libaprutil-1.so.0; do
    install -m644 "$(realpath "$work/extract/usr/lib/x86_64-linux-gnu/$lib")" "$output/lib/$lib"
done
LAB14_AB="$output/bin/ab" LD_LIBRARY_PATH="$output/lib" python3 "$root/tests/pins.py" check-ab
