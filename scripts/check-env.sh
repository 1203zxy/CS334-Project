#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
printf '路径 %s\n' "$(pwd -P)"
uname -smr
for tool in bash python3 curl shasum tar patch rustc cargo qemu-system-riscv64; do
    command -v "$tool" >/dev/null || { echo "缺少 $tool" >&2; exit 1; }
done
python3 tests/pins.py check-tools
rustc -Vv
rustc --version | grep -F "$(python3 tests/pins.py rust commit)"
test "$(cargo osdk --version)" = "cargo-osdk $(python3 tests/pins.py ostd version)"
cargo osdk --version
if [[ -d user ]]; then
    command -v "${RISCV_GCC:-riscv64-linux-gnu-gcc}" >/dev/null || exit 3
fi
qemu-system-riscv64 --version
if command -v riscv64-linux-gnu-gcc >/dev/null; then
    riscv64-linux-gnu-gcc --version
else
    "${CLANG:-clang}" --version
fi
