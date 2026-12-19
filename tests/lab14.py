"""Bounded, prompt-driven Lab14 guest regression."""
import hashlib
import re
from runtime import Abort, run


def run_lab14(root, directory, qemu_base, platform_check):
    image = directory / "lab14.raw"
    run(["bash", "scripts/init-ext2.sh", str(image)], directory / "ext2-format.log",
        cwd=root, start_seconds=30)
    digest = lambda: hashlib.sha256(image.read_bytes()).hexdigest()
    contents = digest()
    prompt = re.compile(r"~ #\s*").fullmatch
    cases = {}
    for title, commands in (
        ("shell-and-files", [b"hello_world\r", b"missing-lab14-cmd\r",
                             b"basics_probe\r", b"read_ext2_file\r", b"ext2_probe\r", b"exit\r"]),
        ("shell-eof", [b"\x04"]),
    ):
        command = qemu_base(2) + [
            "-kernel", str(directory / "kernel.elf"), "-append", "lab14.shell=1",
            "-drive", "if=none,id=lab14,file=lab14.raw,format=raw,readonly=on",
            "-device", "virtio-blk-device,drive=lab14",
        ]
        lines = run(command, directory / (title + ".log"), cwd=directory,
                    start_seconds=40, run_seconds=48,
                    boot=lambda line: line == "FINAL boot cpus=2",
                    input_steps=[(prompt, item) for item in commands])
        platform_check(lines, 2)
        if title == "shell-eof":
            expected = [r"LAB14 shell EOF"]
        else:
            expected = [r"Hello World!, my pid: [1-9]\d*", r"LAB14 exec error missing-lab14-cmd errno=2",
                        r"LAB14 clock-monotonic ok", r"LAB14 unsupported-clock ok",
                        r"LAB14 pipe-bytes ok", r"LAB14 pipe-eof ok",
                        r"LAB14 fork-and-private-map ok", r"LAB14 wait-reaped ok",
                        r"LAB14 exec-errno ok", r"LAB14 exec-argv-env ok",
                        r"LAB14 exec-replacement-wait ok", r"LAB14 illegal-instruction-child-only ok",
                        r"LAB14 ext2 hello ok", r"LAB14 ext2 bytes=9329 eof=ok readonly=ok", r"LAB14 shell exit"]
            children = [m.groups() for line in lines if (m := re.fullmatch(r"LAB14 waited pid=(\d+) status=(\d+)", line))]
            if len(children) != 5 or len({pid for pid, _ in children}) != 5 or [int(s) for _, s in children] != [0, 127 << 8, 0, 0, 0]:
                raise Abort("failed", f"Shell 未按次序回收五个命令进程：{children}")
        position = 0
        for pattern in expected:
            pos = next((pos for pos in range(position, len(lines)) if re.fullmatch(pattern, lines[pos])), None)
            if pos is None:
                raise Abort("failed", f"{title} 缺少轨迹 {pattern}")
            position = pos + 1
        if digest() != contents:
            raise Abort("failed", "只读 Ext2 镜像发生变化")
        cases[title] = {"status": "passed", "ext2_sha256": contents, "log": title + ".log",
                        "checked": expected}
    return cases
