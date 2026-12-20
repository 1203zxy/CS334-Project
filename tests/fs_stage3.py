"""Run the RamFS userspace regression after scripts/build.sh."""
import secrets
import subprocess
import tempfile
from pathlib import Path

from acceptance import KERNEL, ROOT, qemu_base
from course_session import package
from runtime import run


def main():
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp) / "fs-stage3"
        subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-Wall", "-Werror",
                        "tests/user/fs-stage3.c", "-o", binary], cwd=ROOT, check=True)
        request = Path(tmp) / "request"
        package(request, {"case": b"fs-stage3", "program": binary.read_bytes(),
                          "program_path": b"/bin/fs-stage3", "argv": b"fs-stage3",
                          "uid": b"1234", "gid": b"2345", "cwd": b"/tmp/work"})
        nonce = secrets.token_hex(16)
        command = qemu_base(2) + ["-kernel", str(KERNEL), "-initrd", str(request),
                                  "-append", f"course_nonce={nonce}"]
        log = ROOT / "results/fs-stage3.log"
        log.parent.mkdir(exist_ok=True)
        lines = run(command, log, cwd=ROOT, start_seconds=40)
        if f"COURSE {nonce} fs-stage3 exit 0" not in lines:
            raise SystemExit(f"RamFS syscall regression failed, see {log}")
        print(f"RamFS syscall regression passed, see {log}")


if __name__ == "__main__":
    main()
