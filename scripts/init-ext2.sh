#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 1 ]]; then echo "用法 $0 新镜像路径" >&2; exit 2; fi
dest=$1
[[ ! -e "$dest" && ! -L "$dest" ]] || { echo "镜像已存在：$dest" >&2; exit 2; }
stage=$(mktemp -d "$(dirname -- "$dest")/.ext2.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/tree/fixtures"
printf 'Hello, Ext2!' > "$stage/tree/hello_ext2.txt"
python3 - "$stage/tree/fixtures/bytes.txt" <<'PY'
from pathlib import Path
import sys
Path(sys.argv[1]).write_bytes(bytes((offset * 29 + 17) % 251 for offset in range(9329)))
PY
truncate -s 32M "$stage/image"
mke2fs -Fq -t ext2 -b 4096 -I 128 -N 512 -O filetype,^resize_inode -d "$stage/tree" "$stage/image"
ln -- "$stage/image" "$dest"
