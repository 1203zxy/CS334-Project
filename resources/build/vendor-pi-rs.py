#!/usr/bin/env python3
"""Prepare verified crates for an offline cross build from the pinned lockfile."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tomllib


src, cache, out = map(Path, sys.argv[1:])
cache.mkdir(exist_ok=True)
out.mkdir()
packages = [p for p in tomllib.loads((src/'Cargo.lock').read_text())['package'] if 'source' in p]
assert all(p['source'] == 'registry+https://github.com/rust-lang/crates.io-index' for p in packages)


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f,'sha256').hexdigest()


def vendor(p):
    name = p['name']
    tag = f"{name}-{p['version']}"
    cached = cache/f'{tag}.crate'
    if not cached.is_file() or digest(cached) != p['checksum']:
        stage = cached.with_suffix('.tmp')
        subprocess.run(['curl','-fLsS','--connect-timeout','8','--max-time','75','--retry','2',
                        f'https://static.crates.io/crates/{name}/{tag}.crate','-o',str(stage)],check=True)
        if digest(stage) != p['checksum']:
            raise ValueError(f'archive hash mismatch: {tag}')
        stage.replace(cached)
    with tarfile.open(cached,'r:gz') as tar:
        members = tar.getmembers()
        if any(not m.name.startswith(f'{tag}/') or not (m.isfile() or m.isdir()) for m in members):
            raise ValueError(f'layout or entry type mismatch: {tag}')
        tar.extractall(out,filter='data')
    root = out/tag
    contents = {str(path.relative_to(root)):digest(path) for path in root.rglob('*') if path.is_file()}
    (root/'.cargo-checksum.json').write_text(json.dumps({'files':contents,'package':p['checksum']})+'\n')
    return tag


with ThreadPoolExecutor(max_workers=12) as pool:
    for tag in pool.map(vendor, packages):
        print(tag,flush=True)
