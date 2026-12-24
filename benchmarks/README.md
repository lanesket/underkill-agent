# Run SWE-bench Verified Mini

Run these commands from a checkout of Underkill. You’ll need [just](https://github.com/casey/just), [uv](https://docs.astral.sh/uv/), [Docker](https://www.docker.com/) with Linux x86-64 support and the [build dependencies](../README.md#quick-start).

```sh
uv tool install --python 3.13 harbor==0.25.0
```

## Compare models

Configure your [model endpoint](../README.md#quick-start) first. These examples use OpenRouter and **make paid requests**. Each run starts in a fresh container.

```sh
just eval openai/gpt-6.2-sol 5631
just eval anthropic/claude-opus-5.6 5631
harbor view target/jobs --host 127.0.0.1
```

Here `5631` selects [pytest #5631](https://hub.harborframework.com/orgs/swe-bench/tasks/pytest-dev__pytest-5631/2). Substitute a PR number or full task ID from [mini.txt](mini.txt). Use `all` for the full set of 50. The images require tens of gigabytes of storage.

To test a change to the agent, hold the model and task fixed. Edit the [loop](../src/agent.rs) between runs. The recipe rebuilds Underkill before running the task.

### Cost and reasoning effort

[measure.rs](../examples/measure.rs) records OpenRouter usage for each reply. For requests billed through a provider key, it adds the upstream charge to the OpenRouter fee. Other endpoints use the regular CLI without cost tracking or a dollar limit.

There is **no default dollar limit**. Set `TRIAL_LIMIT` to stop sending requests after a task reaches that amount in US dollars. The last response can take the total over the limit. A connection failure can leave a charge without a receipt.

Underkill normally leaves reasoning effort to the provider. To set it explicitly on OpenRouter, choose a level your model supports.

```sh
UNDERKILL_EFFORT=medium just eval openai/gpt-6.2-sol 5631
```

## Inspect a run

Each job under `target/jobs` has a config, a lock file and a result. Each trial records the following files.

| File | Contents |
| --- | --- |
| `agent/trajectory.json` | Model actions and observations in Harbor’s ATIF format |
| `agent/candidate.patch` | Working tree changes before grading |
| `agent/usage.jsonl` | OpenRouter receipts, one per response |
| `verifier/report.json` | Target and regression test outcomes |
| `verifier/reward.txt` | The verifier’s score |

To grade an existing patch without a model or API key, use `just replay 5631 /path/to/candidate.patch` with the matching task number. Harbor still needs network access to fetch the task, image and verifier dependencies.

A zero without a verifier report needs investigation. Keep the original job. A patch replay tests the verifier without paying for another answer. It has no model trajectory or receipts and cannot stand in for a metered run.

Run `python3 benchmarks/report.py target/jobs/JOB_NAME` for a JSON summary of a completed, metered job. Pass several job directories to compare them. The script checks receipts and test results and rejects duplicate issues or agent exceptions. Use `--default-effort medium` only if you verified that provider default at the time of the run. Explicit settings take precedence.

Keep raw jobs private until you have checked the logs for sensitive data. The [published measurements](../docs/evaluation.md) omit conversations and machine paths.
