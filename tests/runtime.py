#!/usr/bin/env python3
"""有界 PTY 和进程组运行器。标准输出留给阶段提示，原始字节单独保存。"""

import errno
import json
import os
from pathlib import Path
import pty
import selectors
import signal
import subprocess
import time
import tty

MAX_OUTPUT = 2 * 1024 * 1024
MAX_LINE = 64 * 1024


class Abort(Exception):
    def __init__(self, status, reason):
        super().__init__(reason)
        self.status = status


def configured_timeout(name, default):
    value = os.environ.get(name)
    if value is None:
        return default
    try:
        seconds = int(value)
    except ValueError:
        seconds = 0
    if not 1 <= seconds <= 3600:
        raise Abort("environment_error", f"{name} 需要 1 到 3600 秒的整数")
    return seconds


def atomic_json(path, data):
    temp = path.with_suffix(".tmp")
    with temp.open("w", encoding="utf-8") as out:
        json.dump(data, out, ensure_ascii=False, indent=2)
        out.write("\n")
        out.flush()
        os.fsync(out.fileno())
    temp.replace(path)


def interrupt(signum, _frame):
    raise Abort("interrupted", signal.Signals(signum).name)


def group_alive(proc):
    proc.poll()
    records = subprocess.run(["ps", "-axo", "pgid=,stat="],
                             timeout=2, check=True, capture_output=True, text=True)
    return any(int(fields[0]) == proc.pid and not fields[1].startswith("Z")
               for line in records.stdout.splitlines()
               if len(fields := line.split()) == 2)


def kill_group(proc, note):
    for sig, wait in ((signal.SIGTERM, 0.75), (signal.SIGKILL, 1.5)):
        if not group_alive(proc):
            return
        note(f"清理进程组 {proc.pid}，发送 {sig.name}")
        try:
            os.killpg(proc.pid, sig)
            if sig == signal.SIGTERM:
                os.killpg(proc.pid, signal.SIGCONT)
        except ProcessLookupError:
            pass
        except PermissionError:
            # Darwin can reject SIGCONT after SIGTERM has already reaped the
            # last live member. Confirm that race before considering it clean.
            if group_alive(proc):
                raise
            return
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            if not group_alive(proc):
                return
            time.sleep(0.04)
    if group_alive(proc):
        raise Abort("environment_error", f"仍有进程占用组 {proc.pid}，必须回收工作虚拟机")


def run(command, log, *, cwd, start_seconds, run_seconds=None, boot=None, input_bytes=b"", deferred_input=None, input_steps=()):
    """返回完整日志行。编译只有一个阶段，guest 从可验证的启动行开始计运行预算。"""
    if boot is not None:
        start_seconds = configured_timeout("OSTD_TEST_BOOT_SECONDS", start_seconds)
        run_seconds = configured_timeout("OSTD_TEST_RUN_SECONDS", run_seconds)
    if min(start_seconds, run_seconds if run_seconds is not None else start_seconds) <= 0:
        raise ValueError("运行时限必须为正")
    proc = None
    log = Path(log)
    started = time.monotonic()
    deadline = started + start_seconds
    next_report = started
    phase = "构建" if boot is None else "启动"
    output = bytearray()
    fragment = bytearray()
    lines = []
    if sum(bool(option) for option in (deferred_input, input_bytes, input_steps)) > 1:
        raise ValueError("只能选择一种串口输入方式")
    steps = iter(input_steps)
    step = next(steps, None)
    sent = 0
    booted = boot is None
    failure = None

    with log.open("wb", buffering=0) as serial, log.with_suffix(".events.jsonl").open(
        "w", encoding="utf-8", buffering=1
    ) as events, selectors.DefaultSelector() as select:
        def note(message):
            events.write(json.dumps({"seconds": round(time.monotonic() - started, 3),
                                     "phase": phase, "message": message}, ensure_ascii=False) + "\n")

        master, slave = pty.openpty()
        try:
            tty.setraw(slave)
            os.set_blocking(master, False)
            try:
                proc = subprocess.Popen(command, cwd=cwd, stdin=slave, stdout=slave, stderr=slave,
                                        start_new_session=True)
            finally:
                os.close(slave)
            note({"argv": command, "cwd": str(Path(cwd).resolve()), "pgid": proc.pid})
            mask = selectors.EVENT_READ | (selectors.EVENT_WRITE if input_bytes else 0)
            select.register(master, mask)
            while True:
                now = time.monotonic()
                if now >= deadline:
                    raise Abort("timeout", f"{phase}超时")
                if now >= next_report:
                    print(f"{phase}已用 {now-started:.1f}s，剩余 {deadline-now:.1f}s，日志 {log}",
                          flush=True)
                    next_report = now + 5
                if proc.poll() is not None and group_alive(proc):
                    raise Abort("failed", "主进程提前退出且进程组仍有成员")
                if deferred_input and booted and not input_bytes and deferred_input[0]():
                    input_bytes = deferred_input[1]
                    select.modify(master, selectors.EVENT_READ | selectors.EVENT_WRITE)
                    note("外部用例完成，开始发送 guest 停止请求")
                ready = select.select(min(0.08, deadline - now))
                done = False
                for _, flags in ready:
                    if flags & selectors.EVENT_READ:
                        try:
                            data = os.read(master, 65536)
                        except BlockingIOError:
                            data = None
                        except OSError as exc:
                            if exc.errno != errno.EIO:
                                raise
                            data = b""
                        if data == b"":
                            done = True
                        if data:
                            kept = data[: MAX_OUTPUT - len(output)]
                            output.extend(kept)
                            serial.write(kept)
                            if len(kept) != len(data):
                                raise Abort("failed", f"输出超过 {MAX_OUTPUT} 字节")
                            fragment.extend(data)
                            chunks = fragment.split(b"\n")
                            fragment = chunks.pop()
                            for chunk in chunks:
                                if len(chunk) > MAX_LINE:
                                    raise Abort("failed", "串口输出行过长")
                                line = chunk.rstrip(b"\r").decode("utf-8", "replace")
                                lines.append(line)
                                if not booted and boot(line) and proc.poll() is None:
                                    booted = True
                                    phase = "运行"
                                    deadline = time.monotonic() + run_seconds
                                    next_report = time.monotonic()
                                    note("内核启动行已收到")
                                if step is not None and booted and step[0](line):
                                    input_bytes += step[1]
                                    select.modify(master, selectors.EVENT_READ | selectors.EVENT_WRITE)
                                    note("按 guest 状态发送输入")
                                    step = next(steps, None)
                            if len(fragment) > MAX_LINE:
                                raise Abort("failed", "串口输出行过长")
                    if not done and flags & selectors.EVENT_WRITE:
                        try:
                            sent += os.write(master, input_bytes[sent : sent + 256])
                        except BlockingIOError:
                            pass
                        if sent == len(input_bytes):
                            select.modify(master, selectors.EVENT_READ)
                if done or (proc.poll() is not None and not ready):
                    try:
                        code = proc.wait(timeout=max(0.01, min(0.2, deadline - time.monotonic())))
                    except subprocess.TimeoutExpired:
                        raise Abort("failed", "进程关闭了 PTY 后未退出") from None
                    if step is not None:
                        raise Abort("failed", "未收到全部输入步骤所需的 guest 事件")
                    note({"returncode": code, "unsent": len(input_bytes) - sent,
                          "unterminated_bytes": len(fragment)})
                    if code != 0:
                        raise Abort("failed", f"{phase}进程退出码 {code}")
                    if not booted and not any(boot(line) for line in lines):
                        raise Abort("failed", "缺少启动行")
                    if sent != len(input_bytes):
                        raise Abort("failed", "输入没有完整送达")
                    break
        except OSError as exc:
            failure = Abort("environment_error", str(exc))
        except Abort as exc:
            failure = exc
        finally:
            phase = "清理"
            saved = {sig: signal.signal(sig, signal.SIG_IGN) for sig in (signal.SIGINT, signal.SIGTERM)}
            try:
                if proc is not None:
                    if group_alive(proc) and failure is None:
                        failure = Abort("failed", "主进程退出时仍有残留成员")
                    kill_group(proc, note)
                    proc.wait(timeout=2)
                    note({"pgid": proc.pid, "live_processes": 0})
            except (Abort, OSError, subprocess.SubprocessError) as exc:
                if proc is not None:
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except (ProcessLookupError, PermissionError):
                        pass
                failure = Abort("environment_error", "未能确认清理完成：" + str(exc))
            finally:
                os.close(master)
                for sig, handler in saved.items():
                    signal.signal(sig, handler)
        if failure is not None:
            note({"status": failure.status, "reason": str(failure)})
            raise failure
        return lines
