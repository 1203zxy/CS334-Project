"""Public RV64 application and pthread cases used by scripts/selftest.sh."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

from observe import Runtime, assistant, digest, threads
from runtime import Abort, run

TESTS = Path(__file__).resolve().parent


def verified_assets(resources):
    assets = resources / "agent"
    hashes = json.loads((TESTS / "agent-assets.json").read_text())
    paths = [assets / name for name in hashes]
    gnu = assets / "gnu"
    if not gnu.is_dir() or gnu.is_symlink() or set(gnu.iterdir()) != {p for p in paths if p.parent == gnu}:
        raise Abort("environment_error", "缺少或额外的 pi-rs 共享库")
    for path, expected in zip(paths, hashes.values()):
        if not path.is_file() or path.is_symlink() or digest(path) != expected:
            raise Abort("environment_error", f"固定工件校验失败 {path.name}")
    return assets


def isolated_tap(tap):
    if (sys.platform != "linux" or os.geteuid() == 0 or not tap
            or not re.fullmatch(r"[A-Za-z0-9_]{1,15}", tap)
            or set(os.listdir("/sys/class/net")) != {"lo", tap}
            or not Path(f"/sys/class/net/{tap}/tun_flags").is_file()):
        raise Abort("environment_error", "需要普通用户、隔离 Linux 网络和本次 TAP")
    for family in ("-4", "-6"):
        routes = subprocess.check_output(["ip", family, "route", "show", "default"], timeout=5)
        if routes.strip():
            raise Abort("environment_error", "测试网络存在默认路由")
    addresses = subprocess.check_output(["ip", "-4", "-o", "addr", "show", "dev", tap], timeout=5)
    if b" 192.0.2.1/30 " not in addresses:
        raise Abort("environment_error", "隔离 TAP 需要外端地址 192.0.2.1/30")


def run_agent_case(case, directory, resources, tap=None):
    result = directory / case
    result.mkdir()
    kernel = directory / "kernel.elf"
    needed = ["mkfs.ext4"]
    needed += ["ip", "debugfs", "fdtget", "strace"] if case == "pi-rs" else ["riscv64-linux-gnu-gcc"]
    for tool in needed:
        if shutil.which(tool) is None:
            raise Abort("environment_error", f"缺少 {tool}")
    if case == "pi-rs":
        assets = verified_assets(resources)
        isolated_tap(tap)
        return assistant(Runtime(assets, kernel, tap), result, TESTS / "model.py", final_versions=True)
    if case != "threads":
        raise ValueError(f"unexpected public case {case!r}")
    assets = result / "compiled"
    (assets / "gnu").mkdir(parents=True)
    run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-pthread", "-march=rv64gc", "-mabi=lp64d",
         "-Wl,--build-id=none", str(TESTS / "thread-probe.c"), "-o", str(assets / "threads")],
        result / "cc.log", cwd=result, start_seconds=60)
    return threads(Runtime(assets, kernel), result)
