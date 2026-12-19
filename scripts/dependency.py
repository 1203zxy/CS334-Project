#!/usr/bin/env python3
"""Check the exact extracted tree used by Cargo without changing an existing tree."""
import hashlib
import json
import os
from pathlib import Path
import stat
import sys


def tree(root):
    if root.is_symlink() or not root.is_dir():
        raise ValueError(f"依赖根目录无效：{root}")
    for path in sorted(root.rglob("*")):
        kind = path.lstat().st_mode
        name = path.relative_to(root).as_posix()
        if stat.S_ISLNK(kind):
            yield name, ("link", os.readlink(path))
        elif stat.S_ISREG(kind):
            yield name, ("file", bool(kind & 0o111), hashlib.sha256(path.read_bytes()).hexdigest())
        elif stat.S_ISDIR(kind):
            yield name, ("directory",)
        else:
            raise ValueError(f"意外依赖文件类型：{name}")


def main():
    expected, actual = map(Path, sys.argv[1:])
    canonical = dict(tree(expected))
    if actual.exists() or actual.is_symlink():
        observed = dict(tree(actual))
        changes = [name for name in sorted(canonical.keys() | observed.keys())
                   if canonical.get(name) != observed.get(name)]
        if changes:
            raise ValueError(f"依赖源码与固定归档不一致（{len(changes)} 处）："
                             + "，".join(changes[:8]) + "；现有目录已保留")
    else:
        expected.rename(actual)
    encoded = json.dumps(canonical, ensure_ascii=True, separators=(",", ":")).encode()
    print("ostd_tree_sha256=" + hashlib.sha256(encoded).hexdigest())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as exc:
        sys.exit(str(exc))
