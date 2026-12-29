"""Check inbound and outbound TCP with an isolated course TAP and the built kernel."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile

from acceptance import ROOT, KERNEL, boot, qemu_base
from agent_case import isolated_tap
from course_session import package, verdict


def client():
    payload = secrets.token_bytes(65536)
    with socket.create_connection(("192.0.2.2", 9090), timeout=15) as conn:
        conn.sendall(payload)
        conn.shutdown(socket.SHUT_WR)
        with conn.makefile("rb") as stream:
            if stream.read(len(payload) + 1) != payload:
                raise ValueError("TCP echo mismatch")


def exchange(server):
    conn, _ = server.accept()
    with conn:
        conn.settimeout(10)
        if conn.recv(4, socket.MSG_WAITALL) != b"open":
            raise ValueError("outbound connection failed")
        conn.sendall(b"!")
    with ThreadPoolExecutor(max_workers=4) as pool:
        clients = [pool.submit(client) for _ in range(4)]
        for task in clients:
            task.result()


def main(tap):
    isolated_tap(tap)
    out = Path(tempfile.mkdtemp(prefix="tcp-", dir=ROOT / "results"))
    print(out, flush=True)
    shutil.copyfile(KERNEL, out / "kernel.elf")
    subprocess.run(["riscv64-linux-gnu-gcc", "-static", "-O2", "-Wall", "-Werror",
                    str(ROOT / "tests/tcp-probe.c"), "-o", str(out / "tcp")], check=True)
    program = (out / "tcp").read_bytes()
    nonce = secrets.token_hex(16)
    dtb = out / "net.dtb"
    subprocess.run(qemu_base(2) + ["-machine", f"dumpdtb={dtb}"], check=True)
    parent = subprocess.check_output(["fdtget", "-t", "u", dtb, "/soc/virtio_mmio@10008000",
                                      "interrupt-parent"]).strip()
    package(out / "tcp.request", {
        "case": b"tcp", "program": program, "argv": b"tcp", "env": b"",
        "program_path": b"/bin/tcp", "cwd": b"/ram", "uid": b"1000", "gid": b"1000",
        "network": b"192.0.2.2/30", "plic": parent,
    })
    options = ["-initrd", "tcp.request", "-append", f"course_nonce={nonce}",
               "-netdev", f"tap,id=tcp,ifname={tap},script=no,downscript=no",
               "-device", "virtio-net-device,netdev=tcp,mac=02:00:00:00:05:02"]
    with socket.create_server(("192.0.2.1", 9091)) as server, ThreadPoolExecutor(1) as pool:
        server.settimeout(10)
        peer = pool.submit(exchange, server)
        lines, _ = boot(out, "guest", 2, options, run_seconds=25)
        result = verdict(lines, nonce, "tcp", program, ["tcp ok"])
        peer.result()
        print(result)


if __name__ == "__main__":
    main(sys.argv[1])
