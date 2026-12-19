#!/usr/bin/env bash
set -euo pipefail
image=$(realpath "${1:?指定已初始化的 Ext2 镜像}")
[[ -f $image && $image != *,* ]]
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
exec qemu-system-riscv64 -machine virt,aia=none -m 256M -smp 2 -accel tcg,thread=multi     -serial stdio -display none -monitor none -nodefaults -net none -no-reboot     -global virtio-mmio.force-legacy=false -kernel target/riscv64imac-unknown-none-elf/release/ostd-final-starter     -append lab14.shell=1 -drive "if=none,id=lab14,file=$image,format=raw,readonly=on"     -device virtio-blk-device,drive=lab14
