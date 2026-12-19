#!/usr/bin/env bash
set -euo pipefail
[[ $# -eq 1 && $EUID != 0 ]] || { echo "用法：在工作虚拟机以普通用户运行 $0 解包目录" >&2; exit 2; }
out=$(mkdir -p -- "$1"; cd -- "$1"; pwd -P)
version=3.0.13-0ubuntu3.16
name="libssl-dev_${version}_riscv64.deb"
hash=93baeebb2e8a4d8393d98e8c0138baff7bbbe89c9fe5f8a60d4e433a2bb143d0
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
if [[ -n ${OPENSSL_DEB:-} ]]; then
    cp -- "$OPENSSL_DEB" "$tmp/$name"
else
    curl -fLsS --proto '=https' --connect-timeout 15 --max-time 240 \
        "https://ports.ubuntu.com/ubuntu-ports/pool/main/o/openssl/$name" -o "$tmp/$name"
fi
printf '%s  %s\n' "$hash" "$tmp/$name" | sha256sum -c - >&2
test "$(dpkg-deb -f "$tmp/$name" Version)" = "$version"
test "$(dpkg-deb -f "$tmp/$name" Architecture)" = riscv64
dpkg-deb -x "$tmp/$name" "$out"
printf '%s\n' "$out"
