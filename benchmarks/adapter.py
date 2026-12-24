"""Run Underkill locally, forwarding each Bash invocation to Harbor."""

import asyncio
import json
import os
import shlex
import signal
import socket
import sys
import tempfile
from pathlib import Path
from uuid import uuid4


def bash():
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(os.environ["SHELL_SOCKET"])
        sock.sendall((json.dumps(sys.argv[2]) + "\n").encode())
        with sock.makefile("rb") as stream:
            path = stream.readline().strip()

            def interrupted(*_):
                os.write(2, b"[partial output at " + path + b"]\n")
                sys.exit(1)

            signal.signal(signal.SIGTERM, interrupted)
            status = int(stream.readline())
            sys.stdout.buffer.write(stream.read())
        sys.exit(status)


async def remote_shell(environment, command, reader, writer):
    # Underkill kills the local shim on timeout. Stop its remote process group
    # before the next command can inspect or modify the same checkout.
    pidfile = f"/tmp/underkill-{uuid4().hex}"
    script = shlex.quote(f"echo $$ > {pidfile}\n{command}")
    # Keep full output where the model can read it. Its shell runs in the
    # container and has no access to the files written by the host CLI.
    output = pidfile + ".out"
    writer.write(f"{output}\n".encode())
    wrapped = f"""setsid -w bash -c {script} > {output} 2>&1
rc=$?
rm -f {pidfile}
size=$(wc -c < {output})
if [ "$size" -gt 16000 ]; then
    head -c 7900 {output}
    printf '\\n[truncated; %s bytes at {output}]\\n' "$size"
    tail -c 7900 {output}
else
    cat {output}
    [ "$rc" -eq 137 ] || rm -f {output}
fi
exit "$rc"
"""
    async with asyncio.TaskGroup() as group:
        peer = group.create_task(reader.read())
        run = group.create_task(environment.exec(wrapped))
        try:
            await asyncio.wait([peer, run], return_when=asyncio.FIRST_COMPLETED)
        finally:
            peer.cancel()
            if not run.done():
                stop = (
                    f"for i in {{1..50}}; do [[ -s {pidfile} ]] && break; sleep .05; done; "
                    f'read -r pid < {pidfile} && [[ $pid =~ ^[0-9]+$ && $pid -gt 1 ]] && kill -KILL -- "-$pid"'
                )
                await environment.exec("bash -c " + shlex.quote(stop), timeout_sec=10)
                await asyncio.wait_for(run, timeout=10)
    return None if reader.at_eof() else run.result()


if __name__ == "__main__":
    bash()
else:
    import time
    import tomllib

    from atif import export
    from harbor.agents.base import BaseAgent
    from harbor.agents.capabilities import AgentCapabilities
    from harbor.agents.installed.base import NonZeroAgentExitCodeError
    from harbor.agents.options import AgentOptions
    from pydantic import PositiveFloat

    ROOT = Path(__file__).resolve().parents[1]

    class Options(AgentOptions):
        trial_limit: PositiveFloat | None = None

    class Underkill(BaseAgent):
        capabilities = AgentCapabilities(atif=True)
        options_model = Options

        @staticmethod
        def name():
            return "underkill"

        def version(self):
            with (ROOT / "Cargo.toml").open("rb") as cargo:
                return tomllib.load(cargo)["package"]["version"]

        async def setup(self, environment):
            pass

        async def run(self, instruction, environment, context):
            serial = asyncio.Lock()

            async def execute(reader, writer):
                try:
                    line = await reader.readline()
                    if not line:
                        return
                    command = json.loads(line)
                    async with serial:
                        started = time.monotonic()
                        result = await remote_shell(
                            environment, command, reader, writer
                        )
                        with (self.logs_dir / "shell.jsonl").open("a") as log:
                            print(
                                json.dumps({"seconds": time.monotonic() - started}),
                                file=log,
                            )
                    if result is not None:
                        output = (result.stdout or "") + (result.stderr or "")
                        try:
                            writer.write(f"{result.return_code}\n{output}".encode())
                            await writer.drain()
                        except ConnectionError:
                            pass  # The local shell timed out during delivery.
                finally:
                    writer.close()

            with tempfile.TemporaryDirectory() as tmp:
                shell = Path(tmp, "bash")
                shell.write_text(
                    f'#!/bin/sh\nexec {shlex.join([sys.executable, str(Path(__file__).resolve())])} "$@"\n'
                )
                shell.chmod(0o700)
                path = str(Path(tmp, "shell.sock"))
                env = dict(
                    os.environ,
                    PATH=tmp,
                    SHELL_SOCKET=path,
                    UNDERKILL_HOME=str(self.logs_dir.resolve()),
                )
                env.pop("TRIAL_LIMIT", None)
                if self.model_name:
                    env["UNDERKILL_MODEL"] = self.model_name
                if self.options.trial_limit:
                    env["TRIAL_LIMIT"] = str(self.options.trial_limit)
                release = ROOT / "target/release"
                log = self.logs_dir.resolve() / "usage.jsonl"
                binary = release / "underkill"
                url = env.get("UNDERKILL_URL") or "https://openrouter.ai/api/v1"
                if url.rstrip("/") == "https://openrouter.ai/api/v1":
                    env.pop("UNDERKILL_URL", None)
                    env["METER_PATH"] = str(log)
                    binary = release / "examples/measure"
                elif "TRIAL_LIMIT" in env:
                    raise ValueError("TRIAL_LIMIT requires OpenRouter")
                async with (
                    await asyncio.start_unix_server(
                        lambda r, w: commands.create_task(execute(r, w)),
                        path,
                        limit=2**20,
                    ),
                    asyncio.TaskGroup() as commands,
                ):
                    process = await asyncio.create_subprocess_exec(
                        binary,
                        "--quiet",
                        "-s",
                        "session",
                        "--",
                        instruction,
                        cwd=tmp,
                        env=env,
                        stdout=asyncio.subprocess.PIPE,
                        stderr=asyncio.subprocess.STDOUT,
                    )
                    try:
                        output, _ = await process.communicate()
                    finally:
                        if process.returncode is None:
                            process.kill()
                            await process.wait()
                        export(self, context)
                    (self.logs_dir / "answer.txt").write_bytes(output)
                    if (
                        process.returncode
                        and output.strip() == b"Error: trial cost limit"
                    ):
                        context.metadata = {"stop": "trial_limit"}
                    elif process.returncode:
                        raise NonZeroAgentExitCodeError(
                            f"Underkill exited with {process.returncode}"
                        )
