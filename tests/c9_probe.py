"""Compare bounded IPC regressions on native Linux and the release guest."""
import secrets
import shutil
import subprocess
import tempfile
from pathlib import Path

from acceptance import KERNEL, ROOT, boot
from course_session import package, verdict


def main():
    results = ROOT / "results"
    results.mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="c9-", dir=results))
    print(out, flush=True)
    shutil.copyfile(KERNEL, out / "kernel.elf")
    src = ROOT / "tests/c9-probe.c"
    flags = ["-O2", "-pthread", "-Wall", "-Werror", str(src), "-o"]
    subprocess.run(["cc", *flags, str(out / "native")], check=True)
    command = [str(out / "native")]
    if shutil.which("setpriv"):
        command = [
            "setpriv", "--bounding-set=-all", "--inh-caps=-all",
            "--ambient-caps=-all", *command,
        ]
    native = subprocess.check_output(command, timeout=15)
    (out / "native.log").write_bytes(native)
    if native != b"c9 ok\n":
        raise RuntimeError("unexpected Linux result")
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", *flags, str(out / "c9")], check=True)
    program = (out / "c9").read_bytes()
    nonce = secrets.token_hex(16)
    package(out / "c9.request", {
        "case": b"c9", "program": program, "argv": b"c9", "env": b"",
        "program_path": b"/bin/c9", "cwd": b"/ram", "uid": b"1000", "gid": b"1000",
    })
    lines, _ = boot(out, "guest", 2, ["-initrd", "c9.request", "-append", f"course_nonce={nonce}"])
    result = verdict(lines, nonce, "c9", program, native.decode().splitlines())
    if result["status"] != "passed":
        raise RuntimeError(result)
    print(result)


if __name__ == "__main__":
    main()
