#!/usr/bin/env python3
"""隔离 TAP 的独立链路端点。仅在实验工作虚拟机的私有网络命名空间运行。"""

import argparse
import json
import os
from pathlib import Path
import secrets
import socket
import time

TYPES = bytes.fromhex("88b5")
GUEST = bytes.fromhex("020000000502")
PEER = bytes.fromhex("020000000501")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("tap")
    parser.add_argument("result", type=Path)
    parser.add_argument("--ready", type=Path, required=True)
    args = parser.parse_args()
    if os.stat("/proc/self/ns/net").st_ino == os.stat("/proc/1/ns/net").st_ino:
        raise SystemExit("拒绝在默认网络命名空间发送帧")
    if set(os.listdir("/sys/class/net")) != {"lo", args.tap}:
        raise SystemExit("命名空间必须只有环回接口和专用 TAP")
    if not Path(f"/sys/class/net/{args.tap}/tun_flags").exists():
        raise SystemExit("指定接口不是 TAP")
    challenge = secrets.token_bytes(50)
    tx = GUEST + PEER + TYPES + challenge
    expected = PEER + GUEST + TYPES + bytes(value ^ 0xA5 for value in challenge)
    result = args.result.resolve()
    nonce = result.with_suffix(".nonce")
    nonce.write_text(challenge.hex() + "\n", encoding="ascii")
    with socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(0x88B5)) as sock:
        sock.bind((args.tap, 0))
        sock.settimeout(0.15)
        start = args.ready
        wait_limit = time.monotonic() + 800
        while not start.exists():
            if time.monotonic() >= wait_limit:
                raise SystemExit("外端等待启动超时")
            time.sleep(0.05)
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            sock.send(tx)
            try:
                frame = sock.recv(1518)
            except TimeoutError:
                continue
            if frame != expected:
                continue
            temp = result.with_suffix(".tmp")
            temp.write_text(json.dumps({"challenge": challenge.hex(), "verified_bytes": len(frame),
                                        "sent": tx.hex(), "received": frame.hex(),
                                        "netns_inode": os.stat("/proc/self/ns/net").st_ino}) + "\n", encoding="ascii")
            temp.replace(result)
            print("TAP 端点匹配 64 字节请求和响应", flush=True)
            return 0
    raise SystemExit("外端未收到符合约定的完整响应")


if __name__ == "__main__":
    raise SystemExit(main())
