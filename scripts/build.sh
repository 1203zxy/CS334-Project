#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
scripts/prepare.sh
[[ $(cargo osdk --version) = "cargo-osdk $(python3 tests/pins.py ostd version)" ]] || { echo "需要 cargo-osdk 0.19.0" >&2; exit 3; }
rustc -Vv
cargo osdk --version
if [[ -d user ]]; then bash tools/build-user.sh; fi
mkdir -p .build
tmp=$(mktemp -d "$PWD/.build/probe.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
if command -v riscv64-linux-gnu-gcc >/dev/null; then
    # GNU ld records the input object's basename in each probe's ELF symbol
    # table. Use an explicit stable basename before include_bytes! embeds it.
    riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d \
        -c tests/user/probe.S -o "$tmp/probe.o"
    riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d -nostdlib -static -no-pie \
        -Wl,--build-id=none,-T,tests/user/probe.ld "$tmp/probe.o" -o "$tmp/probe.elf"
    riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d -nostdlib -static -no-pie \
        -Wl,--build-id=none,-T,tests/user/probe.ld,-e,fault_load "$tmp/probe.o" -o "$tmp/fault.elf"
    riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d -nostdlib -static -no-pie \
        -Wl,--build-id=none,-T,tests/user/probe.ld,-e,isolation_start "$tmp/probe.o" -o "$tmp/isolation.elf"
else
    "${CLANG:-clang}" --target=riscv64-linux-gnu -march=rv64gc -mabi=lp64d \
        -c tests/user/probe.S -o "$tmp/probe.o"
    sysroot=$(rustc --print sysroot)
    host=$(rustc -Vv | awk '$1 == "host:" {print $2}')
    "$sysroot/lib/rustlib/$host/bin/rust-lld" -flavor gnu -m elf64lriscv \
        --build-id=none -static -T tests/user/probe.ld "$tmp/probe.o" -o "$tmp/probe.elf"
    "$sysroot/lib/rustlib/$host/bin/rust-lld" -flavor gnu -m elf64lriscv \
        --build-id=none -static -T tests/user/probe.ld -e fault_load "$tmp/probe.o" -o "$tmp/fault.elf"
    "$sysroot/lib/rustlib/$host/bin/rust-lld" -flavor gnu -m elf64lriscv \
        --build-id=none -static -T tests/user/probe.ld -e isolation_start "$tmp/probe.o" -o "$tmp/isolation.elf"
fi
mv -f -- "$tmp/isolation.elf" .build/isolation-probe.elf
mv -f -- "$tmp/fault.elf" .build/fault-probe.elf
mv -f -- "$tmp/probe.elf" .build/user-probe.elf
export OSDK_BUILD_USERNAME=course OSDK_BUILD_HOSTNAME=reproducible
OSDK_BUILD_RUSTC=$(rustc --version)
export OSDK_BUILD_RUSTC
# Keep the project checkout path out of the compiler's emitted files. Cargo
# appends this flag to the target flags in .cargo/config.toml.
path_config=$(python3 -c '
import json, os
flag = "--remap-path-prefix=" + os.getcwd() + "=/course/ostd-final-starter"
print("target.riscv64imac-unknown-none-elf.rustflags = " + json.dumps([flag], ensure_ascii=False))
')
exec cargo --config "$path_config" build --locked --release -Zbuild-std=core,alloc,compiler_builtins \
    -Zbuild-std-features=compiler-builtins-mem
