#!/usr/bin/env bash
# 从固定版本的公开源码重新构建 pi-rs。
set -euo pipefail
export LC_ALL=C
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
out=${1:?新建输出目录}
mkdir -- "$out"
out=$(realpath "$out")
pin=7affb2f9edcea842cee8e846992b8a9dc93e18c9
git init "$out/source"
git -C "$out/source" fetch --depth 1 https://github.com/hakergeniusz/pi-rs.git "$pin"
git -C "$out/source" checkout --detach "$pin"
test "$(git -C "$out/source" rev-parse HEAD)" = "$pin"
cmp "$root/agent/licenses/Cargo.lock" "$out/source/Cargo.lock"
tool=nightly-2026-04-03
rustup toolchain install "$tool" --profile minimal --component rust-src
sysroot=$(rustc +"$tool" --print sysroot)
mkdir "$out/cache" "$out/.cargo"
python3 "$root/build/vendor-pi-rs.py" "$out/source" "$out/cache" "$out/vendor-app"
python3 "$root/build/vendor-pi-rs.py" "$sysroot/lib/rustlib/src/rust/library" "$out/cache" "$out/vendor-std"
mkdir "$out/vendor"
for dir in "$out"/vendor-{app,std}/*; do
    name=${dir##*/}
    if [[ -d "$out/vendor/$name" ]]; then
        cmp "$dir/.cargo-checksum.json" "$out/vendor/$name/.cargo-checksum.json"
    else
        mv -- "$dir" "$out/vendor/$name"
    fi
done
# Escape the path as a TOML-compatible UTF-8 basic string.
python3 - "$out" <<'PY'
import json
from pathlib import Path
import sys
out = Path(sys.argv[1])
(out / ".cargo/config.toml").write_text(
    "[source.crates-io]\nreplace-with = 'course-vendor'\n"
    "[source.course-vendor]\ndirectory = " + json.dumps(str(out / "vendor"), ensure_ascii=False) + "\n")
PY
cd "$out/source"
export CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0
export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_GNU_LINKER=riscv64-linux-gnu-gcc
export CC_riscv64gc_unknown_linux_gnu=riscv64-linux-gnu-gcc
export AR_riscv64gc_unknown_linux_gnu=riscv64-linux-gnu-ar
export CARGO_PROFILE_RELEASE_OPT_LEVEL=1 CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 RUSTFLAGS='-C link-arg=-latomic'
timeout -k 10 850 cargo +"$tool" build --offline --locked --release --jobs 2 \
    --target riscv64gc-unknown-linux-gnu -p pi-coding-agent --bin pi --no-default-features \
    --ignore-rust-version -Zbuild-std=std,panic_unwind
cp target/riscv64gc-unknown-linux-gnu/release/pi "$out/pi-rs"
riscv64-linux-gnu-readelf -W -h -l -d "$out/pi-rs" > "$out/pi-rs-readelf.log"
sha256sum "$out/pi-rs"
