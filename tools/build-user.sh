#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
cc=${RISCV_GCC:-riscv64-linux-gnu-gcc}
command -v "$cc" >/dev/null || { echo "缺少 RV64 Linux 交叉工具链 $cc" >&2; exit 3; }
mkdir -p .build/user
"$cc" --version | sed -n '1p'
for file in user/*.c; do
    name=${file##*/}
    name=${name%.c}
    "$cc" -static -no-pie -Wl,--build-id=none -O2 "$file" -o ".build/user/$name.tmp"
    mv -f -- ".build/user/$name.tmp" ".build/user/$name"
done
