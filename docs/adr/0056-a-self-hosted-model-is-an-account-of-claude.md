---
status: accepted
date: 2026-12-15
---

# A self-hosted model is an account of Claude

The operator runs model servers of their own: llama.cpp and the like, on
this computer or another, answering Anthropic's `/v1/messages` and
`GET /v1/models`, with or without a key. They want Threads, Subagents and
Delegates to run on them, picked like any other model, by them and by
their agents, on every linked computer. Nothing may ever run on the wrong
credential: a served model never on a subscription, a subscription's
model never on a server.

## Decision

An **Endpoint** is a model server the operator hosts, held as an Account
of the Claude Provider (`ferrite_core::endpoint`). Where a subscription
has a token it has a name, an address and a key. The `claude` CLI is its
harness: pointed at the address, it speaks the server's protocol.

A model it serves is written `@<name>/<model>` wherever a model is
written: `@gpu/qwen3-coder`. The Provider stays Claude. Nobody pins an
Endpoint or makes it active. A Thread's model names the Endpoint, and the
model decides the account. One string, so the model, its server and its
credential cannot disagree.

- **The name** is `[a-z0-9][a-z0-9-]{0,31}`, made once from what the
  operator typed (`Qwen4 PC` is `qwen4-pc`) and never renamed. It is the
  record's `AccountId` as it is.
- **The address** is `http(s)://host[:port]`, kept without a trailing `/`
  or `/v1`. Anything else is refused as it is typed.
- **The key** is kept as a subscription's token is (ADR 0055): in the
  credential store under the Endpoint's id, or its private file. A server
  that takes no key is kept with the word `none`, so the CLI never sends
  its own sign-in to the address.
- **What it serves** is the list its `/v1/models` gave when it was added
  or refreshed. Each model is a row of Claude's catalog, named by its raw
  id, with Claude's efforts (low, medium, high, xhigh, max).
- **Its context window**, optional, is the operator's. Given none, a
  Session runs with the one its model reports in the answer its start
  asks for (below), under any name a server is known to give it:
  `context_length`, `max_model_len`, `meta.n_ctx`, `max_context_length`.
  No name is portable, so a server that gives none leaves the CLI to its
  own guess.

A model starting `@` is never passed on as a plain model. One that names
no model, or names another Provider, is refused in words.

## The one rule

Every start ends in one pure rule (`account::runs_on`): a served model's
Endpoint, else the Thread's pin, else its Provider's active account. A
Thread's next account, its children's, a replacement, a thaw and a
Subagent the Engine runs all go through it.

Then one function decides what the CLI runs on and its `--model`
(`Spawn::backing`):

- **A served model** runs only on its own Endpoint, with the bare id as
  `--model`. On any other account it is refused: "@gpu/x is served by gpu,
  so it runs on that server alone, never on another account."
- **A plain model** runs on the CLI's sign-in or a subscription. On an
  Endpoint it is refused: "gpu is a self-hosted server: pick one of its
  models."
- **An Endpoint this machine does not hold** fails the start by name, as a
  missing subscription does. Nothing falls back.

A Session on an Endpoint starts the CLI with:

- `OUTRANKING` and `CLAUDE_CODE_OAUTH_TOKEN` taken out;
- `ANTHROPIC_BASE_URL`, the address, and `ANTHROPIC_AUTH_TOKEN`, the key;
- `ANTHROPIC_DEFAULT_OPUS_MODEL`, `_SONNET_`, `_HAIKU_` and `_FABLE_` set
  to the bare model, so an alias a Subagent inside it asks for stays on
  the server;
- `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`;
- `CLAUDE_CODE_MAX_CONTEXT_TOKENS`, the operator's context window, else
  the one the model reported as the Session started, when either is
  known.

It starts at the Thread's effort, else the operator's default for Claude,
as any Claude Session does, and with prompt suggestions off: a suggestion
is one more whole-context generation on a GPU with one slot.

**Effort is the operator's.** The CLI sends an effort to a server whatever
Ferrite does: `output_config.effort`, with adaptive thinking, on every
request, its own default when it is given no `--effort`. So Ferrite lets
the operator choose it, from the same levels as any Claude model. A
server that reads the field maps each level as it likes; one that does
not ignores it and loses nothing.

## Asked before it starts

The CLI retries a refused connection for minutes and then says only
"Connection refused". So before a Session on an Endpoint starts its CLI,
off the pump, the Engine asks the Endpoint what it serves
(`providers::endpoint`): `GET <address>/v1/models`, the key as
`Authorization: Bearer` and as `x-api-key`, reached in at most 3 s and
answered in at most 6 s. The start is
refused in words that name the Endpoint and its address: it did not
answer, and why; it refused the key; or it no longer serves the model, and
what it does serve. Adding, changing and refreshing an Endpoint ask the
same way, and once it answers they ask which server it is and what its
kind reports of its context window and slots, each ask with the same
3 s and 6 s limits counted afresh (ADR 0057, ADR 0058). It is the only
code that asks an Endpoint anything.

## A Thread on an Endpoint

- **Crossing a server is a Handover.** A model change from the cloud to an
  Endpoint, back, or from one Endpoint to another takes a provider
  change's path: a fresh Session before the first prompt, a Handover
  after. No conversation is replayed to another backend: context windows
  differ, and thinking signatures do not carry. A change within one
  Endpoint tells the live Session the bare id.
- **The model is whole where it is kept or shown**, `@gpu/qwen3-coder`,
  and bare where it goes to a Session (`endpoint::to_session`).
- **No title is written by a model.** The titler would send the first
  prompt to the cloud on the CLI's sign-in, and would queue on the one
  slot. The Title is its first line.
- **Its Session feeds no cache.** The model menu it announces is the
  CLI's, not Claude's; its rate limits and account label are not a
  subscription's. Its usage is not read.
- **Its children.** A child on a served model runs on that Endpoint,
  whatever its parent runs on, and carries it to another machine by name
  (`delegates::Runs::child`, `subagent.host_start`). A plain child of a
  Thread on an Endpoint never runs there: it follows its pin or the
  active account. A machine that does not hold the Endpoint refuses the
  start, naming it.

## One catalog

Claude's catalog lists the announced rows, or the fallback when no agent
announced any, and each Endpoint's rows after them
(`Engine::model_catalog`). Agents read it through `provider.list` and
`orchestrator_capabilities`, with no path of their own. Windows and the
Factory are sent what was announced alone until an Endpoint is held, as
before, and then the whole list (`Engine::listed_models`). Endpoint rows
never stand in for the fallback, so a window from before Endpoints still
lists Claude's own models. A model menu never hides an Endpoint's row as
superseded, and a label leaves its raw id alone.

## Kept and carried

An Endpoint is a record of the account set of ADR 0055 (`Held::Endpoint`
beside `Held::Token`), and merges as every record does: the merge stays
commutative, associative and idempotent, which its tests check with
Endpoints among the states. It never expires. It is never a Provider's
active account, nor a Thread's pin.

The window's `accounts` steps gain, each degrading as a new field does:

- `connect {name, address, key?, context?}`: made a name and an address,
  refused if the name is held, then asked what it serves off the pump and
  kept. Answered `endpoint`, or a refusal in words a sheet shows as they
  are.
- `refresh {id}`: asked again, its record changed only if the list is new.
  Answered `endpoint`.
- `put` carries `endpoint {address, models, context}`; `take` hands its
  key as it hands a token.
- `held_accounts` lists Endpoints in their own `endpoints`, so a window
  from before them never shows one as a subscription.

A Server that keeps Endpoints welcomes with `endpoints`
(`Capability::Endpoints`), and its `identity.get` says `endpoints: true`.
The window carries an Endpoint only to such a Server: one before them
would keep it as a subscription and run its key as a token. A Thread on a
served model is not started on a machine whose Server is from before
them, which would send it to Anthropic on its own sign-in. Settings reads
how each Endpoint stands on each machine: held, not yet carried, or an
older Server, to be updated (`Cockpit::endpoints`).

The window's calls: `connect_endpoint(name, address, key, context)`,
`refresh_endpoint(id)`, `endpoints()`. An Endpoint is removed as any
account is, by `remove_account(id)`. ADR 0057 gives `connect_endpoint`
the Endpoint's hosting, adds `edit_endpoint`, and sends a change, a
refresh and a removal to its Home.

## Agents

Agents and people name a served model as provider `claude` and the whole
`@name/model`, in `spawn_subagent`, `spawn_thread`, `delegate_task` and
`ferrite thread start --args --model=@gpu/...`. A served model on another
Provider is refused at the tool, before anything starts. The tools'
instructions say that such a model is slow, and its start may wait for
its server to start or for a free slot (ADR 0057), so an agent starts it
in the background and waits for its wake, and that `spawn_subagent` reaches one
from a Thread of any Provider.

## Measured

Read on a Windows computer, 2026-12-15, with the real `claude` 2.1.341 and
a stub server:

- The CLI sends the key as `Authorization: Bearer <key>`, and the model
  as it was given.
- Its `contextWindow` follows `CLAUDE_CODE_MAX_CONTEXT_TOKENS`.
- Given `--effort low|medium|high|xhigh|max` for a model it does not
  know, it sends `"output_config": {"effort": "<level>"}` and
  `"thinking": {"type": "adaptive"}` on every `/v1/messages` request.
  Given none, it sends its own default, `xhigh` there.
- It retries a refused connection for 175 s, then says only "Connection
  refused". Hence the preflight.

## Cut

- An address per machine. A loopback address is its Home's, and other
  computers reach it through the Home (ADR 0057).
- Endpoints behind Codex or another CLI.
- Titles and usage for an Endpoint.
- Rename: remove it and add it again.
- Polling an Endpoint between starts.

ADR 0057 took three items off this list: starting and stopping its
server, reaching a server through a linked machine, and the CLI's
request timeout, now an hour on an Endpoint.

## Tradeoffs

- **A slow first add.** Adding an Endpoint waits on its answers: at most
  6 s for `/v1/models`, then, once that answers, at most 6 s for each
  ask that tells its kind and reads what its kind reports (ADR 0058).
  One that is down cannot be added until it answers.
- **The list goes stale.** What an Endpoint serves is read when it is
  added or refreshed. A model it stopped serving is refused at the start,
  naming what it serves now.
- **An effort a server may ignore.** Every served model offers Claude's
  five levels, though no server says what each means to it, and one that
  does not read `output_config.effort` runs them all alike.

## What is not proven

- A whole turn against a real llama.cpp server. The tests run a stub that
  answers `/v1/models`; the CLI was measured against a stub alone.
- That the CLI waits for a slow first token on a long prompt. Its request
  timeout (`API_TIMEOUT_MS`) is set to an hour (ADR 0057) and was not
  measured against a real long prompt.
- That a Subagent the CLI starts inside an Endpoint Session, asking for
  an alias such as `haiku`, stays on the server. The aliases are set for
  it; no live run asked one.
- That a server taking no key accepts `Authorization: Bearer none`.
- A downgrade. A Server from before Endpoints that opens a Thread on a
  served model would send `@gpu/qwen3-coder` to Anthropic, which should
  refuse the id.
- A window from before Endpoints shows a served model as a Claude model
  named by its raw id. Picking one runs on the Endpoint by the Server's
  rule, which no old build was run against.
- How near `CLAUDE_CODE_MAX_CONTEXT_TOKENS` the CLI compacts.
- A hosted Subagent across two Servers on a served model: its refusal is
  proven on `subagent.host_start` itself, not from a parent's start.
