"""Run B's storage checks after scripts/build.sh, without a TAP or model service."""
import secrets
import subprocess
import tempfile
from pathlib import Path

from acceptance import KERNEL, ROOT, qemu_base
from course_session import load_resource, package
from runtime import run


def seed_paths(tests, absolute):
    tests.chmod(0o755)
    catalog = tests / "catalog"
    catalog.mkdir()
    catalog.chmod(0o750)
    for path, mode in [(tests / "team", 0o640), (tests / "public", 0o604),
                       (catalog / "item", 0o644)]:
        path.write_bytes(b"sample")
        path.chmod(mode)
    for name, target in {"seed-link": "seed.txt", "team-link": "team",
                         "dir-link": "catalog", "catalog/up": "../team",
                         "chain": "dir-link/up", "absolute": absolute,
                         "new-link": "catalog/new", "cycle": "cycle",
                         "catalog/alias": "item"}.items():
        (tests / name).symlink_to(target)


def main(kernel=KERNEL):
    results = ROOT / "results"
    results.mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="storage-stage6-", dir=results))
    print(out, flush=True)
    binary = out / "storage-stage6"
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-pthread", "-O2", "-Wall", "-Werror",
                    "tests/user/storage-stage6.c", "tests/user/storage-coordination.c",
                    "-o", binary], cwd=ROOT, check=True)
    token = secrets.token_hex(16)
    # Match the assistant's directory layout and ownership. No model replies are simulated.
    seed = out / "seed"
    for name in ("course", "tests", "tmp"):
        (seed / name).mkdir(parents=True)
    expected = {"tests/seed.txt": f"seed:{token}\n", "tests/result.txt": f"written:{token}\n",
                "tests/child.txt": f"child:{token}\n",
                "course/session.jsonl": '{"fixture":"' + token + '"}\n{"step":2}\n'}
    (seed / "tests/seed.txt").write_text(expected["tests/seed.txt"])
    seed_paths(seed / "tests", "/disk/tests/team")
    disk = out / "volume.raw"
    with disk.open("xb") as stream:
        stream.truncate(32 * 1024**2)
    subprocess.run(["mkfs.ext4", "-Fq", "-b", "4096", "-E", "root_owner=1000:1000",
                    "-d", seed, disk], check=True)
    owners = out / "owners.txt"
    owners.write_text("".join(f"set_inode_field /{path.relative_to(seed)} {field} 1000\n"
                              for path in seed.rglob("*") if not path.is_symlink() for field in ("uid", "gid")))
    subprocess.run(["debugfs", "-w", "-f", owners, disk], check=True, stdout=subprocess.DEVNULL)
    shell = load_resource(ROOT / "resources", "bin/busybox")
    if shell != (ROOT / "resources/agent/sh").read_bytes():
        raise SystemExit("Unexpected shell binary")
    for step, uid, gid in [("write", 1000, 1000), ("coordination", 1000, 1000),
                           ("group", 1001, 1000),
                           ("other", 1002, 1002), ("read", 1000, 1000)]:
        nonce = secrets.token_hex(16)
        request = out / f"{step}.request"
        package(request, {"case": b"storage-stage6", "program": binary.read_bytes(),
                          "program_path": b"/bin/storage-stage6", "cwd": b"/disk/tests",
                          "argv": b"storage-stage6\0" + step.encode() + b"\0" + token.encode(),
                          "uid": str(uid).encode(), "gid": str(gid).encode(), "file:/bin/sh": shell,
                          "file:/bin/cat": shell, "env": b"PATH=/bin:/usr/bin\0PWD=/disk/tests"})
        command = qemu_base(2) + ["-kernel", str(kernel), "-initrd", str(request),
                                  "-append", f"course_nonce={nonce}",
                                  "-drive", f"if=none,id=data,file={disk},format=raw,cache=writeback",
                                  "-device", "virtio-blk-device,drive=data"]
        lines = run(command, out / f"{step}.log", cwd=out, start_seconds=60)
        if f"COURSE {nonce} storage-stage6 exit 0" not in lines:
            raise SystemExit(f"guest {step} failed, see {out}")
        with (out / f"{step}.fsck").open("w") as log:
            subprocess.run(["e2fsck", "-fn", disk], stdout=log, stderr=subprocess.STDOUT, check=True)
        for path, content in expected.items():
            raw = subprocess.check_output(["debugfs", "-R", f"cat /{path}", disk],
                                          stderr=subprocess.DEVNULL)
            if raw != content.encode():
                raise SystemExit(f"host readback mismatch for {path}")
        print(step, "passed", flush=True)


if __name__ == "__main__":
    main()
