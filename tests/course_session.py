"""Real student-kernel runs using fixed RV64 Linux artifacts."""

import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import struct
import subprocess
import sys
import time
from pins import VERSIONS, MANIFEST_SHA256, apachebench, verify, PinError
from runtime import Abort, atomic_json, kill_group, run

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "tests/apps"


def check(condition, why, status="failed"):
    if not condition:
        raise Abort(status, why)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def load_resource(directory, name):
    hashes = VERSIONS["binaries"]
    path = directory / name
    check(path.is_file() and not path.is_symlink() and 0 < path.stat().st_size <= 12 * 1024 * 1024,
          f"缺少或无效的公开工件：{path}", "environment_error")
    raw = path.read_bytes()
    check(digest(raw) == hashes[name], f"公开工件 SHA-256 不符：{path}", "environment_error")
    return raw


def elf_headers(raw):
    check(raw[:7] == b"\x7fELF\x02\x01\x01" and len(raw) >= 64, "资源 ELF 格式错误", "environment_error")
    elf_type, machine = struct.unpack_from("<HH", raw, 16)
    table, = struct.unpack_from("<Q", raw, 32)
    size, count = struct.unpack_from("<HH", raw, 54)
    check(elf_type == 2 and machine == 243 and size == 56 and 0 < count <= 16
          and 64 <= table <= len(raw) - size * count,
          "需要静态 RV64 ET_EXEC 与有效程序头", "environment_error")
    kinds = [struct.unpack_from("<I", raw, table + index * size)[0] for index in range(count)]
    check(1 in kinds and 3 not in kinds, "资源不是静态用户 ELF", "environment_error")
    return kinds


def package(path, entries):
    with path.open("xb") as stream:
        stream.write(b"OSLAB02\0")
        for name, raw in entries.items():
            key = name.encode("ascii")
            stream.write(struct.pack("<II", len(key), len(raw)))
            stream.write(key)
            stream.write(raw)


def verdict(lines, nonce, case, raw, expected, abi=False):
    prefix = f"COURSE {nonce} {case}"
    relevant = [(index, line) for index, line in enumerate(lines) if line.startswith("COURSE ")]
    check(len(relevant) == 2, "缺少唯一的本次用例开始和结束记录，或出现了过期记录")
    (first, begin), (last, end) = relevant
    check(begin == prefix + " begin" and end.startswith(prefix + " "), "用例随机标识或顺序错误")
    check(lines.index("FINAL poweroff") > last, "用例未在关机前结束")
    outcome = end[len(prefix) + 1:]
    evidence = {"guest_exit": None, "terminal": outcome}
    if outcome.startswith("blocked "):
        reason = outcome.split(" ", 1)[1]
        valid = ((reason == "PT_TLS" and 7 in elf_headers(raw))
                 or (reason == "image_limit" and len(raw) > 256 * 1024))
        check(valid and not abi, f"缺少可核验的加载器阻塞依据：{outcome}")
        return {"status": "not_implemented", **evidence}
    match = re.fullmatch(r"exit (\d{1,3})", outcome)
    check(match is not None, f"guest 用户程序异常结束：{outcome}")
    code = int(match[1])
    evidence["guest_exit"] = code
    check(code == (40 if abi else 0), f"用户程序退出值错误：{code}")
    body = [line for line in lines[first + 1:last] if not line.startswith("TRIAL ")]
    if expected is not None:
        check(body == expected, f"用户程序输出或断言证据错误：{body[:8]}")
    return {"status": "passed", **evidence}


def compat_manifest():
    return json.loads((ROOT / "tests/compat/formal.json").read_text())


def compile_compat(directory):
    gcc = shutil.which("riscv64-linux-gnu-gcc")
    check(gcc, "gVisor 适配器需要 riscv64-linux-gnu-gcc", "environment_error")
    sources = ROOT / "tests/compat/gvisor"
    try:
        verify(ROOT / "tests/compat/formal.json", VERSIONS["compat"]["manifest_sha256"])
        for row in compat_manifest()["cases"]:
            verify(ROOT / row["adapter_file"], row["adapter_sha256"])
    except PinError as error:
        raise Abort("environment_error", str(error)) from error
    for name, source in (("gvisor-final", "selected.c"), ("gvisor-fsync", "fsync.c")):
        binary = directory / name
        run([gcc, *VERSIONS["gcc"]["compat_flags"],
             str(sources / source), "-o", str(binary)], directory / f"build-{name}.log",
            cwd=directory, start_seconds=60)


def compat_scores(cases):
    manifest = compat_manifest()
    groups = {}
    for group in manifest["groups"]:
        names = [case["test"] for case in manifest["cases"] if case["group"] == group["name"]]
        statuses = [cases.get(name, {}).get("status", "not_run") for name in names]
        passed = statuses.count("passed")
        groups[group["name"]] = {"passed": passed, "total": len(names), "points": group["points"],
                                 "earned": group["points"] * passed / len(names),
                                 "cases": dict(zip(names, statuses))}
    return groups


def select_cases(suite, requested, group=None):
    if suite == "compat":
        manifest = compat_manifest()
        check(group is None or any(row["name"] == group for row in manifest["groups"]),
              f"未知兼容组：{group}", "environment_error")
        names = [item["test"] for item in manifest["cases"] if group is None or group == item["group"]]
        if group is None:
            names.insert(0, "abi")
    elif suite == "threads":
        names = ["threads"]
    else:
        names = ["busybox", "sqlite", "nginx", "pi-rs"]
    if requested is not None:
        check(requested in names, f"未知用例：{requested}", "environment_error")
        return [requested]
    return names


def recipe(case, step):
    """The same argv, paths and workloads as reference-linux/guest-init.sh."""
    if case == "abi":
        return None, ["probe", "0"], ["OSTD_PROBE=1"], {}, ["0"], False
    if case.startswith("FsyncTest."):
        return "gvisor-fsync", ["gvisor-fsync", case], [], {}, [f"GVISOR-ADAPTED {case} ok"], False
    if case == "sqlite":
        return "sqlite3", ["sqlite3", "/disk/sqlite.db"], [], {
            "stdin": (APP / f"sqlite-{step}.sql").read_bytes()
        }, (APP / "sqlite.expected").read_text().splitlines(), False
    if case == "nginx":
        for file, pin in VERSIONS["nginx"]["fixtures"].items():
            verify(APP / file, pin)
        assets = {f"file:/opt/final/scenarios/{file}": (APP / file).read_bytes()
                  for file in VERSIONS["nginx"]["fixtures"]}
        args = [case, "-e", "/tmp/nginx-early.log", "-c", "/opt/final/scenarios/nginx.conf"]
        return case, args, [], assets, None, True
    return "gvisor-final", ["/opt/final/bin/gvisor-final", case], [], {}, [f"GVISOR-ADAPTED {case} ok"], False


def invoke(case, step, directory, resources, boot, tap):
    binary, args, env, fixtures, expected, network = recipe(case, step)
    check(not network or tap, "网络应用需要 Linux 私有 TAP；请使用 tools/network-apps.sh", "environment_error")
    if binary is None:
        raw = (ROOT / ".build/user-probe.elf").read_bytes()
    elif binary.startswith("gvisor-"):
        raw = (directory / binary).read_bytes()
    else:
        raw = load_resource(resources, f"bin/{binary}")
    elf_headers(raw)
    if case in {"PrivateAndSharedFutexTest.Wake1", "PrivateAndSharedFutexTest.WakeAll"}:
        env = [*env, *(f"{key}=1" for key in ("COURSE_FUTEX_DELAY", "COURSE_FUTEX_LOAD")
                       if os.environ.get(key) == "1")]
    name = f"{case}-{step}" if step else case
    nonce = secrets.token_hex(16)
    request = directory / f"{name}.request"
    entries = {"case": case.encode(), "program": raw,
               "argv": b"\0".join(arg.encode() for arg in args),
               "env": b"\0".join(arg.encode() for arg in env),
               "program_path": f"/opt/final/bin/{binary or 'probe'}".encode(),
               "step": step.encode(), "cwd": b"/disk/tests", "uid": b"1000", "gid": b"1000",
               "network": b"192.0.2.2/30" if tap and network else b"", **fixtures}
    if network and tap:
        check(shutil.which("fdtget"), "缺少 fdtget", "environment_error")
        dtb = directory / f"{name}.dtb"
        run(["qemu-system-riscv64", "-machine", f"virt,aia=none,dumpdtb={dtb}", "-nodefaults",
             "-smp", "2", "-m", "256M", "-display", "none"], directory / f"{name}.dtb.log", cwd=directory, start_seconds=10)
        parent = subprocess.check_output(["fdtget", "-t", "u", str(dtb), "/soc/virtio_mmio@10008000",
                                          "interrupt-parent"], timeout=5).strip()
        check(re.fullmatch(rb"[0-9]+", parent) is not None, "无法读取 PLIC phandle", "environment_error")
        entries["plic"] = parent
    package(request, entries)
    disk = directory / f"{case}.raw"
    if not disk.exists():
        with disk.open("xb") as stream:
            stream.truncate(128 * 1024 * 1024)
        if case != "abi":
            mkfs = shutil.which("mkfs.ext4") or shutil.which("mke2fs")
            check(mkfs is not None, "缺少 e2fsprogs（mkfs.ext4 或 mke2fs）", "environment_error")
            run([mkfs, "-t", "ext4", "-b", "4096", "-Fq", "-E", "root_owner=1000:1000", str(disk)], directory / f"{case}.mkfs.log",
                cwd=directory, start_seconds=30)
    commandline = f"course_nonce={nonce}"
    if os.environ.get("OSTD_TRIAL_TRACE") == "1":
        commandline += " trial_trace=1"
    options = ["-initrd", request.name, "-append", commandline,
               "-drive", f"if=none,id=data,file={disk.name},format=raw,cache=writeback",
               "-device", "virtio-blk-device,drive=data"]
    client = None
    proof = directory / f"{name}.external.json"
    evidence = {"binary_sha256": digest(raw), "versions_sha256": MANIFEST_SHA256, "environment": env, "request_sha256": digest(request.read_bytes()),
                "nonce": nonce, "serial_log": f"{name}.log", "control_log": f"{name}.events.jsonl"}
    # Persist the attempt before launching so failures retain immutable input IDs.
    atomic_json(directory / f"{name}.input.json", evidence)
    profile = os.environ.get("OSTD_NGINX_PROFILE", "quick")
    run_seconds = 90
    if network and tap:
        check(profile in ("quick", "formal"), "无效 nginx 负载名称", "environment_error")
        try:
            _, evidence["apachebench_tool"] = apachebench()
        except (PinError, OSError, subprocess.SubprocessError) as exc:
            raise Abort("environment_error", str(exc)) from exc
        if profile == "formal":
            run_seconds = 2 * VERSIONS["nginx"][profile]["deadline_seconds"] + 60
        check(sys.platform == "linux" and os.geteuid() != 0 and re.fullmatch(r"[A-Za-z0-9_]{1,15}", tap)
              and set(os.listdir("/sys/class/net")) == {"lo", tap}
              and Path(f"/sys/class/net/{tap}/tun_flags").exists(),
              "需要只有 loopback 与指定 TAP 的隔离 Linux 网络", "environment_error")
        options += ["-netdev", f"tap,id=course,ifname={tap},script=no,downscript=no",
                    "-device", "virtio-net-device,netdev=course,mac=02:00:00:00:05:02"]
        with (directory / f"{name}.external.log").open("xb") as log:
            client = subprocess.Popen([sys.executable, str(APP / "net-client.py"), str(proof), "--app", case, "--profile", profile],
                                      stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    try:
        deferred = (lambda: proof.is_file() or client.poll() is not None, b"\x04") if client is not None else None
        disk_app = case == "sqlite"
        prefix = ()
        sync_log = directory / f"{name}.host-sync.log"
        if disk_app:
            check(sys.platform == "linux" and shutil.which("strace"), "磁盘应用证据需要 Linux strace",
                  "environment_error")
            if os.environ.get("OSTD_TRIAL_PERF") != "1":
                prefix = ("strace", "-qq", "-f", "-yy", "-T", "-e", "trace=fsync,fdatasync",
                          "-o", str(sync_log))
            with disk.open("rb") as stream:
                evidence["disk_before_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        start = time.monotonic()
        lines, _ = boot(directory, name, 2, options, prefix=prefix, run_seconds=run_seconds, deferred_input=deferred)
        evidence["qemu_wall_seconds"] = round(time.monotonic() - start, 6)
        result = verdict(lines, nonce, case, raw, expected, case == "abi")
        metrics = [re.fullmatch(r"TRIAL elapsed_ms=(\d+)", line) for line in lines]
        elapsed = [int(m[1]) for m in metrics if m]
        if len(elapsed) == 1:
            result["guest_elapsed_ms"] = elapsed[0]
        if disk_app and result["status"] == "passed":
            with disk.open("rb") as stream:
                result["disk_after_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
            if prefix:
                calls = re.findall(r"(?:fsync|fdatasync)\(.*<[^>]*" + re.escape(disk.name) +
                                   r">\)\s+= 0", sync_log.read_text(errors="replace"))
                if step == "write":
                    check(calls, "磁盘写入轮缺少在实际镜像上成功的宿主同步调用")
                result["host_fd_sync_calls"] = len(calls)
            if step == "read":
                check(shutil.which("debugfs") and shutil.which("e2fsck"),
                      "缺少 ext4 离机检查工具", "environment_error")
                run(["e2fsck", "-fn", str(disk)], directory / f"{case}.e2fsck.log",
                    cwd=directory, start_seconds=30)
                query = "stat /sqlite.db"
                run(["debugfs", "-R", query, str(disk)], directory / f"{case}.debugfs.log",
                    cwd=directory, start_seconds=10)
                run(["stat", "-f", "-c", "%T", str(disk)], directory / f"{case}.backing.log",
                    cwd=directory, start_seconds=5)
        if network and result["status"] == "passed":
            check(client is not None, "本次没有隔离 TAP 外部客户端", "environment_error")
            try:
                check(client.wait(timeout=35) == 0 and proof.is_file(), "外部真实应用协议检查失败")
            except subprocess.TimeoutExpired as exc:
                raise Abort("timeout", "等待外部应用客户端超时") from exc
            device = [re.fullmatch(r"TRIAL ipv4 virtio-net rx=(\d+) tx=(\d+) stop=1", l) for l in lines]
            valid = [(int(m[1]), int(m[2])) for m in device if m]
            stops = [line for line in lines if re.fullmatch(r"TRIAL service SIGTERM delivered tid=[1-9]\d*", line)]
            check(len(valid) == 1 and min(valid[0]) > 0 and len(stops) == 1,
                  "缺少 VirtIO 流量与自然关闭证据")
            result["device_packets"] = {"rx": valid[0][0], "tx": valid[0][1]}
            result["external"] = json.loads(proof.read_text())[case]
        return {**evidence, **result}
    finally:
        if client is not None:
            kill_group(client, lambda message: print(message, flush=True))
            client.wait(timeout=2)


def run_case(case, directory, resources, boot, tap):
    if case == "busybox":
        from final_apps import busybox
        return busybox(directory, resources, directory / "kernel.elf")
    if case in {"pi-rs", "threads"}:
        from agent_case import run_agent_case
        return run_agent_case(case, directory, resources, tap)
    if case == "nginx":
        check(tap, f"{case} 需要隔离 TAP。请使用 tools/network-apps.sh", "environment_error")
    stages = ("write", "read") if case == "sqlite" else ("",)
    attempts = []
    for step in stages:
        attempts.append(invoke(case, step, directory, resources, boot, tap))
        if attempts[-1]["status"] != "passed":
            break
    if case == "sqlite" and len(attempts) == 2 and all(a["status"] == "passed" for a in attempts):
        check(attempts[0]["disk_after_sha256"] == attempts[1]["disk_before_sha256"],
              "重启没有使用写入轮的同一镜像内容")
    result = {"status": attempts[-1]["status"], "attempts": attempts}
    if case == "sqlite" and result["status"] == "passed" and os.environ.get("OSTD_TRIAL_PERF") != "1":
        from final_apps import speedtest
        result["speedtest1"] = {}
        for volume in ("ramfs", "ext4"):
            state = speedtest(directory, resources, directory / "kernel.elf", volume)
            result["speedtest1"][volume] = state
            if state["status"] != "passed":
                result["status"] = state["status"]
    return result
