"""Run the supplemental event tests against an already built release kernel."""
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
    out = Path(tempfile.mkdtemp(prefix="events-", dir=results))
    print(out, flush=True)
    shutil.copyfile(KERNEL, out / "kernel.elf")
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-pthread", "-Wall", "-Werror",
                    str(ROOT / "tests/events-probe.c"), "-o", str(out / "events")], check=True)
    program = (out / "events").read_bytes()
    nonce = secrets.token_hex(16)
    package(out / "events.request", {
        "case": b"events", "program": program, "argv": b"events", "env": b"",
        "program_path": b"/bin/events", "cwd": b"/ram", "uid": b"1000", "gid": b"1000",
    })
    lines, _ = boot(out, "guest", 2, ["-initrd", "events.request", "-append", f"course_nonce={nonce}"])
    print(verdict(lines, nonce, "events", program, ["events ok"]))


if __name__ == "__main__":
    main()
