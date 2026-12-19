#!/usr/bin/env python3
"""Only run upstream configure probes with qemu-user, preserving source probes."""

from pathlib import Path

for file in ("auto/feature", "auto/endianness", "auto/types/sizeof"):
    path = Path(file)
    original = path.read_text()
    updated = original.replace("/bin/sh -c $NGX_AUTOTEST", "qemu-riscv64 -L /usr/riscv64-linux-gnu $NGX_AUTOTEST")
    updated = updated.replace("if $NGX_AUTOTEST >", "if qemu-riscv64 -L /usr/riscv64-linux-gnu $NGX_AUTOTEST >")
    updated = updated.replace('`$NGX_AUTOTEST`', '`qemu-riscv64 -L /usr/riscv64-linux-gnu $NGX_AUTOTEST`')
    if updated == original:
        raise SystemExit(f"没有应用预期的交叉配置修改：{file}")
    path.write_text(updated)
