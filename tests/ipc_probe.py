"""Run the supplemental IPC tests against an already built release kernel."""
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile

from acceptance import KERNEL, ROOT, boot
from course_session import package, verdict


def main():
    results = ROOT / "results"
    results.mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="ipc-", dir=results))
    print(out, flush=True)
    shutil.copyfile(KERNEL, out / "kernel.elf")
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-pthread", "-Wall", "-Werror",
                    str(ROOT / "tests/ipc-probe.c"), "-o", str(out / "ipc")], check=True)
    program = (out / "ipc").read_bytes()
    nonce = secrets.token_hex(16)
    package(out / "ipc.request", {
        "case": b"ipc", "program": program, "argv": b"ipc", "env": b"",
        "program_path": b"/bin/ipc", "cwd": b"/ram", "uid": b"1000", "gid": b"1000",
    })
    lines, _ = boot(out, "guest", 2, ["-initrd", "ipc.request", "-append", f"course_nonce={nonce}"])
    result = verdict(lines, nonce, "ipc", program, ["ipc ok"])
    print(result)
    if result["status"] != "passed":
        raise SystemExit(1)


if __name__ == "__main__":
    main()
