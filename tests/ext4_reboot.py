"""Run after scripts/build.sh. Only write to a fresh disposable Ext4 image."""
import hashlib
import re
import secrets
import subprocess
import tempfile
from pathlib import Path

from acceptance import KERNEL, ROOT, qemu_base
from course_session import package
from runtime import run


def main():
    results = ROOT / "results"
    results.mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="ext4-reboot-", dir=results))
    print(out, flush=True)
    binary = out / "ext4-reboot"
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-Wall", "-Werror",
                    "tests/user/ext4-reboot.c", "-o", binary], cwd=ROOT, check=True)
    image = out / "volume.raw"
    with image.open("xb") as f:
        f.truncate(128 * 1024 * 1024)
    subprocess.run(["mkfs.ext4", "-Fq", "-b", "4096", "-E", "root_owner=1000:1000", image],
                   check=True)
    seed = secrets.randbelow(1000000)
    expected = bytes((i * 29 + (i >> 8) + seed) % 251 for i in range(98317)) + bytes(4997) + b"end"
    for step in ("write", "read"):
        request = out / f"{step}.request"
        package(request, {"case": b"ext4-reboot", "program": binary.read_bytes(),
                          "program_path": b"/bin/ext4-reboot",
                          "argv": b"ext4-reboot\0" + step.encode() + b"\0" + str(seed).encode(),
                          "uid": b"1000", "gid": b"1000", "cwd": b"/disk/tests"})
        nonce = secrets.token_hex(16)
        command = qemu_base(2) + ["-kernel", str(KERNEL), "-initrd", str(request),
                                  "-append", f"course_nonce={nonce}",
                                  "-drive", f"if=none,id=data,file={image},format=raw,cache=writeback",
                                  "-device", "virtio-blk-device,drive=data"]
        trace = out / "sync.trace"
        if step == "write":
            command = ["strace", "-f", "-yy", "-e", "trace=fsync,fdatasync",
                       "-o", str(trace)] + command
        lines = run(command, out / f"{step}.log", cwd=out, start_seconds=90)
        if f"COURSE {nonce} ext4-reboot exit 0" not in lines:
            raise SystemExit(f"guest {step} failed, see {out}")
        if step == "write" and not re.search(r"(?:fsync|fdatasync)\(.*volume\.raw>\)\s+= 0",
                                             trace.read_text()):
            raise SystemExit("No successful host disk sync")
        with (out / f"{step}.fsck").open("w") as log:
            subprocess.run(["e2fsck", "-fn", image], stdout=log, stderr=subprocess.STDOUT, check=True)
        raw = subprocess.check_output(["debugfs", "-R", "cat /persistent.bin", image])
        if raw != expected:
            raise SystemExit("host readback mismatch")
        print(step, len(raw), hashlib.sha256(raw).hexdigest(), flush=True)


if __name__ == "__main__":
    main()
