---
status: accepted
date: 2026-12-04
---

# Grok and Gemini run on one ACP session

Ferrite ran two agent CLIs, Claude Code and Codex, each through its own
protocol. Grok (`grok`) and Antigravity CLI (`agy`), which serves the
Gemini Provider, both speak the Agent Client Protocol (ACP): JSON-RPC 2.0,
one message per line, over the CLI's stdin and stdout. Ferrite runs both
through one `AcpSession` (`crates/ferrite-engine/src/providers/acp/`). What
differs between the two CLIs is one row in a table.

## Why Gemini runs on Antigravity CLI

The Gemini Provider first ran Gemini CLI (`gemini --acp`). On 2026-06-18
Google moved Gemini CLI's users to Antigravity CLI, and Gemini CLI stopped
serving personal Google accounts: its sign-in now fails with "This client
is no longer supported … migrate to the Antigravity suite". So the Gemini
Provider runs `agy acp`. The Provider keeps the name Gemini, because the
models are Gemini's. Its CLI is named Antigravity wherever a CLI is meant:
`agy` is the program, and installer, sign-in and error messages say
Antigravity.

## One process per Session

A Session is one long-lived process: `grok agent stdio` or `agy acp`. A
turn is one `session/prompt` on the same stdin, so the CLI keeps its
context, tools and MCP servers between turns.

1. `AcpSession::spawn` runs `<cli> --version`, then starts the CLI.
2. The handshake sends `initialize`, then `session/new`, or `session/load`
   with the Thread's session id to resume. It waits up to 60 s for each,
   because a cold `session/new` starts the CLI's MCP servers first.
3. For agy, the handshake then sets the model, effort and mode on the new
   session (see below), waiting for each answer.
4. Each prompt is `session/prompt`. Its response ends the turn.
5. `session/cancel` interrupts a turn. Dropping the Session stops the
   CLI's whole process tree.

One reader thread turns each line the CLI writes into `SessionEvent`s
(`acp/update.rs`). A `session/request_permission` from the CLI becomes a
Decision. Its answer is sent back with the request's own JSON-RPC id, as
sent: agy 1.5.23 numbers its requests with strings (`"1"`).

`session/load` replays the whole conversation as `session/update`
notifications before it answers. The Thread already holds that
conversation, so the reader drops every update until the load's own
response arrives.

## The dialect table

`acp::Dialect` holds what differs between the CLIs. `grok::DIALECT` and
`antigravity::DIALECT` are its rows. `acp/mod.rs` has no
`if provider == …`.

| Field | Grok 1.0.100 | Antigravity CLI 1.5.23 |
| --- | --- | --- |
| `args` | `--no-auto-update [--permission-mode M] [--add-dir D]… agent [--model] [--effort] [--always-approve] --no-leader stdio` | `acp [--add-dir D]… [--dangerously-skip-permissions]` |
| `permission_modes` | `default`, `acceptEdits`, `plan`, `dontAsk`, `auto`, `bypassPermissions` | `default`, `accept-edits`, `auto`, `plan`, `dangerously-skip-permissions` |
| `set_mode` | no: `session/set_mode` answers `unknown mode id` | yes: `session/set_mode` |
| `effort_config` | `reasoning_effort` via `session/set_config_option` | `thought_level` via `session/set_config_option` |
| `instructions` | `session/new` `_meta.rules` | `session/new` `_meta.antigravity.systemPrompt.append` |
| `model_rows` | each row, its efforts from `_meta.reasoningEfforts` | one row per family (below) |
| `list_models` | `grok models` | `agy models` |
| `tunes_session` | no: flags set them | yes: calls on the new session set them |

The per-CLI files also hold each CLI's one-shot title form: `grok -p`, and
`agy -p … --model gemini-4-carbon --effort low --output-format text`.

### Models and effort

agy lists one model id per thinking level: `gemini-4-neon-low` …
`gemini-4-neon-xhigh`, each named like `Gemini 4 Neon (XHigh)`. Ferrite
shows one model per family, `gemini-4-neon`, with the levels as its
effort ladder (`antigravity::families`). A family's first listed row is
its default level. A model id with no level suffix, such as
`gemini-pro-orchestrator`, takes no effort. On 1.5.23 that gives:

| Family | Effort ladder | Default |
| --- | --- | --- |
| Gemini 4 Neon | low, medium, high, xhigh | high |
| Gemini 4 Carbon | low, medium, high | medium |
| Gemini 4 Hydrogen | low, medium, high, xhigh | high |
| Orchestrator (Neon, Carbon, Argon) | none | none |
| Claude Opus 5.5, Claude Sonnet 5.5 | low, medium, high | low |

The models docs say Neon starts new conversations at medium. A new 1.5.23
session reports `gemini-4-neon-high` as current, so Ferrite's default is
`high`. The list comes from `session/new`'s `availableModels`, or from
`agy models` without a session. The rows in `ferrite_core::models` are
only a fallback for before the first list.

`agy acp` takes no model, effort or mode flag. The handshake sets them on
the new session, and a running session changes them the same way, so no
change restarts the CLI:

- **Model.** `session/set_model` with the family id. agy keeps the
  current thinking level when the new family offers it.
- **Effort.** `session/set_config_option` with `configId: thought_level`.
  agy refuses a level the model does not offer (`Thinking level "xhigh"
  is not offered for model "Gemini 4 Carbon"`). At start, the handshake
  sends no level the chosen model's ladder lacks.
- **Mode.** `session/set_mode` with an id from `session/new`'s
  `modes.availableModes`.

The session's current model is `configOptions`'s `model` row, a family
id, ahead of `models.currentModelId`, which is a level id.

### Modes

agy's ACP modes map onto Ferrite's runtime modes:

| agy mode | Runtime mode |
| --- | --- |
| `default` | approval required |
| `plan` | approval required |
| `accept-edits` | auto-accept edits |
| `auto` | auto |
| `--dangerously-skip-permissions` | full access |

Full access is a start flag, not an ACP mode. Ferrite stores it as
`dangerously-skip-permissions`. A session started with it keeps it, and a
session started without it cannot gain it, so either change is refused
with `ControlRefused` before anything is sent. A capped agy Session with no
mode of its own starts at the cap's own mode, so a full-access cap starts
it with the flag; a mode of its own is held under the cap
(`RuntimeMode::hold_gemini`). Under a cap, a launch may not pass
`--dangerously-skip-permissions`, `--add-dir`, `--agent`, another app
data or settings directory, or `--ide-mcp-port`.

A mode change is announced (`PermissionMode`) only after the CLI accepts
it. A refusal becomes `ControlRefused`, so the Composer never shows a mode
the CLI did not take.

## What the thread draws

The transcript draws a tool by Claude's names and input keys
(`ferrite_core::transcript::tools::policy`). ACP names a tool call only by
its `kind`, a free-text `title`, its `locations` and its `content`. agy
also sends `rawInput` in its own keys (`Path`, `CommandLine`) and the
tool's own `name` (`read_file`, `run_command`, `edit_file`). So
`update::tool_identity` names each call from its kind. Keys in `rawInput`
win over the keys it derives.

| ACP `kind` | Tool name | Input keys, from |
| --- | --- | --- |
| `execute` | `Bash` | `command` from `rawInput`, else the title, which is the command line in both CLIs |
| `read` | `Read` | `file_path` from the first location |
| `edit` with a diff that has old text | `Edit` | `file_path`, `old_string`, `new_string` from the diff |
| `edit` with a diff that has no old text | `Write` | `file_path`, `content` from the diff |
| `edit` with no diff | `Edit` | `file_path` from the first location |
| `search` | `Grep` | `pattern` from `rawInput` or the title, and `path` |
| `fetch` | `WebFetch` | `url` from `rawInput` or the title |
| other | Grok's `toolName` or agy's `name`, else the title | `description` from the title |

agy's `tool_call` for an edit carries no diff. Its permission request and
its completed update do, so the approval card and the result show the
diff.

A command's result is `rawOutput.stdout` and `exitCode` from Grok, and
`rawOutput.output` and `exit_code` from agy.

The full mapping from the wire to the screen:

| ACP message | `SessionEvent` | What the thread draws |
| --- | --- | --- |
| `session/new` or `session/load` result | `Init`, `Handshake`, `Models`, `PermissionMode` | model chip, model picker, mode menu |
| `agent_message_chunk` | `TextDelta` | the reply |
| `agent_thought_chunk` | `ThinkingDelta` | the thinking block |
| `tool_call` | `ToolStarted` | a tool row, named as above |
| `tool_call_update`, `completed` or `failed` | `ToolCompleted` | the row's result: `Command` output for `execute`, `FileEdits` for a diff, else the text |
| a `diff` content block | `FileChanges` and `ToolResult::FileEdits` | the inline diff |
| `plan` | `Progress::Plan` | the plan card |
| `usage_update` `{used, size}` | `ContextUsage` | the context ring |
| `current_mode_update` | `PermissionMode` | the mode menu |
| `available_commands_update` | `Commands` | the slash-command menu |
| `session/request_permission` | `DecisionRequested` | an approval card |
| `session/prompt` result `stopReason` | `TurnEnded` | `end_turn`, `max_tokens` and `max_turn_requests` complete; `cancelled` interrupts; anything else, or a JSON-RPC error, fails the turn with its message |
| Grok's `_x.ai/session/prompt_complete` | `TurnEnded` | as above |

agy also sends `session_info_update` with a title and
`config_option_update` after each setting. Ferrite draws neither.

A diff block carries the whole file before and after.
`ferrite_core::file_change::text_change_hunks` turns it into hunks with
three lines of context. The Changes panel reads git, not events, so it
works for both CLIs unchanged.

## Signing in

Neither CLI is ever given an API key. Each signs in with its own account
login, on the machine that runs it (ADR 0051).

- **Grok.** `grok login --device-code` prints an address and a code. The
  sign-in sheet shows both and waits for the CLI to end. `grok models`
  says `You are not authenticated.` when signed out. Its `session/new`
  then fails with `Authentication required`.
- **Antigravity.** `agy acp --login` prints a Google address, then asks
  for "the authorization code, or the full URL of the page you land on".
  Google's page sends the browser to `antigravity.google/oauth-callback`,
  not to localhost, so the code reaches the operator on any computer.
  The sheet shows the address and pastes the code back, as it does for
  Claude, so a remote machine signs in from the sheet. agy has no status
  command. `agy models` lists models when signed in and, signed out,
  writes `Error: Please sign in to view available models.` to stderr and
  exits 1. Signed out, `session/new` fails with `-32000 Authentication
  required`. Both read as signed out (`ferrite_core::sign_in::signed_out`).

## Updating

agy is on no package registry and updates itself in the background
(`~/.gemini/antigravity-cli/updater/`). Ferrite's update check reports the
copy it finds and offers no upgrade for it.

## Gaps

- **Grok turns are not verified live.** The account's Grok usage is used
  up. The handshake, the signed-out errors, `grok models` and
  `grok login --device-code` output are from the real 1.0.100. The turn
  mapping is from ACP and Grok's field names, run against stubs.
- **The agy sign-in is not run to the end.** The login prompt is from a
  real `agy acp --login`, stopped before a code. Signing the account out
  to finish one was not done.
- **No plan card from agy seen.** The captured turn sent no `plan`
  update.
- **No rate limits or cost.** Neither CLI reports them over ACP. agy's
  prompt result has per-turn token totals, which Ferrite does not show.
  `agy usage` shows quota, and Ferrite does not read it.
- **A model change can move the effort.** agy keeps the thinking level
  across a family change only when the new family offers it. Otherwise it
  picks its own, and the Thread's effort choice does not follow.
- **Title turns leave conversations.** Each `agy -p` title turn is saved
  in agy's conversation history.
- **`delete`, `move`, `think` and `switch_mode` tool calls** draw as
  generic rows named by their title.
- **Ferrite's API tools** (pull request and delegation tools) reach
  Claude and Codex through their own tool channels. ACP has no such
  channel short of an MCP server, so ACP CLIs are not told about these
  tools.

## Evidence

`tests/fixtures/agy-turn-1.5.23.jsonl` is a real `agy acp` turn, captured
signed in with `tests/fixtures/capture_acp.py`: it thinks, reads a file,
runs `ls -1` and edits the file, the last two asked for and allowed.
`replay_acp.py` replays it through a Session in
`acp::tests::an_agy_turn_draws_its_thinking_tools_permissions_and_edit`.
The model, effort, mode, instructions and system prompt calls were run
live against 1.5.23.

## References

- Agent Client Protocol: <https://agentclientprotocol.com/protocol/overview>,
  tool calls at <https://agentclientprotocol.com/protocol/tool-calls>,
  session setup and `session/load` at
  <https://agentclientprotocol.com/protocol/session-setup>, the prompt
  turn at <https://agentclientprotocol.com/protocol/prompt-turn>, and
  modes at <https://agentclientprotocol.com/protocol/session-modes>.
- Gemini CLI's move to Antigravity CLI:
  <https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity-cli/>.
- Antigravity CLI: the reference at
  <https://antigravity.google/docs/cli/reference/>, ACP at
  <https://antigravity.google/docs/ide/extensions/acp/>, models at
  <https://antigravity.google/docs/models/>, effort at
  <https://antigravity.google/docs/cli/commands/effort/>, modes at
  <https://antigravity.google/docs/cli/modes/>, and install and sign-in at
  <https://antigravity.google/docs/install/>. `agy --help` and
  `agy acp --help` on 1.5.23.
- Grok: `grok --help` and `grok agent --help` on 1.0.100. xAI publishes
  no Grok CLI page (`docs.x.ai/docs/grok-cli` answers 404).
