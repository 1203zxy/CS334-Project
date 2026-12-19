#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
[[ $# -ge 1 && $# -le 2 && $(uname -s) == Linux && $EUID != 0 ]] ||
    { echo "用法：在工作虚拟机中，以普通用户运行 $0 输出目录 [sqlite|nginx]" >&2; exit 2; }
out=$(mkdir -p -- "$1"; cd -- "$1" && pwd -P)
[[ "$out" != *' '* ]] || { echo "应用构建路径不能有空格" >&2; exit 2; }
mkdir -p "$out"/{downloads,bin,licenses}
stage=$(mktemp -d "$out/build.XXXXXX")
selection=${2:-all}
case "$selection" in all|sqlite|nginx) ;; *) exit 2 ;; esac
jobs=${JOBS:-3}
cc=riscv64-linux-gnu-gcc
cxx=riscv64-linux-gnu-g++
{
    "$cc" -v
    "$cxx" -v
    qemu-system-riscv64 --version
    dpkg-query -W gcc-riscv64-linux-gnu g++-riscv64-linux-gnu binutils-riscv64-linux-gnu libc6-dev-riscv64-cross
} > "$out/toolchain-$selection.log" 2>&1
while IFS=$'\t' read -r name version url sha; do
    file="$out/downloads/$name.tar.gz"
    if [[ ! -f "$file" ]]; then
        curl -fLsS --proto '=https' --connect-timeout 15 --max-time 300 "$url" -o "$file.part"
        mv -- "$file.part" "$file"
    fi
    printf '%s  %s\n' "$sha" "$file" | sha256sum -c -
    mkdir "$stage/$name"
    tar -xzf "$file" --strip-components=1 -C "$stage/$name"
done < "$root/sources.tsv"
if [[ "$selection" == all || "$selection" == sqlite ]]; then
(
    cd "$stage/sqlite"
    "$cc" -static -O2 -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DQS=0 \
        shell.c sqlite3.c -I. -pthread -lm -o "$out/bin/sqlite3"
)
fi
if [[ "$selection" == all || "$selection" == nginx ]]; then
(
    cd "$stage/nginx"
    python3 "$root/apps/nginx-configure.patch.py"
    ./configure --crossbuild=Linux::riscv64 --with-cc="$cc" --with-ld-opt=-static \
        --prefix=/opt/final --without-http_rewrite_module --without-http_gzip_module \
        --without-pcre --without-http_upstream_zone_module
    make -j"$jobs"
    install -m755 objs/nginx "$out/bin/nginx"
    cp LICENSE "$out/licenses/nginx.txt"
)
fi

if [[ "$selection" == all ]]; then
(
    cd "$out"
    for binary in bin/*; do
        file "$binary"
        riscv64-linux-gnu-readelf -h "$binary" | grep 'RISC-V'
        if riscv64-linux-gnu-readelf -l "$binary" | grep -q ' INTERP '; then
            echo "工件有动态解释器：$binary" >&2; exit 1
        fi
    done
    sha256sum bin/* > binaries.sha256
)
fi
