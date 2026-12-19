#!/usr/bin/env python3
"""Closed test model for Pi's OpenAI-compatible SSE endpoint. No tool execution here."""
import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json

VERSION_COMMANDS = (
    ("busybox", "/bin/busybox", "stdout", "BusyBox v1.36.1"),
    ("sqlite", "/bin/sqlite3 -version", "stdout", "3.54.1"),
    ("nginx", "/bin/nginx -v", "stderr", "nginx version: nginx/1.30.8"),
)


def version_command(name, command):
    return (f"{command} > .{name}.stdout 2> .{name}.stderr; code=$?; "
            f"printf 'VERSION:{name}:stdout\\n'; cat .{name}.stdout; "
            f"printf 'VERSION:{name}:stderr\\n'; cat .{name}.stderr; "
            f"printf 'VERSION:{name}:exit=%s\\n' \"$code\"; exit \"$code\"")


def version_result(text, index):
    name, _, stream, version = VERSION_COMMANDS[index]
    stdout = f"VERSION:{name}:stdout"
    stderr = f"VERSION:{name}:stderr"
    exit_ok = f"VERSION:{name}:exit=0"
    start, mid, end = (text.find(marker) for marker in (stdout, stderr, exit_ok))
    if not 0 <= start < mid < end:
        return False
    selected = text[start:mid] if stream == "stdout" else text[mid:end]
    return version in selected



class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    stage = 0

    def setup(self):
        self.request.settimeout(8)
        super().setup()

    def do_POST(self):
        cls = type(self)
        try:
            size = int(self.headers.get("Content-Length", "0"))
            assert self.path == "/v1/chat/completions" and 0 < size <= 1024 * 1024
            body = json.loads(self.rfile.read(size))
            assert body["stream"] and body["model"] == "classroom"
            available = {t["function"]["name"] for t in body["tools"]}
            assert available >= {"read", "write", "bash"}
            if self.server.extension:
                assert "vars" in available
            messages = body["messages"]
            tools = {m["tool_call_id"]: json.dumps(m["content"]) for m in messages if m["role"] == "tool"}
            token = self.server.token
            commands = (
                ("read", {"path": "seed.txt"}),
                ("write", {"path": "result.txt", "content": f"written:{token}\n"}),
                ("bash", {"command": f"cat seed.txt && printf 'child:{token}\\n' > child.txt"}),
            )
            if self.server.final_versions:
                commands += tuple(("bash", {"command": version_command(name, command)})
                                  for name, command, _, _ in VERSION_COMMANDS)
            assert cls.stage <= len(commands)
            if cls.stage > 0:
                assert f"tool_{cls.stage - 1}" in tools
            if cls.stage in (1, 3):
                assert f"seed:{token}" in tools[f"tool_{cls.stage - 1}"]
            if cls.stage == 2:
                assert "error" not in tools["tool_1"].lower()
            if self.server.final_versions and cls.stage >= 4:
                assert version_result(tools[f"tool_{cls.stage - 1}"], cls.stage - 4)
            if cls.stage == 0:
                assert any(f"challenge:{token}" in json.dumps(m["content"]) for m in messages)
            if cls.stage < len(commands):
                tool, arguments = commands[cls.stage]
                delta = {"tool_calls": [{"index": 0, "id": f"tool_{cls.stage}", "type": "function",
                                         "function": {"name": tool, "arguments": json.dumps(arguments)}}]}
                reason = "tool_calls"
            else:
                delta, reason = {"content": f"verified:{token}"}, "stop"
            events = []
            for patch, finish in (({"role": "assistant", **delta}, None), ({}, reason)):
                event = {"id": f"completion-{cls.stage}", "object": "chat.completion.chunk", "created": 0,
                         "model": "classroom", "choices": [{"index": 0, "delta": patch, "finish_reason": finish}]}
                events.append(f"data: {json.dumps(event)}\n\n")
            payload = ("".join(events) + "data: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            print(json.dumps({"stage": cls.stage, "tool_results": list(tools), "tool_names": sorted(available),
                              "token": token}), flush=True)
            cls.stage += 1
        except (AssertionError, ValueError, KeyError, OSError) as exc:
            self.send_error(422)
            print(repr(exc), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("token")
    parser.add_argument("--extension", action="store_true")
    parser.add_argument("--final-versions", action="store_true")
    args = parser.parse_args()
    HTTPServer.allow_reuse_address = True
    with HTTPServer(("192.0.2.1", 8087), Handler) as server:
        server.token = args.token
        server.extension = args.extension
        server.final_versions = args.final_versions
        print("model ready", flush=True)
        server.serve_forever()
