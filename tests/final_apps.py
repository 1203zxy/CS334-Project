"""Run the fixed BusyBox and official SQLite workloads directly in the kernel."""
from pathlib import Path
import argparse
import re
import secrets
import shlex
import shutil
import shutil
import sys
import time

from course_session import check, digest, load_resource, package, verdict
from runtime import Abort, atomic_json, configured_timeout, run, interrupt, kill_group

ROOT = Path(__file__).resolve().parents[1]
from pins import VERSIONS, MANIFEST_SHA256, check_tools, verify
SPEED = VERSIONS["sqlite"]["speedtest"]
SPEED_ARGS = shlex.join(SPEED["arguments"])
SPEED_VERIFICATION = SPEED["verify"]


def files(resources, keys):
    result = {f"file:/bin/{key}": load_resource(resources, f"bin/{key}") for key in keys}
    if "busybox" in keys:
        result["file:/bin/sh"] = result["file:/bin/busybox"]
    return result


def request(folder, case, shell, argv, entries, tty=False):
    nonce = secrets.token_hex(16)
    env = ["PATH=/bin", "HOME=/disk", "TERM=dumb", "LC_ALL=C"]
    if tty:
        env.append("PS1=LAB14-SH>\n")
    payload = {"case":case.encode(), "program":shell, "program_path":b"/bin/busybox",
               "argv":b"\0".join(x.encode() for x in argv), "env":b"\0".join(x.encode() for x in env),
               "cwd":b"/disk", "uid":b"1000", "gid":b"1000", **entries}
    payload.pop("file:/bin/busybox", None)
    if tty:
        payload["console"] = b"virtio"
    path = folder / f"{case}.request"
    package(path, payload)
    return nonce, path


def disk_image(folder):
    disk = folder / "data.raw"
    with disk.open("xb") as stream:
        stream.truncate(VERSIONS["qemu"]["disk"]["benchmark_sqlite_mib"] * 1024**2)
    run(["mkfs.ext4", "-Fq", "-b", "4096", "-E", "root_owner=1000:1000", str(disk)],
        folder / "mkfs.log", cwd=folder, start_seconds=30)
    return disk


def qemu(kernel, nonce, payload, disk, console=None):
    from acceptance import qemu_base
    command = qemu_base(VERSIONS["qemu"]["cpus"], VERSIONS["qemu"]["benchmark_sqlite_memory"])
    if console:
        command[command.index("-serial") + 1] = f"file:{console}"
        command += ["-device", "virtio-serial-device,max_ports=1,id=term",
                    "-chardev", "stdio,id=student,signal=off",
                    "-device", "virtconsole,chardev=student"]
    return command + ["-kernel", str(kernel), "-append", f"course_nonce={nonce}",
                      "-initrd", str(payload), "-drive",
                      f"if=none,id=blk,file={disk},format=raw,cache=writeback",
                      "-device", "virtio-blk-device,drive=blk"]


def busybox(directory, resources, kernel, interactive=False):
    from acceptance import validate_platform
    folder = directory / "busybox"
    folder.mkdir()
    entries = files(resources, ("busybox", "sqlite3", "nginx"))
    shell = entries["file:/bin/busybox"]
    nonce, payload = request(folder, "busybox", shell, ["busybox", "sh", "-i"], entries, tty=True)
    disk = disk_image(folder)
    console = folder / "kernel-uart.log"
    command = qemu(kernel, nonce, payload, disk, console)
    original = {"command": command, "nonce": nonce, "app_sha256": digest(shell),
                "kernel_sha256": digest(kernel.read_bytes()), "request_sha256": digest(payload.read_bytes()),
                "terminal_log": str(folder / "terminal.log"), "uart_log": str(console)}
    atomic_json(folder / "input.json", original)
    if interactive:
        import subprocess
        print(f"内核 UART 日志 {console}，执行 exit 退出。", flush=True)
        budget = configured_timeout("OSTD_TEST_INTERACTIVE_SECONDS", 300)
        process = subprocess.Popen(command, cwd=folder, start_new_session=True)
        try:
            if process.wait(timeout=budget) != 0:
                raise Abort("failed", "QEMU 终端异常退出")
        except subprocess.TimeoutExpired as error:
            raise Abort("timeout", f"交互终端超过 {budget} 秒") from error
        finally:
            kill_group(process, lambda message: print(message, flush=True))
        return verdict(console.read_text(errors="replace").splitlines(), nonce, "busybox", shell, None)
    token = secrets.token_hex(7)
    prompt = lambda line: line.rstrip() == "LAB14-SH>"
    cmd = (f"printf 'TTY %s\\n' {token}; /bin/busybox | /bin/busybox head -n 1; "
           "/bin/sqlite3 -version; /bin/nginx -v; exit\n")
    try:
        output = run(command, folder / "terminal.log", cwd=folder, start_seconds=45, run_seconds=55,
                     boot=prompt, input_steps=[(prompt, cmd.encode())])
    except Abort as error:
        if error.status == "failed" and console.is_file():
            serial = console.read_text(errors="replace").splitlines()
            if any(f"COURSE {nonce} busybox blocked {reason}" in serial for reason in ("PT_TLS", "image_limit")):
                return {**original, **verdict(serial, nonce, "busybox", shell, None)}
        raise
    serial = console.read_text(errors="replace").splitlines()
    validate_platform(serial, 2)
    outcome = verdict(serial, nonce, "busybox", shell, None)
    for pattern in (rf"TTY {token}", r"BusyBox v1\.36\.1 .*", r"3\.54\.1 .*", r"nginx version: nginx/1\.30\.8"):
        check(any(re.fullmatch(pattern, line) for line in output), f"终端缺少独立完整记录：{pattern}")
    check(not any(line.startswith(("FINAL ", "COURSE ")) for line in output), "UART 混入 VirtIO 终端")
    return {**original, **outcome, "terminal_output": output}


def speedtest(directory, resources, kernel, volume):
    from acceptance import validate_platform
    check_tools()
    verify(ROOT / "resources/build/final/speedtest1.c", SPEED["source_sha256"])
    folder = directory / volume
    folder.mkdir()
    entries = files(resources, ("busybox", "speedtest1", "sqlite3"))
    shell = entries["file:/bin/busybox"]
    disk = disk_image(folder)
    db = ("/ram" if volume == "ramfs" else "/disk") + "/speed.db"
    check_sql = "PRAGMA integrity_check; PRAGMA page_count; SELECT count(*) FROM sqlite_master WHERE type='table';"
    query = f"printf 'SPEED-CHECK\\n'; /bin/sqlite3 {db} {shlex.quote(check_sql)}"
    action = f"/bin/speedtest1 {SPEED_ARGS} {db} && {{ {query}; }}"
    results = {"versions_sha256": MANIFEST_SHA256, "filesystem": volume, "database": db, "speedtest_options": SPEED_ARGS,
               "kernel_sha256": digest(kernel.read_bytes()),
               "app_sha256": digest(entries["file:/bin/speedtest1"]), "attempts": {}}
    for phase, args in [("run", action)] + ([("restart", query)] if volume == "ext4" else []):
        nonce, payload = request(folder, phase, shell, ["busybox", "sh", "-c", args], entries)
        serial = folder / f"{phase}.log"
        command = qemu(kernel, nonce, payload, disk)
        tracing = (volume == "ext4" and phase == "run")
        sync_log = folder / "host-sync.log"
        if tracing:
            tracer = shutil.which("strace")
            check(tracer, "缺少固定版本的 strace", "environment_error")
            verify(tracer, VERSIONS["benchmark"]["strace_sha256"])
            results["strace_sha256"] = VERSIONS["benchmark"]["strace_sha256"]
            command = [tracer, "-qq", "-f", "-yy", "-e", "trace=fsync,fdatasync", "-o", str(sync_log), *command]
        before = digest(disk.read_bytes()) if volume == "ext4" else None
        now = time.monotonic()
        lines = run(command, serial, cwd=folder, start_seconds=45, run_seconds=150,
                    boot=lambda line: line == "FINAL boot cpus=2")
        wall = time.monotonic() - now
        validate_platform(lines, 2)
        status = verdict(lines, nonce, phase, shell, None)
        results["attempts"][phase] = {"command": command, "payload_sha256": digest(payload.read_bytes()),
                                       "serial_log": str(serial), "status": status["status"]}
        if status["status"] != "passed":
            return {**results, **status}
        body = lines[lines.index(f"COURSE {nonce} {phase} begin")+1:lines.index(f"COURSE {nonce} {phase} exit 0")]
        index = body.index("SPEED-CHECK") if "SPEED-CHECK" in body else -1
        check(index >= 0 and body[index+1:index+2] == ["ok"], "缺少真实文件的 SQLite integrity_check")
        check(len(body) > index+3 and all(re.fullmatch(r"[1-9]\d*", s) for s in body[index+2:index+4]),
              "SQLite 文件页数或表数量无效")
        stats = [int(s) for s in body[index+2:index+4]]
        if phase == "run":
            total = [float(match[1]) for line in body if (match := re.fullmatch(r"\s*TOTAL\.*\s+(\d+\.\d+)s\s*", line))]
            tests = [{"number": int(match[1]), "label": match[2].strip(), "milliseconds": round(float(match[3])*1000)}
                     for line in body if (match := re.fullmatch(r"\s*(\d+)\s*-\s+(.+?)\.{2,}\s+(\d+\.\d+)s\s*", line))]
            hashes = [line for line in body if line.startswith("Verification Hash:")]
            check(len(total) == 1 and hashes == [SPEED_VERIFICATION] and len(tests) >= 10 and 0 < total[0] <= wall + 1,
                  f"speedtest1 缺少有效的子项计时、总计或校验：{len(tests)} 项")
            results.update(total_ms=round(total[0]*1000), wall_ms=round(wall*1000), subtests=tests,
                           verification=hashes[0], pages=stats[0], tables=stats[1])
        else:
            check(stats == [results["pages"], results["tables"]], "重启后文件内容检查不符")
            check(before == results["attempts"]["run"]["disk_after_sha256"], "重启前镜像已经变化")
        if volume == "ext4":
            after = digest(disk.read_bytes())
            results["attempts"][phase].update(disk_before_sha256=before, disk_after_sha256=after)
        if tracing:
            calls = re.findall(r"(?:fsync|fdatasync)\(.*<[^>]*data\.raw>\)\s+= 0", sync_log.read_text())
            check(bool(calls) and before != after, "缺少实际镜像写入或成功同步记录")
            results["host_disk_sync_calls"] = len(calls)
    return {**results, "status": "passed"}


def cli():
    import signal
    import tempfile
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=("busybox", "ramfs", "ext4"))
    args = parser.parse_args()
    for code in (signal.SIGINT, signal.SIGTERM):
        signal.signal(code, interrupt)
    root = ROOT / "results"
    root.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix=f"{args.case}-", dir=root))
    print(f"结果目录 {folder}", flush=True)
    kernel = ROOT / "target/riscv64imac-unknown-none-elf/release/ostd-final-starter"
    resources = ROOT / "resources"
    try:
        if args.case == "busybox":
            result = busybox(folder, resources, kernel, interactive=True)
        else:
            result = speedtest(folder, resources, kernel, args.case)
    except Abort as error:
        result = {"status":error.status, "reason":str(error)}
    except (OSError, ValueError) as error:
        result = {"status":"environment_error", "reason":str(error)}
    atomic_json(folder / "result.json", result)
    print(result["status"], result.get("reason", ""), flush=True)
    return {"passed":0, "failed":1, "not_implemented":2, "environment_error":3,
            "timeout":124, "interrupted":130}[result["status"]]


if __name__ == "__main__":
    sys.exit(cli())
