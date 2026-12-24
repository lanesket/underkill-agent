"""Summarize complete, metered Harbor jobs without exporting conversations."""

import argparse
import json
from datetime import datetime
from math import isclose, isfinite
from pathlib import Path


def read(path):
    return json.loads(path.read_bytes())


def trial(path, model=None):
    result = read(path / "result.json")
    issue = result["task_name"].split("/")[-1]
    if result["exception_info"]:
        raise ValueError(f"{issue} has an agent or environment error")
    if model and result["config"]["agent"]["model_name"] != model:
        raise ValueError(f"{issue} belongs to another model")
    report = read(path / "verifier/report.json")[issue]
    passed = report["resolved"]
    reward = int((path / "verifier/reward.txt").read_text())
    if not reward == result["verifier_result"]["rewards"]["reward"] == passed:
        raise ValueError(f"{issue} has conflicting verdicts")
    if not report.get("tests_status") or not report["patch_successfully_applied"]:
        raise ValueError(f"{issue} is missing test results")
    agent = result["agent_result"]
    meta = agent.get("metadata") or {}
    run = meta.get("original_execution", result["agent_execution"])
    elapsed = datetime.fromisoformat(run["finished_at"]) - datetime.fromisoformat(
        run["started_at"]
    )
    logs = path / "agent"
    receipts = [
        json.loads(row) for row in (logs / "usage.jsonl").read_text().splitlines()
    ]
    cost = sum(r["usd"] for r in receipts)
    ids = [r["id"] for r in receipts if r.get("id")]
    if not (
        receipts
        and len(ids) in (0, len(receipts))
        and len(ids) == len(set(ids))
        and all(isfinite(r["usd"]) and r["usd"] >= 0 for r in receipts)
        and isclose(cost, agent["cost_usd"], abs_tol=1e-8)
    ):
        raise ValueError(f"{issue} has missing, duplicated or inconsistent receipts")
    shell = logs / "shell.jsonl"
    row = {
        "passed": passed,
        "cost_usd": round(cost, 10),
        "requests": len(receipts),
        "bash": len(shell.read_bytes().splitlines()) if shell.exists() else 0,
        "seconds": round(elapsed.total_seconds(), 2),
    }
    for key, field in (("input", "input"), ("cached", "cache"), ("output", "output")):
        row[key] = sum(r[key] for r in receipts)
        if row[key] != agent[f"n_{field}_tokens"]:
            raise ValueError(f"{issue} has inconsistent {key} tokens")
    for key, group in (("target", "FAIL_TO_PASS"), ("existing", "PASS_TO_PASS")):
        tests = report["tests_status"][group]
        row[key] = {"passed": len(tests["success"]), "failed": len(tests["failure"])}
    target = row["target"]
    if passed != (
        target["passed"] > 0 and not (target["failed"] or row["existing"]["failed"])
    ):
        raise ValueError(f"{issue} has conflicting test counts")
    if "stop" in meta:
        row["stop"] = meta["stop"]
    if "regraded_from" in meta:
        row["regraded"] = True
    options = result["config"]["agent"].get("kwargs") or {}
    if limit := options.get("trial_limit"):
        row["trial_limit_usd"] = float(limit)
    (effort,) = {r.get("reasoning_effort") for r in receipts}
    if effort:
        row["reasoning_effort"] = effort
    return issue, row


def job(folder, default_effort=None):
    config = read(folder / "config.json")
    (agent,) = config["agents"]
    (dataset,) = config["datasets"]
    summary = read(folder / "result.json")
    paths = sorted(folder.glob("*/result.json"))
    trials = dict(trial(p.parent, agent["model_name"]) for p in paths)
    if not (
        summary["finished_at"]
        and len(paths) == len(trials) == summary["n_total_trials"]
    ):
        raise ValueError(f"{folder} is incomplete or contains repeated issues")
    (effort,) = {row.pop("reasoning_effort", None) for row in trials.values()}
    return {
        "model": agent["model_name"],
        "reasoning_effort": effort or default_effort,
        "effort_source": "request" if effort else "openrouter_default",
        "dataset": dataset["name"],
        "revision": dataset["ref"],
        "trials": trials,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("jobs", nargs="+", type=Path)
    parser.add_argument(
        "--default-effort", help="OpenRouter default at the time of the run"
    )
    args = parser.parse_args()
    print(json.dumps([job(p, args.default_effort) for p in args.jobs], indent=2))
