#!/usr/bin/env python3
"""公开起点验收。只认可完整轨迹、正确工件和 QEMU 正常退出。"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from runtime import Abort, atomic_json, configured_timeout, interrupt, run
from pins import VERSIONS, MANIFEST_SHA256
from course_session import compat_scores, compile_compat, run_case, select_cases

ROOT = Path(__file__).resolve().parents[1]
KERNEL = ROOT / "target/riscv64imac-unknown-none-elf/release/ostd-final-starter"
SOURCE_DIRS = ("src", "user", "tools", "tests", "scripts", "docs", ".cargo")
BOOT = re.compile(r"FINAL boot cpus=([12])")
BAD = re.compile(r"panic!|panicked at|kernel panic|qemu-system-riscv64: terminating", re.I)


def check(condition, reason):
    if not condition:
        raise Abort("failed", reason)


def source_digest():
    files = [p for name in SOURCE_DIRS for p in (ROOT / name).rglob("*")
             if p.is_file() and "__pycache__" not in p.parts]
    files += [p for p in ROOT.iterdir() if p.is_file()]
    digest = hashlib.sha256()
    for p in sorted(files):
        digest.update(p.relative_to(ROOT).as_posix().encode())
        digest.update(b"\0" + hashlib.sha256(p.read_bytes()).digest())
    return digest.hexdigest()


def qemu_base(cpus, memory=VERSIONS["qemu"]["default_memory"]):
    qemu = VERSIONS["qemu"]
    firmware = ["-bios", qemu["firmware_path"]] if sys.platform == "linux" else []
    return ["qemu-system-riscv64", "-machine", qemu["machine"], "-accel", qemu["acceleration"], *firmware,
            "-m", memory, "-smp", str(cpus), "-display", "none", "-serial", "stdio",
            "-monitor", "none", "-nodefaults", "-net", "none", "-no-reboot",
            "-global", "virtio-mmio.force-legacy=false"]


def exactly(lines, pattern):
    matched = [m for line in lines if (m := re.fullmatch(pattern, line))]
    check(len(matched) == 1, f"应有唯一完整记录 {pattern}，实际 {len(matched)}")
    return matched[0]


def validate_platform(lines, cpus):
    check(not any(BAD.search(line) for line in lines), "发现 panic 或外部终止")
    exactly(lines, rf"FINAL boot cpus={cpus}")
    exactly(lines, r"FINAL poweroff")
    exactly(lines, r"FINAL isolation va=80000 private_fault=90000 a_rounds=6 b_rounds=3 a_sum=1557 b_sum=1542 survivor=42")
    for cpu in range(cpus):
        exactly(lines, rf"FINAL user cpu={cpu} exit={40 + cpu} fp=1 atomic=1 tp=1 efault=1")
    users = [line for line in lines if line.startswith("FINAL user ")]
    check(len(users) == cpus, "用户任务数量不符")
    pattern = (rf"FINAL platform cpus={cpus} own0=4096 own1={4096*(cpus-1)} shared={4096*cpus}"
               r" wakes=(\d+) ticks0=(\d+) ticks1=(\d+) tlb=1 malformed=1 fault=1")
    wakes, ticks0, ticks1 = map(int, exactly(lines, pattern).groups())
    check(ticks0 > 0 and (ticks1 > 0 and wakes > 0 if cpus == 2 else ticks1 == wakes == 0),
          "计时中断或跨核唤醒记录不符")
    return {"cpus": cpus, "wakes": wakes, "timer_interrupts": [ticks0, ticks1]}


def boot(directory, name, cpus, options, prefix=(), run_seconds=35, deferred_input=None, memory="256M"):
    command = list(prefix) + qemu_base(cpus, memory) + ["-kernel", str(directory / "kernel.elf")] + options
    lines = run(command, directory / f"{name}.log", cwd=directory, start_seconds=35,
                run_seconds=run_seconds, boot=BOOT.fullmatch, deferred_input=deferred_input)
    return lines, validate_platform(lines, cpus)


def block_cases(directory):
    if "," in str(directory):
        raise Abort("environment_error", "磁盘测试结果路径不得含逗号")
    image = directory / "dedicated.raw"
    with image.open("xb") as out:
        out.truncate(8 * 1024 * 1024)
    options = ["-drive", "if=none,id=courseblk,file=dedicated.raw,format=raw,cache=writeback",
               "-device", "virtio-blk-device,drive=courseblk"]
    if sys.platform == "linux" and not shutil.which("strace"):
        raise Abort("environment_error", "Linux 块设备测试需要 strace")
    host_flush = False
    for mode in ("write", "read"):
        trace = directory / f"{mode}.trace"
        syscall_trace = directory / f"{mode}.host-sync.log"
        prefix = []
        if sys.platform == "linux" and shutil.which("strace"):
            prefix = ["strace", "-qq", "-f", "-yy", "-e", "trace=fsync,fdatasync", "-o", str(syscall_trace)]
        lines, _ = boot(directory, f"blk-{mode}", 2, options +
                        ["-trace", f"enable=virtio_blk_*,file={trace.name}",
                         "-append", f"final_blk={mode}"], prefix)
        exactly(lines, rf"FINAL blk mode={mode} sector=8 bounds=1")
        trace_lines = trace.read_text(errors="replace").splitlines()
        req = [line for line in trace_lines if "virtio_blk_req_complete" in line]
        reads = sum("virtio_blk_handle_read" in line for line in trace_lines)
        writes = sum("virtio_blk_handle_write" in line for line in trace_lines)
        expected = (4, 2, 1) if mode == "write" else (1, 1, 0)
        check((len(req), reads, writes) == expected and
              all(re.search(r"status (?:0x)?0+\b", line) for line in req),
              f"{mode} 的 VirtIO 完成、读、写事件不符")
        if mode == "write" and prefix:
            host_flush = any(re.search(r"(?:fsync|fdatasync)\(.*<[^>]*dedicated\.raw>\)\s+= 0", line)
                             for line in syscall_trace.read_text().splitlines())
            check(host_flush, "专用镜像没有成功的宿主同步系统调用记录")
    with image.open("rb") as file:
        file.seek(8 * 512)
        sector = file.read(512)
    check(sector == bytes(((i * 53 + 17) & 255) ^ (i >> 8) for i in range(512)),
          "磁盘专用扇区中没有预期写入")
    return {"sector_sha256": hashlib.sha256(sector).hexdigest(), "flush_trace": "write.trace", "host_fd_sync_observed": host_flush}


def network_case(directory, tap, evidence, ready):
    if not re.fullmatch(r"[a-zA-Z0-9_]{1,15}", tap):
        raise Abort("environment_error", "无效 TAP 接口名")
    if sys.platform != "linux" or not Path(f"/sys/class/net/{tap}/tun_flags").exists():
        raise Abort("environment_error", "缺少隔离 Linux TAP")
    if os.geteuid() == 0:
        raise Abort("environment_error", "须在独立网络命名空间中以普通用户运行")
    if set(os.listdir("/sys/class/net")) != {"lo", tap}:
        raise Abort("environment_error", "测试命名空间只允许 loopback 和专用 TAP")
    if not shutil.which("fdtget") or not evidence or not ready:
        raise Abort("environment_error", "须提供 fdtget 与外端收发记录路径")
    dtb = directory / "net.dtb"
    run(qemu_base(2) + ["-machine", f"dumpdtb={dtb}"], directory / "dtb.log",
        cwd=directory, start_seconds=10)
    try:
        parent = subprocess.check_output(
            ["fdtget", "-t", "u", dtb, "/soc/virtio_mmio@10008000", "interrupt-parent"],
            timeout=5, text=True).strip()
    except (OSError, subprocess.SubprocessError) as exc:
        raise Abort("environment_error", f"读取 QEMU PLIC phandle 失败：{exc}") from exc
    check(parent.isascii() and parent.isdecimal(), "无效 PLIC phandle")
    nonce_path = evidence.with_suffix(".nonce")
    try:
        nonce = nonce_path.read_text(encoding="ascii").strip()
    except OSError as exc:
        raise Abort("environment_error", f"缺少外端挑战记录：{exc}") from exc
    check(re.fullmatch(r"[0-9a-f]{100}", nonce), "外端挑战格式错误")
    ready.touch(exist_ok=False)
    lines, details = boot(directory, "net", 2, ["-netdev", f"tap,id=tap0,ifname={tap},script=no,downscript=no",
                           "-device", "virtio-net-device,netdev=tap0,mac=02:00:00:00:05:02",
                           "-append", f"final_net={parent}"])
    exactly(lines, r"FINAL net ready irq=[1-8]")
    irq, = exactly(lines, r"FINAL net rx=64 tx=64 irq_seen=(\d+) bounds=1").groups()
    check(int(irq) > 0, "缺少实际队列外部中断")
    for _ in range(20):
        if evidence.is_file():
            break
        time.sleep(0.05)
    if not evidence.is_file() or evidence.stat().st_size > 4096:
        raise Abort("failed", "外部 TAP 客户端缺少有效回包记录")
    value = json.loads(evidence.read_text(encoding="utf-8"))
    request = "02000000050202000000050188b5" + nonce
    reply = "02000000050102000000050288b5" + bytes(byte ^ 0xA5 for byte in bytes.fromhex(nonce)).hex()
    check(isinstance(value, dict) and value.get("challenge") == nonce and value.get("verified_bytes") == 64
          and value.get("sent") == request and value.get("received") == reply, "外部收发证据不符")
    check(value.get("netns_inode") == os.stat("/proc/self/ns/net").st_ino, "外端与 QEMU 网络命名空间不一致")
    (directory / "tap-peer.json").write_text(json.dumps(value, indent=2) + "\n")
    return {"irq_count": int(irq), "platform": details}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("suite", choices=("lab14", "platform", "devices", "compat", "apps", "threads"))
    parser.add_argument("--cpus", type=int, choices=(1, 2))
    parser.add_argument("--tap")
    parser.add_argument("--peer-result", type=Path)
    parser.add_argument("--peer-ready", type=Path)
    parser.add_argument("--case", help="compat 或 apps 的公开用例名")
    parser.add_argument("--group", choices=("files", "process", "memory", "identity", "futex", "network"),
                        help="只运行选定的 gVisor 兼容组")
    parser.add_argument("--resources", type=Path, default=ROOT / "resources")
    args = parser.parse_args()
    if args.group and (args.suite != "compat" or args.case):
        parser.error("--group 只用于 compat，且不能与 --case 同时使用")
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, interrupt)
    results = ROOT / "results"
    results.mkdir(exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix=f"{args.suite}-", dir=results))
    print(f"结果目录 {directory}", flush=True)
    result = {"suite": args.suite, "status": "interrupted", "root": str(ROOT),
              "host": platform.platform(), "versions_sha256": MANIFEST_SHA256, "source_sha256": source_digest(), "cases": {}}
    path = directory / "result.json"
    atomic_json(path, result)
    try:
        for tool in ("bash", "rustc", "cargo", "qemu-system-riscv64"):
            if not shutil.which(tool):
                raise Abort("environment_error", f"缺少 {tool}")
        try:
            run(["bash", "scripts/check-env.sh"], directory / "tools.log", cwd=ROOT, start_seconds=30)
        except Abort as exc:
            if exc.status == "failed":
                raise Abort("environment_error", str(exc)) from exc
            raise
        run(["bash", "scripts/build.sh"], directory / "build.log", cwd=ROOT,
            start_seconds=configured_timeout("OSTD_TEST_BUILD_SECONDS", 600))
        dependency_lines = run(["bash", "scripts/prepare.sh"], directory / "dependency.log",
                               cwd=ROOT, start_seconds=75)
        for key in ("ostd_tree_sha256", "ostd_archive_sha256", "ostd_patch_sha256"):
            result[key] = exactly(dependency_lines, key + r"=([0-9a-f]{64})")[1]
        build_source = exactly((directory / "build.log").read_text().splitlines(),
                               r"ostd_tree_sha256=([0-9a-f]{64})")[1]
        check(result["ostd_tree_sha256"] == build_source, "构建前后依赖指纹变化")
        inputs = (result["source_sha256"] + result["ostd_tree_sha256"]).encode()
        result["build_inputs_sha256"] = hashlib.sha256(inputs).hexdigest()
        check(KERNEL.is_file() and stat.S_ISREG(KERNEL.stat().st_mode), "缺少本次内核工件")
        check(source_digest() == result["source_sha256"], "运行期间源码发生变更")
        artifact = directory / "kernel.elf"
        shutil.copyfile(KERNEL, artifact)
        result["kernel_sha256"] = hashlib.sha256(artifact.read_bytes()).hexdigest()
        if args.suite == "lab14":
            from lab14 import run_lab14
            result["cases"].update(run_lab14(ROOT, directory, qemu_base, validate_platform))
        elif args.suite == "platform":
            for cpus in ([args.cpus] if args.cpus else [1, 2]):
                _, details = boot(directory, f"cpu-{cpus}", cpus, [])
                result["cases"][f"cpu-{cpus}"] = {"status": "passed", **details}
                atomic_json(path, result)
        elif args.suite in {"compat", "apps", "threads"}:
            names = select_cases(args.suite, args.case, args.group)
            if args.suite == "compat" and names != ["abi"]:
                compile_compat(directory)
            for name in names:
                try:
                    result["cases"][name] = run_case(name, directory, args.resources.resolve(), boot, args.tap)
                except Abort as exc:
                    result["cases"][name] = {"status": exc.status, "reason": str(exc)}
                    if exc.status in {"interrupted", "environment_error"}:
                        raise
                atomic_json(path, result)
                status = result["cases"][name]["status"]
                if status in {"interrupted", "environment_error"}:
                    raise Abort(status, result["cases"][name].get("reason") or f"{name} {status}")
            statuses = {case["status"] for case in result["cases"].values()}
            for state, reason in (
                ("interrupted", "至少一个用例中断，见逐项结果"),
                ("environment_error", "至少一个用例环境错误，见逐项结果"),
                ("timeout", "至少一个用例超时，见逐项结果"),
                ("failed", "至少一个用例未通过，见逐项结果"),
                ("not_implemented", "实际加载器阻塞，逐项依据见结果和串口记录"),
            ):
                if state in statuses:
                    raise Abort(state, reason)
            check(statuses == {"passed"}, f"缺少完整的逐项通过结果：{sorted(statuses)}")
        else:
            result["cases"]["block"] = {"status": "passed", **block_cases(directory)}
            atomic_json(path, result)
            if not args.tap:
                raise Abort("environment_error", "块设备已执行。网络验收需要隔离 TAP 和外端")
            evidence = args.peer_result.resolve() if args.peer_result else None
            result["cases"]["network"] = {"status": "passed", **network_case(directory, args.tap, evidence, args.peer_ready)}
        result["status"] = "passed"
    except Abort as exc:
        result.update(status=exc.status, reason=str(exc))
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        result.update(status="environment_error", reason=str(exc))
    finally:
        if args.suite == "compat":
            result["groups"] = compat_scores(result["cases"])
        atomic_json(path, result)
    print(f"{result['status']}  {result.get('reason', '')}  {path}")
    return {"passed": 0, "failed": 1, "not_implemented": 2,
            "environment_error": 3, "timeout": 124, "interrupted": 130}[result["status"]]


if __name__ == "__main__":
    sys.exit(main())
