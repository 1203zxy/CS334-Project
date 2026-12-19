"""Run after scripts/build.sh, using the same QEMU configuration as Lab14."""
import re
import subprocess
import tempfile
from pathlib import Path

from acceptance import KERNEL, ROOT, qemu_base
from runtime import run


def main():
    with tempfile.TemporaryDirectory() as directory:
        image = Path(directory) / "ramfs-test.raw"
        subprocess.run(["bash", "scripts/init-ext2.sh", str(image)], cwd=ROOT, check=True)
        command = qemu_base(2) + [
            "-kernel", str(KERNEL), "-append", "lab14.shell=1 fs.regression=1",
            "-drive", f"if=none,id=disk,file={image},format=raw,readonly=on",
            "-device", "virtio-blk-device,drive=disk",
        ]
        log = ROOT / "results" / "ramfs-regression.log"
        log.parent.mkdir(exist_ok=True)
        lines = run(command, log, cwd=ROOT, start_seconds=30,
                    run_seconds=48, boot=lambda line: line == "FINAL boot cpus=2",
                    input_steps=[(re.compile(r"~ #\s*").fullmatch, b"exit\r")])
        if "RamFS regression passed" not in lines or "LAB14 shell exit" not in lines:
            raise SystemExit(f"RamFS regression failed, see {log}")
        print(f"RamFS regression passed, see {log}")


if __name__ == "__main__":
    main()
