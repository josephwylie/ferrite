---
status: accepted
date: 2026-12-04
---

# Grok and Gemini run on one ACP session

Ferrite ran two agent CLIs, Claude Code and Codex, each through its own
protocol. Grok (`grok`) and Gemini CLI (`gemini`) both speak the Agent
Client Protocol (ACP): JSON-RPC 2.0, one message per line, over the CLI's
stdin and stdout. Ferrite now runs both through one `AcpSession`
(`crates/ferrite-engine/src/providers/acp/`). What differs between the two
CLIs is one row in a table.

## One process per Session

A Session is one long-lived process: `grok agent stdio` or `gemini --acp`.
A turn is one `session/prompt` on the same stdin, so the CLI keeps its
context, tools and MCP servers between turns.

1. `AcpSession::spawn` runs `<cli> --version`, then starts the CLI.
2. The handshake sends `initialize`, then `session/new`, or `session/load`
   with the Thread's session id to resume. It waits up to 60 s for each,
   because a cold `session/new` starts the CLI's MCP servers first.
3. Each prompt is `session/prompt`. Its response ends the turn.
4. `session/cancel` interrupts a turn. Dropping the Session stops the
   CLI's whole process tree.

One reader thread turns each line the CLI writes into `SessionEvent`s
(`acp/update.rs`). A `session/request_permission` from the CLI becomes a
Decision. Its answer is sent back with the request's own JSON-RPC id.

`session/load` replays the whole conversation as `session/update`
notifications before it answers. The Thread already holds that
conversation, so the reader drops every update until the load's own
response arrives.

## The dialect table

`acp::Dialect` holds what differs between the CLIs. `grok::DIALECT` and
`gemini::DIALECT` are its rows. `acp/mod.rs` has no `if provider == …`.

| Field | Grok 1.0.100 | Gemini CLI 0.72.0 |
| --- | --- | --- |
| `args` | `--no-auto-update [--permission-mode M] [--add-dir D]… agent [--model] [--effort] [--always-approve] --no-leader stdio` | `--acp [-m MODEL] [--approval-mode M] [--include-directories D]…` |
| `permission_modes` | `default`, `acceptEdits`, `plan`, `dontAsk`, `auto`, `bypassPermissions` | `default`, `autoEdit`, `yolo`, `plan` |
| `set_mode` | no: `session/set_mode` answers `unknown mode id` | yes: `session/set_mode` |
| `effort_config` | `reasoning_effort` via `session/set_config_option` | none |
| `instructions` | `session/new` `_meta.rules` | a text block ahead of the first prompt |
| `list_models` | `grok models` | `gemini models -o json` |

The per-CLI files also hold each CLI's one-shot title form (`grok -p`,
`gemini -p … -o text`) and, for Gemini, the sign-in check.

A Gemini mode change is announced (`PermissionMode`) only after Gemini
accepts it. A refusal becomes `ControlRefused`, so the Composer never
shows a mode the CLI did not take. Ferrite stores Gemini's mode by its ACP
id (`autoEdit`). Only the start flag spells it `auto_edit`.

Gemini's approval modes map onto Ferrite's runtime modes as `default` and
`plan` to approval required, `autoEdit` to auto-accept edits, and `yolo`
to full access. Gemini has nothing between `autoEdit` and `yolo`, so a cap
of `Auto` holds Gemini at `autoEdit` (`RuntimeMode::hold_gemini`).

## What the thread draws

The transcript draws a tool by Claude's names and input keys
(`ferrite_core::transcript::tools::policy`). ACP names a tool call only by
its `kind`, a free-text `title`, its `locations` and its `content`. Only
some agents send `rawInput`, and Gemini 0.72.0 never does. So
`update::tool_identity` names each call from what ACP does send. Keys in
`rawInput` win over the keys it derives.

| ACP `kind` | Tool name | Input keys, from |
| --- | --- | --- |
| `execute` | `Bash` | `command` from the title, which is the command line in both CLIs |
| `read` | `Read` | `file_path` from the first location |
| `edit` with a diff that has old text | `Edit` | `file_path`, `old_string`, `new_string` from the diff |
| `edit` with a diff that has no old text | `Write` | `file_path`, `content` from the diff |
| `search` | `Grep` | `pattern` from `rawInput` or the title, and `path` |
| `fetch` | `WebFetch` | `url` from `rawInput` or the title |
| other, Gemini MCP (`_meta.gemini-cli.mcp`) | `mcp__<server>__<tool>` | `description` from the title |
| other | `toolName`, else the title | `description` from the title |

A permission request names its tool call the same way. The Decision card
shows the command or the diff, as it does for Claude.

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
- **Gemini CLI.** 0.72.0 has no login or status command. **Log in with
  Google** writes `security.auth.selectedType: oauth-personal` to
  `~/.gemini/settings.json` and a refresh token to
  `~/.gemini/oauth_creds.json`. `gemini::signed_in` reads those two files.
  Signed out, `session/new` fails with `Gemini API key is missing or not
  configured.`, because 0.72.0 falls back to an API key when no sign-in
  is chosen. That text reads as signed out
  (`ferrite_core::sign_in::signed_out`).

Ferrite offers the sign-in sheet only for another machine. Gemini cannot
sign in there:

- Its Google sign-in, through ACP `authenticate` or the terminal UI, opens
  a browser on that machine and waits for a callback to
  `127.0.0.1:<port>` there. A browser on this computer cannot reach it.
  Over ACP it never prints the address. It only opens it.
- Its code-pasting sign-in (`NO_BROWSER=true`) runs only in an
  interactive terminal. Headless, it refuses with `Manual authorization is
  required but the current session is non-interactive`.

So a Gemini sign-in started from the sheet answers at once: run `gemini`
on that machine and choose **Log in with Google**.

## Gaps

- **Grok turns are not verified live.** The account's Grok usage is used
  up. The handshake, the signed-out errors, `grok models` and
  `grok login --device-code` output are from the real 1.0.100. The turn
  mapping is from ACP and Grok's field names, run against stubs.
- **The Gemini turn fixture is built from source.**
  `tests/fixtures/gemini-turn-0.72.0.from-source.jsonl` follows the 0.72.0
  bundle's own code for each message. No Gemini account was signed in to
  capture one. `tests/fixtures/capture_acp.py` records a real turn when
  one is, and `replay_acp.py` replays it through a Session.
- **No plan card from Gemini.** 0.72.0 never sends ACP `plan` updates.
  Its `write_todos` tool reaches ACP as a `kind: other` call that carries
  neither the tool's name nor its todos.
- **No reasoning effort for Gemini.** Neither the CLI nor ACP takes one.
  Settings hides the effort row for a model with no effort ladder.
- **No rate limits or cost.** Neither CLI reports them over ACP. Gemini's
  prompt result has per-turn token totals, which Ferrite does not show.
  They count each model call's input again, so they are not a context
  size.
- **`delete`, `move`, `think` and `switch_mode` tool calls** draw as
  generic rows named by their title.
- **Ferrite's API tools** (pull request and delegation tools) reach
  Claude and Codex through their own tool channels. ACP has no such
  channel short of an MCP server, so ACP CLIs are not told about these
  tools.
- **Gemini in an untrusted folder** starts in `default` whatever mode
  Ferrite asks for, and refuses `session/set_mode` to a broader one.
  Ferrite does not pass `--skip-trust`, because trusting the folder also
  runs its hooks and agents.
- **Gemini CLI may stop changing.** Its docs say Antigravity CLI replaced
  it on 2026-06-18. 0.72.0 still installs, runs and signs in.
- **No Gemini model is called Neon.** The 0.72.0 bundle and the 0.73
  nightly name no `neon` model. The model list comes from Gemini itself:
  `session/new`'s `availableModels`, `gemini models -o json`, then the
  fallback rows in `ferrite_core::models`.

## References

- Agent Client Protocol: <https://agentclientprotocol.com/protocol/overview>,
  tool calls at <https://agentclientprotocol.com/protocol/tool-calls>,
  session setup and `session/load` at
  <https://agentclientprotocol.com/protocol/session-setup>, the prompt
  turn at <https://agentclientprotocol.com/protocol/prompt-turn>, and
  modes at <https://agentclientprotocol.com/protocol/session-modes>.
- Gemini CLI: <https://geminicli.com/docs/>, and authentication at
  <https://geminicli.com/docs/get-started/authentication/>.
  `gemini --help` 0.72.0, and the bundle's ACP agent in
  `@google/gemini-cli/bundle/gemini-*.js`.
- Grok: `grok --help` and `grok agent --help` on 1.0.100. xAI publishes
  no Grok CLI page (`docs.x.ai/docs/grok-cli` answers 404).
