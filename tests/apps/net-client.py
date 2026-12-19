#!/usr/bin/env python3
"""独立 TAP 端点的两种应用协议检查。只连接实验保留地址。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import http.client
import json
import os
import re
import sys
import subprocess
from pathlib import Path
import socket
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pins import VERSIONS, MANIFEST_SHA256, apachebench as checked_apachebench, verify

SPEC = VERSIONS["nginx"]
GUEST = VERSIONS["qemu"]["network"]["guest"]
HTTP_PORT = SPEC["port"]
URL = f"http://{GUEST}:{HTTP_PORT}{SPEC['path']}"


def apachebench(log, expected, config, requests, executable, tool):
    concurrency = config["concurrency"]
    argv = [executable, "-q", "-n", str(requests), "-c", str(concurrency),
            "-s", str(SPEC["client_timeout_seconds"])]
    if config["keepalive"]:
        argv.append("-k")
    argv.append(URL)
    started = time.monotonic()
    with log.open("xb") as stream:
        code = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=stream, stderr=stream,
                              timeout=config["deadline_seconds"], check=False).returncode
    host_seconds = time.monotonic() - started
    report = log.read_text()
    def parse(pattern, key, optional=False):
        matches = re.findall(pattern, report, re.MULTILINE)
        if optional and not matches:
            return 0
        if len(matches) != 1:
            raise ValueError(f"ApacheBench 输出缺少唯一字段 {key}")
        return float(matches[0])
    count = int(parse(r"^Complete requests:\s+(\d+)$", "complete"))
    failed = int(parse(r"^Failed requests:\s+(\d+)$", "failed"))
    non2xx = int(parse(r"^Non-2xx responses:\s+(\d+)$", "non2xx", optional=True))
    reused = int(parse(r"^Keep-Alive requests:\s+(\d+)$", "keepalive"))
    bytes_per_body = int(parse(r"^Document Length:\s+(\d+) bytes$", "document length"))
    transferred = int(parse(r"^HTML transferred:\s+(\d+) bytes$", "html transferred"))
    if (code != 0 or count != requests or failed or non2xx or (config["keepalive"] and reused <= concurrency)
            or bytes_per_body != len(expected) or transferred != count * len(expected)):
        raise ValueError(f"ApacheBench 请求、复用或正文长度不符，查看 {log}")
    result = {"tool_release": report.splitlines()[0], "argv": argv, "exit": code,
              "tool": tool, "host_monotonic_seconds": host_seconds, "versions_sha256": MANIFEST_SHA256,
              "complete": count, "failed": failed, "non2xx": non2xx,
              "keepalive_responses": reused, "body_bytes": bytes_per_body, "log": str(log)}
    for label, patt in {
        "seconds": r"^Time taken for tests:\s+([\d.]+) seconds$",
        "requests_per_second": r"^Requests per second:\s+([\d.]+) \[#/sec\] \(mean\)$",
        "latency_mean_ms": r"^Time per request:\s+([\d.]+) \[ms\] \(mean\)$",
        "time_per_request_all_concurrent_ms":
            r"^Time per request:\s+([\d.]+) \[ms\] \(mean, across all concurrent requests\)$",
        "p50_ms": r"^\s+50%\s+(\d+)\s*$",
        "p95_ms": r"^\s+95%\s+(\d+)\s*$",
    }.items():
        result[label] = parse(patt, label)
    return result


def check_http(expected):
    def client(_):
        conn = http.client.HTTPConnection(GUEST, HTTP_PORT, timeout=5)
        try:
            conn.request("GET", "/nginx-body.txt")
            response = conn.getresponse()
            assert response.status == 200 and response.read(4096) == expected
            assert conn.sock is not None, "HTTP keep-alive 未保留连接"
            prior = conn.sock
            conn.request("GET", "/nginx-body.txt")
            response = conn.getresponse()
            assert response.status == 200 and response.read(4096) == expected and conn.sock is prior
        finally:
            conn.close()
    with ThreadPoolExecutor(max_workers=8) as pool:
        list(pool.map(client, range(8)))
    return {"concurrent_clients": 8, "exact_http_responses": 16, "keepalive_reuse": 8}


def wait_port(port):
    until = time.monotonic() + 20
    while time.monotonic() < until:
        try:
            with socket.create_connection((GUEST, port), timeout=1):
                return
        except OSError:
            time.sleep(.2)
    raise TimeoutError(f"端口 {port} 无法连接")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--app", choices=("nginx",), default="nginx")
    parser.add_argument("--profile", choices=("quick", "formal"), default="quick")
    args = parser.parse_args()
    result = {}
    if args.app in ("all", "nginx"):
        wait_port(HTTP_PORT)
        file = Path(__file__).with_name("nginx-body.txt")
        verify(file, SPEC["fixtures"][file.name])
        body = file.read_bytes()
        executable, tool = checked_apachebench()
        config = SPEC[args.profile]
        start = time.monotonic()
        result["nginx"] = check_http(body)
        result["nginx"]["profile"] = args.profile
        if config["warmup_requests"]:
            result["nginx"]["warmup"] = apachebench(args.output.with_suffix(".warmup.ab.log"), body, config,
                                                     config["warmup_requests"], executable, tool)
        result["nginx"]["apachebench"] = apachebench(args.output.with_suffix(".ab.log"), body, config,
                                                       config["requests"], executable, tool)
        result["nginx"]["post_run"] = check_http(body)
        result["nginx"]["workload_seconds"] = time.monotonic() - start
    temp = args.output.with_suffix(".tmp")
    temp.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    temp.replace(args.output)
    print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
