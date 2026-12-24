"""Export the session journal and OpenRouter receipts as a Harbor trajectory."""

import json

from harbor.models.trajectories import Trajectory


def records(path):
    if path.exists():
        with path.open("rb") as stream:
            for line in stream:
                if line.endswith(b"\n"):
                    yield json.loads(line)


def messages(journal):
    for event in records(journal):
        if "start" in event:
            # Compaction adds a call and its result. A shortened retry only
            # replaces existing messages and contributes no new action.
            start = event["start"]
            if len(start) == 4 and start[-1].get("content", "").endswith(
                "Continue the task using your compact summary."
            ):
                yield from start[-2:]
        elif "message" in event or "role" in event:
            yield event.get("message", event)


def export(agent, context):
    logs = agent.logs_dir
    steps = []
    replies = []
    for msg in messages(logs / "session/log.jsonl"):
        role = msg["role"]
        text = msg.get("content") or ""
        if role == "tool":
            result = {"source_call_id": msg["tool_call_id"], "content": text}
            steps[-1]["observation"] = {"results": [result]}
            continue
        step = {"step_id": len(steps) + 1, "source": role, "message": text}
        steps.append(step)
        if role == "assistant":
            step["source"] = "agent"
            replies.append(step)
            for call in msg.get("tool_calls") or []:
                fn = call["function"]
                try:
                    args = json.loads(fn["arguments"])
                except (TypeError, ValueError):
                    args = fn["arguments"]
                if not isinstance(args, dict):
                    args = {"raw": args}
                step["tool_calls"] = [
                    {
                        "tool_call_id": call["id"],
                        "function_name": fn["name"],
                        "arguments": args,
                    }
                ]

    usage = list(records(logs / "usage.jsonl"))
    if usage:
        context.cost_usd = sum(r["usd"] for r in usage)
        context.n_input_tokens = sum(r["input"] for r in usage)
        context.n_output_tokens = sum(r["output"] for r in usage)
        context.n_cache_tokens = sum(r["cached"] for r in usage)
    if not steps:
        return
    # Rejected batches and interrupted turns can produce extra receipts.
    # Preserve totals without assigning those requests to the wrong steps.
    if len(usage) == len(replies):
        for step, row in zip(replies, usage):
            step["metrics"] = {
                "prompt_tokens": row["input"],
                "completion_tokens": row["output"],
                "cached_tokens": row["cached"],
                "cost_usd": row["usd"],
            }
    trace = Trajectory(
        session_id=logs.parent.name,
        agent={
            "name": agent.name(),
            "version": agent.version(),
            "model_name": agent.model_name,
        },
        steps=steps,
        final_metrics={
            "total_steps": len(steps),
            "total_prompt_tokens": context.n_input_tokens,
            "total_completion_tokens": context.n_output_tokens,
            "total_cached_tokens": context.n_cache_tokens,
            "total_cost_usd": context.cost_usd,
        },
    )
    (logs / "trajectory.json").write_text(trace.model_dump_json(exclude_none=True))
