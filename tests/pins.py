"""Common release pins for offline builders, guests and benchmarks."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "versions.json"
RAW = MANIFEST.read_bytes()
VERSIONS = json.loads(RAW)
MANIFEST_SHA256 = hashlib.sha256(RAW).hexdigest()


class PinError(ValueError):
    pass


def sha256(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify(path, expected):
    if not Path(path).is_file() or sha256(path) != expected:
        raise PinError(f"固定工件缺失或摘要不符 {path}")
    return expected


def apachebench():
    program = os.environ.get("LAB14_AB") or shutil.which("ab")
    if not program:
        raise PinError("缺少固定版本的 ApacheBench")
    program = str(Path(program).resolve())
    spec = VERSIONS["apachebench"]
    sha = verify(program, spec["sha256"])
    listing = subprocess.check_output(["ldd", program], text=True, timeout=8)
    libraries = {}
    for name, pin in spec["libraries"].items():
        match = re.search(rf"^\s*{re.escape(name)}\s+=>\s+(/\S+)", listing, re.M)
        if match is None:
            raise PinError(f"缺少 ApacheBench 固定运行库 {name}")
        libraries[name] = verify(match[1], pin["sha256"])
    banner = subprocess.check_output([program, "-V"], text=True, timeout=8).splitlines()[0]
    if banner != spec["tool_banner"]:
        raise PinError("ApacheBench 版本标识不符")
    return program, {"sha256": sha, "libraries": libraries, "banner": banner,
                     "package_version": spec["version"]}


def check_tools():
    if sys.platform != "linux":
        return
    for key, executable in (("qemu", "qemu-system-riscv64"), ("gcc", "riscv64-linux-gnu-gcc")):
        spec = VERSIONS[key]
        line = subprocess.check_output([executable, "--version"], text=True, timeout=8).splitlines()[0]
        if spec["version"] not in line:
            raise PinError(f"{executable} 需要 {spec['version']}，实测 {line}")
        if "sha256" in spec:
            verify(shutil.which(executable), spec["sha256"])
    firmware = VERSIONS["qemu"]
    if "firmware_sha256" in firmware:
        verify(firmware["firmware_path"], firmware["firmware_sha256"])


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["check-tools"]:
            check_tools()
        elif sys.argv[1:] == ["check-ab"]:
            print(json.dumps(apachebench()[1]))
        else:
            node = VERSIONS
            for key in sys.argv[1:]:
                node = node[key]
            print(node if isinstance(node, str) else json.dumps(node))
    except (PinError, OSError, subprocess.SubprocessError) as err:
        print(err, file=sys.stderr)
        sys.exit(3)
