# SWE-bench Verified Mini

[Results](../README.md#swe-bench-verified-mini) · [Task data](../benchmarks/results.json) · [Run it yourself](../benchmarks/README.md)

I ran each model once on the [50 issues selected by Princeton HAL](https://github.com/princeton-pli/hal-harness/blob/7b231a952828022a43977f21acfd452adda5088c/agent_eval_harness/benchmarks/swebench_verified_mini_task_ids.txt). The set spans 11 Python projects. Django accounts for 22 issues and SymPy for 13. One issue moves the score by two percentage points.

## Setup

- **Tasks** — [SWE-bench Verified revision 2](https://hub.harborframework.com/orgs/swe-bench/datasets/swe-bench-verified/2) filtered to [these IDs](../benchmarks/mini.txt), using Harbor 0.25.0 on December 25–26, 2026. Each attempt started in a fresh Linux x86-64 container on Apple silicon.
- **Models** — `openai/gpt-6.2-sol` and `anthropic/claude-opus-5.6`. The requests omitted reasoning effort. The [OpenRouter catalog](https://openrouter.ai/api/v1/models) listed `medium` for both on December 25. Set `UNDERKILL_EFFORT=medium` to request it explicitly.
- **Limits** — 512 steps, 50 minutes per attempt and 16,384 output tokens per request. A $1 stop applied to the first 44 Sol and 42 Opus attempts. None reached it. The remaining attempts had no dollar limit.
- **Scoring** — Harbor applied the candidate patch and ran the task’s tests. All required fixes and regression checks had to pass. Each issue contributed one verdict per model.

## What the runs cost

| Model | Requests | Bash calls | Cached input tokens | Total input tokens |
| --- | ---: | ---: | ---: | ---: |
| GPT-6.2 Sol | 575 | 525 | 4,964,278 (84.9%) | 5,846,783 |
| Claude Opus 5.6 | 258 | 208 | 2,138,247 (69.2%) | 3,088,333 |

The [meter](../examples/measure.rs) adds the upstream provider charge to OpenRouter’s fee for each response. Cost per fix divides total API spend, including failures, by the number of solved issues. It excludes local compute. The `seconds` field includes model latency and command execution, excluding image downloads and grading.

## Checks and limitations

Both models received the same [prompt and tools](../src/agent.rs) and [task wrapper](../benchmarks/verified.py). I updated response validation, output handling and the terminal during the run. I replayed all 100 conversations offline with the final CLI, using the recorded replies and command results. The messages matched after normalizing temporary paths. No model generated a second patch for a task.

One Bash call timed out on SymPy #16450. Sol recovered and the patch passed. The adapter now also returns a path to the partial output on timeout.

I regraded the first three patches per model after caching missing verifier dependencies. I also ran the reference patch and the unmodified checkout on every task. Two cases need care.

- [Requests #1766](https://hub.harborframework.com/orgs/swe-bench/tasks/psf__requests-1766/2) passed all six target checks for both models. The stock image failed a live HTTPS test even with the reference patch. Rechecks also hit HTTP 429. Both scores include a zero. Both patches passed in a separate check with an updated CA bundle. Those diagnostic runs are excluded.
- [Django #7530](https://github.com/SWE-bench/SWE-bench/issues/502) scored a pass even on the unmodified checkout. I checked the omitted test in the raw logs. It failed on the original code and passed with both patches.

## Comparing harnesses

The [interactive table](https://lanesket.xyz/playground/underkill#compare) matches the same 50 task IDs against the [SWE-bench archive](https://github.com/SWE-bench/experiments/tree/40f164d5b8f1d249bf95a6df8b74b577fd8e519d/evaluation/verified), [Red Hat’s runs](https://github.com/redhat-et/coding_agent_bench/tree/fdcb353e3b5dc7a65167c6262907f12756fb5c8d/benchmarks) and author submissions for [Omega](https://github.com/nik13/20261224_omega-1.9.0_gpt-6.3-astra/blob/3701e6ea0e418d15408e8c1150c528deb08303c8/SUMMARY.json) and [Omega-Apex](https://github.com/nik13/20261225_omega-apex_claude-opus-5-5/blob/d6887f0518d831e36ff74574c8a124d5f971a842/SUMMARY.json). Only runs with outcomes for every task appear. Costs require per-task figures. Differences in models, budgets and evaluators make it impossible to isolate the effect of the harness alone.
