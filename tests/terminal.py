"""Regression tests for the real terminal and HTTP transport, without a provider."""

import json
import os
import pty
import select
import signal
import subprocess
import sys
import tempfile
import termios
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/underkill").resolve()
requests = []
pending, closed = threading.Event(), threading.Event()


def frame(delta, reason=None, **extra):
    data = {**extra, "choices": [{"delta": delta, "finish_reason": reason}]}
    return f"data: {json.dumps(data)}\n\n"


class Stub(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        assert self.path == "/v1/models"
        assert self.headers["Authorization"] == "Bearer test-key"
        self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        assert self.path == "/v1/chat/completions"
        assert body["model"] == "test/claude" and "cache_control" not in body
        h = body["messages"]
        requests.append(h)
        task = next(
            m["content"][0]["text"]
            for m in reversed(h)
            if m["role"] == "user" and isinstance(m["content"], list)
        )
        if task == "quiet":
            assert "stream" not in body and "stream_options" not in body
        if task == "custom":
            assert self.headers["Authorization"] == "Bearer test-key"
            assert "tokens used" in h[-1]["content"][1]["text"]
        else:
            assert "Authorization" not in self.headers
        if task == "cancel":
            self.connection.settimeout(4)
            pending.set()
            if not self.connection.recv(1):
                closed.set()
            return
        errors = {
            "long": {"message": "prompt is too long: 9000 tokens"},
            "tokens": {
                "message": "The input token count (9000) exceeds the maximum number of tokens allowed (8192)."
            },
            "legacy": {
                "message": "This model's maximum context length is 8192 tokens. You requested 9000."
            },
            "blocked": {"code": "403", "message": "blocked by provider"},
            "output": {
                "metadata": {"error_type": "max_tokens_exceeded"},
                "message": "Your input exceeds the context window.",
            },
            "budget": {
                "metadata": {
                    "error_type": "token_limit_exceeded",
                    "raw": "context length exceeded",
                },
                "message": "budget exceeded",
            },
            "quota": {"code": "token_limit_exceeded", "message": "prompt is too long"},
            "option": {
                "message": "max_tokens exceeds the maximum number of tokens allowed"
            },
        }
        if task in errors:
            self.send_response(200)
            self.end_headers()
            self.wfile.write(
                json.dumps({"error": {"code": "400", **errors[task]}}).encode()
            )
            return
        if task == "oversize":
            self.send_error(413)
            return
        call = {
            "tool_calls": [
                {
                    "id": "one",
                    "function": {
                        "name": "bash",
                        "arguments": '{"command":"echo ran >> count"}',
                    },
                }
            ]
        }
        if task == "sse-full":
            data = 'data: {"error":{"code":400,"metadata":{"error_type":"context_length_exceeded"}}}\n\n'
        elif h[-1]["role"] == "tool":
            if task == "quiet":
                assert h[-2]["reasoning_content"] == "opaque"
                assert h[-2]["tool_calls"][0]["extra_content"] == {"signature": "abc"}
            data = frame({"content": "done"}, "stop")
        elif task == "parallel" and not isinstance(h[-1]["content"], str):
            second = dict(call["tool_calls"][0], id="two", index=1)
            data = frame(call) + frame({"tool_calls": [second]}, "tool_calls")
        elif task == "parallel":
            assert h[-1]["content"].startswith("No tools ran")
            data = frame({"content": "recovered"}, "stop")
        elif task == "controls":
            data = frame({"content": "first\x1b"}) + frame(
                {"content": "[2J\x07last"}, "stop"
            )
        elif task == "late":
            data = frame({}, "stop") + frame(call, "stop", usage={"total_tokens": 32})
        elif task == "broken":
            data = frame(call)
        elif task == "bad":
            data = frame(call, "stop")
        elif task == "wrong-chunk":
            invalid = {"tool_calls": [{"index": 0, "function": {"arguments": {}}}]}
            data = frame(call) + frame(invalid, "tool_calls")
        elif task == "wrong-role":
            data = frame(dict(call, role="user"), "tool_calls")
        elif task == "wrong-type":
            call["tool_calls"][0]["type"] = "custom"
            data = frame(call, "tool_calls")
        elif task == "limit":
            data = frame({"content": "fragment"}, "length")
        elif task == "ask":
            os.write(master, b"y\r")
            data = frame(call, "tool_calls")
        elif task == "quiet":
            call["tool_calls"][0]["extra_content"] = {"signature": "abc"}
            call["reasoning_content"] = "que"
            data = frame({"content": "progress", "reasoning_content": "opa"}) + frame(
                call, "tool_calls"
            )
        else:
            data = frame({"content": "done"}, "stop")
        if task == "quiet":
            reason = "stop" if h[-1]["role"] == "tool" else "tool_calls"
            data += frame(
                {"content": "", "role": "assistant"},
                reason,
                usage={"total_tokens": 123},
            )
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if task == "early-eof" and requests.count(h) == 1:
            self.wfile.write(frame(call).encode())
        elif task == "late-eof":
            self.wfile.write(frame({"content": "partial"}).encode())
        elif task == "busy" and requests.count(h) == 1:
            self.wfile.write(b'data: {"error":{"code":"server_error"}}\n\n')
        else:
            self.wfile.write((data + "data: [DONE]\n\n").encode())


def prompt(keys="", until="› "):
    os.write(master, keys.encode())
    data = b""
    while until.encode() not in data:
        assert select.select([master], [], [], 4)[0], data
        data += os.read(master, 4096)
    return data


def large_session(root):
    folder = Path(root) / "large"
    folder.mkdir()
    path = folder / "log.jsonl"
    with path.open("w") as log:

        def record(event):
            print(
                json.dumps(event, sort_keys=True, separators=(",", ":")),
                file=log,
            )

        record({"cwd": str(Path(root).resolve())})
        system = {"role": "system", "content": "start"}
        record(system)
        for i in range(2500):
            if i % 200 == 0 and i:
                record({"start": [system]})
            record({"role": "user", "content": f"question {i}"})
            record(
                {
                    "message": {
                        "role": "assistant",
                        "content": f"answer {i}\n\x1b[31m" + "x" * 1000,
                    }
                }
            )
        record({"start": [system, {"role": "user", "content": "saved context"}]})
        record({"role": "user", "content": "last prompt"})
        record({"message": {"role": "assistant", "content": "last reply"}})
    size = path.stat().st_size
    with path.open("ab") as log:
        log.write(b'{"partial"')
    return path, size


with (
    tempfile.TemporaryDirectory() as root,
    ThreadingHTTPServer(("127.0.0.1", 0), Stub) as api,
):
    threading.Thread(target=api.serve_forever, daemon=True).start()
    env = {
        "PATH": os.environ["PATH"],
        "TERM": "xterm",
        "NO_COLOR": "1",
        "UNDERKILL_HOME": root,
        "UNDERKILL_WINDOW": "8192",
        "UNDERKILL_URL": f"http://127.0.0.1:{api.server_port}/v1/",
        "UNDERKILL_MODEL": "test/claude",
        "OPENROUTER_API_KEY": "must-not-forward",
    }
    failed = subprocess.run(
        [binary, "-s", "pipe"],
        check=False,
        input=b"sse-full\n",
        cwd=root,
        env=env,
        capture_output=True,
        timeout=4,
    )
    assert failed.returncode and b"request too large" in failed.stderr
    subprocess.run(
        [binary, "-c", "next"],
        cwd=root,
        env=env,
        capture_output=True,
        check=True,
        timeout=4,
    )
    assert "sse-full" not in json.dumps(requests[-1])
    assert requests[0][0] == requests[1][0]
    custom = dict(env, UNDERKILL_API_KEY="test-key")
    del custom["UNDERKILL_WINDOW"]
    subprocess.run(
        [binary, "custom"],
        cwd=root,
        env=custom,
        capture_output=True,
        check=True,
        timeout=4,
    )
    for args in (
        ["--quiet", "-s", "test"],
        ["--quiet", "-c"],
        ["--ask"],
        ["-s", "large"],
    ):
        if "large" in args:
            path, size = large_session(root)
        master, slave = pty.openpty()
        termios.tcsetwinsize(slave, (24, 80))
        if args == ["--ask"]:
            hidden = subprocess.run(
                [binary, "--ask", "ask"],
                check=False,
                cwd=root,
                env=env,
                stdin=slave,
                stdout=slave,
                stderr=subprocess.PIPE,
                timeout=4,
            )
            assert hidden.returncode and b"requires a terminal" in hidden.stderr
        p = subprocess.Popen(
            [binary, *args],
            cwd=root,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
        )
        try:
            start = prompt()
            if "large" in args:
                assert (
                    b"answer 2499" in start
                    and b"last reply" in start
                    and b"question 2497" not in start
                ), start[:700]
                assert (
                    b"saved context" not in start
                    and b"\x1b[31m" not in start
                    and len(start) < 1000
                )
                line = next(
                    s for s in start.decode().splitlines() if "answer 2499" in s
                )
                assert len(line) < 80, line
                assert path.stat().st_size == size
                calls = len(requests)
                assert b"large" in prompt("/resume\r", "/resume NAME")
                prompt("/resume missing\r", "unknown session")
                assert not Path(root, "missing").exists()
                prompt("/resume te\t\r", "resumed test")
                prompt("/resume lar\t\r", "last reply")
                assert len(requests) == calls
                prompt("\x1b[A", "last prompt")
                prompt("\x03")
                prompt("continue\r", "done")
                assert (
                    requests[-1][1]["content"] == "saved context"
                    and len(requests[-1]) == 5
                )
                continue
            if "--quiet" in args:
                assert b"resumed" not in start and b"fragment" not in start
            if args[0] == "--ask":
                n = len(requests)
                assert prompt("late-eof\r").count(b"partial") == 1
                assert len(requests) == n + 1
                prompt("ask\r", "Run?")
                assert b"done" in prompt("n\r")
                assert (Path(root) / "count").read_text() == "ran\n"
                assert "Denied" in requests[-1][-1]["content"]
                continue
            if "-s" in args:
                assert "first�[2J�last".encode() in prompt("controls\r")
                assert b"recovered" in prompt("parallel\r")
                assert b"choice after finish" in prompt("late\r")
                assert b"interrupted stream" in prompt("broken\r")
                for task in ("early-eof", "busy"):
                    n = len(requests)
                    assert b"done" in prompt(task + "\r")
                    assert len(requests) == n + 2 and requests[n] == requests[n + 1]
                assert b"unfinished tool call" in prompt("bad\r")
                assert b"invalid message role" in prompt("wrong-role\r")
                assert b"invalid tool call" in prompt("wrong-type\r")
                assert b"invalid tool call" in prompt("wrong-chunk\r")
                assert not (Path(root) / "count").exists()
                answer = prompt("quiet\r")
                assert b"progress" not in answer and b"done" in answer
                log = (Path(root) / "test/log.jsonl").read_text().splitlines()
                assert json.loads(log[-1])["tokens"] == 123
                assert (Path(root) / "count").read_text() == "ran\n"
                assert b"incomplete reply: length" in prompt("limit\r")
                os.write(master, b"cancel\r")
                # macOS blocks terminal mode changes until pending output is read.
                for _ in range(60):
                    if pending.wait(0.05):
                        break
                    if select.select([master], [], [], 0)[0]:
                        os.read(master, 4096)
                assert pending.is_set()
                p.send_signal(signal.SIGINT)
                assert b"interrupted" in prompt()
                assert closed.wait(1)
                assert b"403" in prompt("blocked\r")
                for task in ("output", "budget", "option", "quota"):
                    assert b"HTTP 400" in prompt(task + "\r"), task
                for task in ("oversize", "long", "tokens", "legacy"):
                    assert b"request too large" in prompt(task + "\r")
                (Path(root) / "AGENTS.md").write_text("New project rule")
            assert b"done" in prompt("continue\r")
            if "-c" in args:
                assert "New project rule" in requests[-1][0]["content"]
            tasks = {
                m["content"][0]["text"] for m in requests[-1] if m["role"] == "user"
            }
            assert tasks.isdisjoint({"long", "oversize", "tokens", "legacy"})
            assert {"output", "budget", "option", "quota"} <= tasks
            history = json.dumps(requests[-1])
            assert "No tools ran" not in history
            assert "fragment" not in history and "cancelled" in history.lower()
        finally:
            p.kill()
            p.wait()
            os.close(slave)
            os.close(master)

    # A reader such as head can finish before the program prints.
    reader, writer = os.pipe()
    os.close(reader)
    with os.fdopen(writer, "wb") as closed_pipe:
        for arg in ("--help", "/model"):
            out = subprocess.run(
                [binary, arg],
                check=True,
                cwd=root,
                env=env,
                stdout=closed_pipe,
                stderr=subprocess.PIPE,
                timeout=4,
            )
            assert not out.stderr, out
        out = subprocess.run(
            [binary, "-v", "quiet"],
            check=True,
            cwd=root,
            env=env,
            stdout=subprocess.PIPE,
            stderr=closed_pipe,
            timeout=4,
        )
        assert out.stdout == b"done\n", out
print("Terminal regressions passed")
