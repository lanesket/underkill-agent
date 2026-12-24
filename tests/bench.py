"""Measure the release binary with a pseudo-terminal and a local API stub."""

import errno
import json
import os
import pty
import select
import subprocess
import sys
import tempfile
import termios
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from statistics import median
from time import perf_counter_ns

binary = Path("target/release/underkill").resolve()


first_chunk = threading.Event()


class Stub(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        request = json.loads(data)
        assert request["stream"]
        last = request["messages"][-1]
        if last["role"] == "tool":
            assert last["content"].endswith("\nhello")
        answer = {"role": "assistant", "content": "ok"}
        if last["role"] == "user" and last["content"][0]["text"] == "shell":
            call = {
                "name": "bash",
                "arguments": json.dumps({"command": "printf hello"}),
            }
            answer.update(
                content=None,
                tool_calls=[{"id": "1", "type": "function", "function": call}],
            )

        def frame(delta, reason=None):
            chunk = {"choices": [{"delta": delta, "finish_reason": reason}]}
            return f"data: {json.dumps(chunk)}\n\n".encode()

        probe = last["role"] == "user" and last["content"][0]["text"] == "stream"
        reason = "tool_calls" if "tool_calls" in answer else "stop"
        first = frame({"content": "first-"}) if probe else b""
        final = frame(answer, reason) + b"data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(first) + len(final)))
        self.end_headers()
        if probe:
            self.wfile.write(first)
            assert first_chunk.wait(3), "Underkill buffered the first fragment"
        self.wfile.write(final)


def sample(case):
    interactive = case in ("prompt", "resume", "large")
    args = [] if case == "prompt" else ["-s", case] if interactive else [case]
    master, slave = pty.openpty()
    termios.tcsetwinsize(slave, (24, 80))
    start = perf_counter_ns()
    proc = subprocess.Popen(
        [binary, *args], stdin=slave, stdout=slave, stderr=slave, env=env, cwd=root
    )
    os.close(slave)
    output = b""
    until = "› ".encode() if interactive else b"ok\r\n"
    elapsed = None
    try:
        while select.select([master], [], [], 5)[0]:
            try:
                chunk = os.read(master, 4096)
            except OSError as e:
                if e.errno != errno.EIO:
                    raise
                break  # Linux PTY hangup
            if not chunk:
                break
            output += chunk
            if case == "stream" and b"first-" in output:
                first_chunk.set()
            if elapsed is None and until in output:
                elapsed = (perf_counter_ns() - start) / 1e6
                if interactive:
                    os.write(master, b"\x04")
        else:
            proc.kill()
    finally:
        os.close(master)
    _, status, usage = os.wait4(proc.pid, 0)
    proc.returncode = os.waitstatus_to_exitcode(status)
    assert proc.returncode == 0 and elapsed is not None, output
    if case == "large":
        assert b"99999 " in output and len(output) < 1500
    if case == "stream":
        assert output.count(b"first-ok") == 1 and output.count(b"ok") == 1, output
    if case == "shell":
        assert b"printf hello" in output, output
    return elapsed, usage.ru_maxrss / (1024**2 if sys.platform == "darwin" else 1024)


with (
    tempfile.TemporaryDirectory() as root,
    HTTPServer(("127.0.0.1", 0), Stub) as server,
):
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = {
        "PATH": os.environ["PATH"],
        "TERM": "xterm-256color",
        "UNDERKILL_HOME": root,
        "UNDERKILL_WINDOW": "128000",
        "UNDERKILL_URL": f"http://127.0.0.1:{server.server_port}",
    }
    print(f"Binary: {binary.stat().st_size / 2**20:.2f} MiB")
    sample("stream")
    system = {"role": "system", "content": "test"}
    for case, turns in (("resume", 1000), ("large", 100000)):
        folder = Path(root) / case
        folder.mkdir()
        with (folder / "log.jsonl").open("w") as log:
            print(json.dumps({"cwd": str(Path(root).resolve())}), file=log)
            print(json.dumps(system), file=log)
            for i in range(turns):
                if case == "large" and i and i % 100 == 0:
                    print(
                        json.dumps({"start": [system]}, separators=(",", ":")), file=log
                    )
                for role in ("user", "assistant"):
                    msg = {"content": f"{i} " + "x" * 512, "role": role}
                    print(json.dumps(msg, separators=(",", ":")), file=log)
    for case in ("prompt", "resume", "large", "reply", "shell"):
        for _ in range(5):
            sample(case)
        times, rss = zip(*(sample(case) for _ in range(100)))
        print(
            case,
            f"median {median(times):.2f} ms, p95 {sorted(times)[94]:.2f} ms, "
            f"median peak RSS {median(rss):.2f} MiB",
            flush=True,
        )
