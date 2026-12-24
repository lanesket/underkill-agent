"""Generate a SWE-bench candidate, regrade it in a fresh container, or test a patch."""

import json
import os
import shutil
from pathlib import Path

from adapter import Underkill
from atif import export
from harbor.agents.nop import NopAgent

TASK = """Fix the issue below in /testbed. Work offline, use the testbed conda
environment (/opt/miniconda3/envs/testbed/bin/python) and run relevant tests.
Leave the fix in the working tree without committing.

"""

# A private index includes new files without staging anything in the checkout.
DIFF = """set -e
cd /testbed
export GIT_INDEX_FILE=$(mktemp -d)/index
git read-tree {base}
git add -A
git diff --binary --cached {base} > /tmp/candidate.patch
"""


async def apply(environment, patch, logs):
    shutil.copyfile(patch, logs / "candidate.patch")
    if patch.stat().st_size:
        await environment.upload_file(patch, "/tmp/candidate.patch")
        result = await environment.exec("cd /testbed && git apply /tmp/candidate.patch")
        if result.return_code:
            raise RuntimeError("Could not apply candidate.patch")


class Replay(NopAgent):
    @staticmethod
    def name():
        return "underkill-patch-replay"

    async def run(self, instruction, environment, context):
        await apply(environment, Path(os.environ["PATCH"]), self.logs_dir)


class Verified(Underkill):
    async def run(self, instruction, environment, context):
        if source := os.getenv("REGRADE_TRIAL"):
            original = Path(source)
            trial = json.loads((original / "result.json").read_bytes())
            logs = original / "agent"
            trace = json.loads((logs / "trajectory.json").read_bytes())
            if (
                trace["agent"]["model_name"] != self.model_name
                or trace["steps"][1]["message"][0]["text"] != TASK + instruction
                or trial["exception_info"] is not None
            ):
                raise ValueError(
                    "Regrading requires a completed agent run on the same task and model"
                )
            await apply(environment, logs / "candidate.patch", self.logs_dir)
            for name in (
                "usage.jsonl",
                "answer.txt",
                "shell.jsonl",
                "session/log.jsonl",
            ):
                dest = self.logs_dir / name
                dest.parent.mkdir(exist_ok=True)
                if (logs / name).is_file():
                    shutil.copyfile(logs / name, dest)
            context.metadata = {
                "regraded_from": trial["id"],
                "cost_source": "original attempt",
                "original_execution": trial["agent_execution"],
                "original_report": (original / "verifier/report.json").exists(),
            }
            export(self, context)
            return

        head = await environment.exec("cd /testbed && git rev-parse HEAD")
        if head.return_code:
            raise RuntimeError("Missing /testbed checkout")
        base = head.stdout.strip()
        try:
            await super().run(TASK + instruction, environment, context)
        finally:
            result = await environment.exec(DIFF.format(base=base), timeout_sec=60)
            if result.return_code == 0:
                await environment.download_file(
                    "/tmp/candidate.patch", self.logs_dir / "candidate.patch"
                )
        if result.return_code:
            raise RuntimeError("Could not save candidate.patch")
