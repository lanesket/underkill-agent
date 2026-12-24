# Using Underkill

[Connect a model](../README.md#quick-start), then run `underkill --ask` in your working directory. Pass a task as an argument for a single turn.

```sh
underkill --ask -s expenses "Group expenses.csv by month and check the totals"
underkill --ask -s expenses "Which month changed the most?"
```

## In the terminal

| Command | Action |
| --- | --- |
| `/model` or `/model ID` | Show the current model or switch for subsequent turns. |
| `/status` | Show the session, model and estimated context usage. |
| `/resume` or `/resume NAME` | List sessions for this directory or reopen one. |
| `/help` or `/exit` | Show the controls or leave. |

**Tab** completes commands, model IDs and session names. **Ctrl+C** interrupts the current turn. Check the working tree after an interruption. Changes already made by Bash persist.

- `--ask` shows each command and waits for approval. A single command can run a whole script. The default is to run commands automatically.
- `-v` prints commands in full. `--quiet` hides tool previews and prints the final answer. Neither flag limits what a command can do.
- `-s NAME` opens or creates a named session. `-c` continues the latest session here. The terminal previews recent messages on resume.

## What persists

Underkill stores a journal and command output under `~/.underkill/sessions/NAME/`. Set `UNDERKILL_HOME` to change the sessions directory. A session belongs to its original working directory. Keep the files private.

Opening a session reads the current directory’s `AGENTS.md` into the system prompt. The model can also read relevant `~/.underkill/skills/*.md` files through Bash. Review project instructions before working in an unfamiliar checkout.

## Model settings

`UNDERKILL_URL` is the API base, including any version prefix. Underkill appends `/chat/completions`. If set, `UNDERKILL_API_KEY` takes precedence over `OPENROUTER_API_KEY` and goes to the configured endpoint.

Underkill reads context limits from `/models` and caches them for a day. Set `UNDERKILL_WINDOW` in tokens for the starting model if its limit is missing. Without a known limit, `/status` shows an estimated token count. Switching with `/model ID` requires a known window large enough for the current conversation.

On OpenRouter, `UNDERKILL_EFFORT` sets the reasoning effort for models that support it. Leave it unset to use the provider’s default.
