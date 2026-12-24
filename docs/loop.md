# Follow one turn

Start at [`turn`](../src/agent.rs#L52) or explore the [interactive diagram](https://lanesket.xyz/playground/underkill#loop-title). A turn starts with a user message and ends when the model answers, you cancel or an error stops the loop.

The core is the complete [agent.rs](../src/agent.rs) file, including the prompt, tool schemas, imports and blank lines. Run `just size` to count it alongside the HTTP client, model handling, shell, storage and terminal.

## One decision at a time

Suppose you ask Underkill to fix a failing test. The next request contains the system instructions, conversation, task and two tool definitions. The model can reply immediately, run Bash or shorten the active history.

1. [Model::complete](../src/model.rs) sends the history and checks the response. A batch of tool calls gets one retry. Nothing in that batch runs.
2. [Args](../src/agent.rs) describes the two legal argument shapes. Serde rejects extra fields. A malformed command goes back to the model as an error.
3. [Environment](../src/agent.rs#L47) connects the loop to the [terminal](../src/terminal.rs). With `--ask`, you can deny a command. An approved command runs through [shell.rs](../src/shell.rs).
4. The result carries the tool call ID. The next request includes both the call and its result. The model can now inspect the failure, edit the code or answer.

Each Bash call gets a fresh shell. Files persist. A `cd` lasts for one call. The default timeout is 120 seconds. For output over 16,000 bytes, the model gets the beginning, the end and a path to the saved output.

## Can commands run in parallel?

Underkill processes one tool call at a time. Inside a single `bash` call the model can run independent checks concurrently. Both share one approval and timeout.

```bash
cargo fmt --check & fmt=$!
cargo test --locked & tests=$!
status=0
wait "$fmt" || status=$?
wait "$tests" || status=$?
exit "$status"
```

Waiting for each process preserves failures that a bare `wait` would hide. Keep dependent actions in order, such as editing a file and testing the change.

## What counts as a step?

One iteration of the loop. A reply with no tool call ends the turn. On step 512, Underkill disables tools and asks for a final answer. A shell pipeline counts as one call. Network retries can make the request count higher than the step count.

## What does compact keep?

[Session](../src/session.rs) stores an append-only journal and a working history. The model sees estimated context usage in the task and tool results. The estimate uses provider usage when available and roughly three bytes per token for new text.

The model can call `compact` itself. Crossing about 80% of a known window also triggers a request for a summary. Underkill keeps the system instructions and current task, adds the model’s summary and a tool acknowledgment, and appends a checkpoint if the new history is smaller in bytes. A shorter summary can still omit important details.

The [offline tests](../tests/cli.rs) check that a summary survives a restart and that the original messages remain in the journal. A scripted model supplies the summary.

## What happens on failure?

| Event | Next action |
| --- | --- |
| Bash fails, times out or is denied | The error goes back to the model. It can pick a different approach. |
| Two consecutive calls have identical commands and result text | Underkill adds a hint to try something else. |
| A request exceeds the context window | If long tool results can be shortened, Underkill retries once. It saves the shorter history only after a successful response. |
| A transient network error occurs before output starts | The [model client](../src/model.rs#L192) can retry up to three times. |
| A command was logged but its result is missing | On resume, Underkill marks it interrupted. It never automatically replays the command. |

## Change one thing

Try changing the instruction about checking a nearby case in [PROMPT](../src/agent.rs#L11). Use [the same issue and model](../benchmarks/README.md#compare-models) before and after the edit. Compare the test names, Bash calls and cost. Repeat before generalizing. Each attempt starts from a fresh checkout.
