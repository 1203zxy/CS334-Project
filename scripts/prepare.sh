#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
commit=$(python3 tests/pins.py ostd version)
sha=$(python3 tests/pins.py ostd sha256)
archive="$PWD/.deps/asterinas-$commit.tar.gz"
[[ ! -L .deps ]] || { echo ".deps 不允许是链接" >&2; exit 1; }
mkdir -p .deps
tmp=$(mktemp -d "$PWD/.deps/stage.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
[[ ! -L "$archive" ]] || { echo "依赖归档不允许是链接" >&2; exit 1; }
if [[ ! -f "$archive" ]]; then
    [[ ${CARGO_NET_OFFLINE:-false} != true ]] || { echo "离线缓存缺少固定 OSTD 归档" >&2; exit 1; }
    curl --fail --location --proto '=https' --connect-timeout 15 --max-time 300 \
        "$(python3 tests/pins.py ostd url)" -o "$tmp/source.tar.gz"
    mv -- "$tmp/source.tar.gz" "$archive"
fi
actual=$(LC_ALL=C shasum -a 256 -- "$archive")
[[ "${actual%% *}" = "$sha" ]] || { echo "OSTD 源码 SHA-256 不符：$archive" >&2; exit 1; }
patch_file="$PWD/scripts/patches/ostd-riscv-ack-ipi-before-drain.patch"
patch_sha=b4772097944cbf11ec7f88415e918c8d1417b0f11459c193cfff366a937c9099
actual_patch=$(LC_ALL=C shasum -a 256 -- "$patch_file")
[[ "${actual_patch%% *}" = "$patch_sha" ]] || { echo "OSTD 补丁 SHA-256 不符" >&2; exit 1; }
LC_ALL=C tar -xzf "$archive" -C "$tmp"
patch -s -f -p1 -d "$tmp/asterinas-$commit" -i "$patch_file"
printf 'ostd_patch_sha256=%s\n' "$patch_sha"
python3 scripts/dependency.py "$tmp/asterinas-$commit" .deps/asterinas
printf 'ostd_archive_sha256=%s\n' "$sha"
