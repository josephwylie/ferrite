---
status: accepted
date: 2026-12-10
---

# A Claude account is one token every Machine holds

The operator has more than one account with some providers, such as two
Claude Max subscriptions. Today a Machine runs on whatever its CLI is
signed in as. To move every Machine to the other account, the operator
signs in again on each one, by hand or through the sheet of ADR 0051.
Settings › Accounts lists every account Ferrite holds for each provider,
and one press makes an account active on every linked Machine.

## Decision

An **Account** is whose credential a Session runs on. It has two cases
(`ferrite_core::account::Account`):

- `Held(AccountId)`: an account Ferrite holds a credential for. Its
  `AccountId` is Ferrite's own, the same on every Machine.
- `Cli`: the Machine's own CLI sign-in, whatever that is.

Every Session so far ran on `Cli`.

A Claude account is one long-lived token made by `claude setup-token`.
That token does not renew. The operator signs in once, on this computer.
Ferrite hands the same token to each linked Machine's `ferrited`, which
keeps it and passes it to a Session as `CLAUDE_CODE_OAUTH_TOKEN`. All
Claude accounts share one config folder, so the operator's settings,
skills, plugins and history are the same whichever account runs.

Each provider has one active account, set on every linked Machine in one
press. A Thread follows it at its next turn: its Session is resumed with
that account's credential. A turn already running finishes on its old
account. A Thread can pin an account, and then it does not follow. A
Subagent and a Delegate run on their parent Thread's account.

Codex, Grok and Gemini have no held credential yet. Their account is
`Cli`: whatever that Machine's CLI is signed in as, shown with its status
and usage, and switched by signing in again. The device-code sign-in of
ADR 0051 stays, as the fallback for every provider.

## What an account carries

- **A label.** Its name (the email or account name the CLI reports) and
  its plan, both optional (`AccountLabel`). A Session reports them as it
  starts (`SessionEvent::AccountLabel`).
- **Readings.** The 5-hour and weekly windows are an account's. The limits
  cache keeps them by provider and account, each window with the time it
  was taken. A window shows the readings of the account its Thread runs
  on.
- **Warnings.** A window rising past the operator's threshold names its
  account when the account has a name: "Every Thread on
  you@example.com draws on it."
- **Turns.** Each turn's completion record in the Thread's log names the
  account it ran on.

## What each CLI says of its account

Read on a Windows computer, 2026-12-10, without reading any credential
file's contents.

| CLI | What it reports |
| --- | --- |
| `claude` 2.1.341 | `claude auth status --json` gives `email`, `orgName`, `subscriptionType` (`max`) and `authMethod`. A Session's `initialize` response gives `account.email` and `account.subscriptionType`. Ferrite reads both from the Session. |
| `codex` 0.171.0 | `codex login status` says only "Logged in using ChatGPT". The app server answers `account/read` with `account: null` and `getAuthStatus` with `authMethod: chatgpt`. The email and plan are in `~/.codex/auth.json`, inside the sign-in itself, which Ferrite does not read. |
| `agy` 1.5.26 | No status command. `agy usage` lists each quota and its reset, and no account. The ACP `initialize` response lists sign-in methods and no account. |
| `grok` | Not installed on that computer. Not surveyed. |

So a Claude account has a name and a plan. Every other account has
neither, and the window names its provider instead.

## Why one token on every Machine

ADR 0050 keeps each computer's sign-in its own, because a sign-in renews
itself and a renewal retires every other copy. A setup token does not
renew, so a copy on each Machine retires nothing. One sign-in then serves
every Machine, and switching accounts moves no credential at the moment
of the switch: each Machine already holds every account's token.

Two other shapes were weighed:

- **A sign-in on each Machine for each account.** With two accounts and
  three Machines, that is six sign-ins, and each new Machine needs one
  per account. A switch must reach every Machine's CLI.
- **A config folder for each account** (`CLAUDE_CONFIG_DIR`). It splits
  the operator's settings, plugins and history by account, and Setup sync
  would have to keep each folder the same.

## What this amends

- **ADR 0050**, Sign-ins: "A sign-in never moves" still holds for every
  CLI's own sign-in. A Claude setup token is not one: Ferrite holds it
  and hands it to each Machine. Setup sync still moves no credential.
- **ADR 0051**: a Machine's own CLI sign-in is now the `Cli` account. For
  Claude it is the fallback when Ferrite holds no account.

## Protocol

A window and a Server of different versions degrade as the protocol does
for a new field:

- `ProviderState.accounts` lists each account's label and readings. A
  Server before it sends only `limits`, which a window reads as the `Cli`
  account's. A Server after it sends `limits` too, the `Cli` account's,
  for a window before it.
- `WireRateWindow.saved_at` is when a reading was taken. A Server before
  it sends none.
- `ThreadState.account` is the account a Thread's Session runs on.
  Absent, it is `Cli`.
- `ServerMessage::AllowanceWarning` carries `account` and `name`. A
  window before them reads the warning without them.
- An account of a kind a window does not know reads as `Unknown` and is
  shown nowhere.

The window's protocol (`Op`) has one more command, `accounts {step}`,
each step answered once. No API method reaches it.

- `list`: the accounts held there (`held_accounts`), each with its label,
  when its token was made, when it expires, and its status: `active`,
  `expiring` (within 14 days) or `expired`. The Server also sends
  `held_accounts` as a window connects and whenever they change.
- `start`, `finish {code}`, `cancel`: an account added there, as ADR
  0051's sign-in walks its page. `finish` answers `account_added` with the
  new account, under an id the Server makes, or `code_refused`.
- `take {id}`: its token (`account_token`), as `Withheld`, for the window
  to put on another Machine.
- `put {id, provider, label, made_ms, token}`: keep it. The same id again
  replaces it, which is how a token is renewed.
- `remove {id}`: forget it there alone, and end its Sessions there as a
  sign-in ends stale ones.
- `account_expiring {id, provider, name, expires_ms, days}`: sent once per
  threshold, 14 and 3 days before the expiry. The window toasts it in the
  allowance warning's frame: "Expires within 14 days. work@example.com on
  josephpc. Add it again before then, or its Threads stop."

A Server from before it reads `accounts` as an op it does not know and
answers `unsupported`.

## Setting up a token

Read on a Windows computer, 2026-12-10, with `claude` 2.1.341, as far as
its page. No sign-in was finished.

- `claude setup-token` is an Ink screen. On a pipe it writes nothing at
  all, with its input closed or held open. On a terminal it draws a
  welcome, "This will guide you through long-lived (1-year) auth token
  setup for your Claude account. Claude subscription required.", "Browser
  didn't open? Use the URL below to sign in", a `https://claude.ai/oauth/
  authorize?…` address and "Paste code here if prompted >". It draws each
  space as a cursor move.
- What follows the code is read from the CLI's own strings, not seen:
  "Long-lived authentication token created", "Your OAuth token (valid for
  1 year):", the token, "Store this token securely. You won't be able to
  see it again." and "Use this token by setting: export
  CLAUDE_CODE_OAUTH_TOKEN=<token>". The docs say it "does not save the
  token anywhere". The CLI's strings mark an OAuth token by `sk-ant-oat`.

So the Server runs it on a terminal of its own (`portable-pty`, 400
columns), with ADR 0051's sign-in and its process-tree cancel: a Job on
Windows, the terminal's session on Unix. It hands the code with a
carriage return, a terminal's Enter. Windows' own pseudo console asks where its
cursor is as it starts, and draws nothing until answered, so the Server
answers it as a terminal would. The token is the first word in the
CLI's whole lines after the code that starts with `sk-ant-`. Once it is
read the CLI is stopped, since it would only wait for a key. No error or
refusal a token run answers holds a line with `sk-ant-` in it.

## Where a token is kept

Each Machine's Server owns its held accounts. The records are
`<settings>/accounts/accounts.json`: id, provider, label, when made, and
the expiry warnings given. Each token is kept in the system credential
store with the `keyring` crate, under service `app.ferrite.accounts` and
the account's id: the Credential Manager on Windows, the Keychain on
macOS, the Secret Service on Linux. The remote link's secret
(`app.ferrite.remote`) has no answer for a Machine without one, and fails.
Here a Machine whose store cannot be written, such as a headless Linux
`ferrited`, keeps the token in `<settings>/accounts/<id>.token`, written
as `write_private` writes: mode 0600 in a 0700 folder on Unix. A test's
Server keeps its tokens in that file alone.

The token travels only in the window's protocol, as `Withheld`, whose
`Debug` prints nothing. No log line or error holds it.

## Running a Session on a held account

The Server sets `CLAUDE_CODE_OAUTH_TOKEN` in a Claude Session's
environment when its account is `Held`, on its own path after the
caller's environment, which no caller sets or reads. A Thread whose
account this Machine does not hold fails its start, naming the account
and the Machine. It never falls back to the CLI's sign-in. A restart's
hand-off carries the Thread's account. `Engine::set_account` sets it for
the next Session start.

Claude Code's order of credentials (code.claude.com/docs/en/
authentication, "Authentication precedence"): a cloud provider
(`CLAUDE_CODE_USE_BEDROCK`, `_VERTEX`, `_FOUNDRY`), `ANTHROPIC_AUTH_TOKEN`,
`ANTHROPIC_API_KEY`, `apiKeyHelper`, `CLAUDE_CODE_OAUTH_TOKEN`, profile and
federation credentials, then `/login`. A signed-in Claude apps gateway
outranks them all. The Server takes the first five variables out of a
held account's Session. It cannot take out an `apiKeyHelper` in the
shared settings, a managed `forceLoginMethod` of `gateway`, or `--bare`
in a Thread's own arguments, which reads no OAuth token. Any of them
would run that Session on something other than its account.

A token works for one year: the CLI's page says "1-year" and the docs a
"one-year OAuth token". The token cannot be read for its expiry, so the
Server reckons it from when the token was made.

**Known and accepted.** The CLI passes its environment to the tools it
runs, so an agent's shell can read the token, as it can read the CLI's
own credentials file today.

## The active account and a Thread's pin

Amended 2026-12-10, as built.

- **The active account** of each provider is each Machine's Server's own
  (`ferrite_core::account::ActiveAccounts`), kept beside the held
  accounts in `<settings>/accounts/accounts.json`. A provider it does not
  name is on `Cli`. No setup sync moves it: ADR 0050's table does not name
  the file. Removing the held account that is active puts its provider
  back on `Cli` there.
- **A Thread's pin** is a fact of its log (`Facts.pin`), appended as a
  model change is; the newest wins. None follows the active account. A
  provider switch clears it, as a pin is an account of its provider.
- **The account a Thread runs on** is never chosen by itself: its pin,
  else its provider's active account on its Machine
  (`Thread::next_account`). It is read as each turn starts, a prompt's or
  a wake's (`Engine::follow_account`): a Session at rest on another
  account is ended, as an unused one is (ADR 0032), and the start that
  follows resumes the same conversation on the new credential. A Session
  at work keeps its account, and so does a prompt it takes before it
  rests. With no Session, `ThreadState.account` is the account its next
  turn runs on.
- **One press on every Machine.** The window is the hub, as for setup
  sync (`ferrite_client::cockpit::Cockpit::activate_everywhere`). For each
  connected Machine: if it lacks a held account, `take` it from one that
  has it, this computer first, and `put` it; then `activate`. A Machine
  that does not answer is left. Every step is idempotent, so a second
  press puts nothing again. This computer's Server is the truth: when a
  Machine connects, or its pushed active account differs from this
  computer's, the window brings it into line the same way. Nothing is
  queued: a Machine that failed is tried again when it connects again or
  when this computer's account changes. Activating `Cli` sends a Machine
  back to its own sign-in.
- **Children.** A Thread Ferrite starts for a parent, a Delegate or a
  Subagent hosted on another Machine, on the parent's provider, runs on
  the account the parent runs on; another provider's follows its own
  active account (`delegates::Runs::child`, the rule that hands it the
  parent's model and effort). Across Machines only a held account travels,
  as its id: `DelegatedFrom.account` on a delegated `thread.start`, and
  `account` on `subagent.host_start`. A CLI sign-in is its Machine's own and
  travels nowhere, so a child of a Thread on `Cli` follows the active
  account there. A Machine that does not hold the account refuses the
  start, naming the account and the Machine, before any log is made. An
  ordinary `thread.start` takes no account. A Subagent the provider runs
  inside the Session is on its account already, and one Ferrite runs
  inside the parent's Activity on another provider takes that provider's
  active account.
- **With no Thread shown,** the nav foot's ring and a Draft's ring read
  the provider's active account on that Machine.

The protocol gains, each degrading as a new field does:

- `accounts {step: activate {provider, account}}`: make it active there.
  Replied `changed`: whether it was not already. A held account the
  Machine lacks, or another provider's, is refused by name. A Server
  before it answers `unsupported`.
- `held_accounts` and the `held_accounts` reply carry `active`: each
  provider whose active account is not `cli`. A Server before it sends
  none, which reads as every provider on `cli`.
- `pin_account {thread, account?}`: pin a Thread from its next turn, or
  with no account let it follow. A Server before it reads an op it does
  not know and answers `unsupported`.
- `ThreadState.pin`: the account a Thread is pinned to. Absent: it
  follows.

## The cache and the log

The limits cache keeps `<store>/rate-limits/{provider}.json` at schema 3:
a list of accounts, each with its label and windows. A schema 2 file holds
one provider's windows, which every Session took on the CLI sign-in. It is
read as the `Cli` account's readings, and the next change writes schema 3.

The log is schema 20: a Main turn's `completion_observation` record names
its `account`. A log before it names none, and its turns read as `Cli`.

## What is not proven

- Whether a Session on a setup token reports usage windows. Claude
  reports them in `rate_limit_event`. A token without a subscription
  session may not.
- Whether a Session on a setup token reports the account's email in its
  `initialize` response. Without it, a held account is named only by what
  the operator gave it.
- Whether Anthropic can revoke one setup token, or only all of an
  account's. A Machine that is lost holds every account's token.
- A whole `setup-token` run. The tests run a script standing in for it on
  a terminal. The live run stopped at its page. Not seen: the screen after
  a right code, that the token is on it whole at 400 columns, how it
  refuses a code cut short or wrong, and that the refusal rule of ADR 0051
  (a line, then 3 s quiet) reads it.
- That a Session on `CLAUDE_CODE_OAUTH_TOKEN` runs on that account, and
  not on the CLI's stored sign-in, in this CLI release.
- A one-year lifetime for every account. The CLI prints the lifetime it
  was given ("valid for 1 year", or "less than a day"), which Ferrite
  does not read.
- The Keychain asking again once `ferrited` is replaced by an update. A
  `ferrited` running as a service cannot answer, so its accounts would
  read as missing there until put again.
- A held account has no name until the operator gives one: `setup-token`
  reports no email.
- That `claude --resume` on another account's token finds the
  conversation. Both accounts share one config folder, where the CLI keeps
  its conversations, so it should. The engine's test proves only that the
  Session is ended and started again with the same conversation's id on
  the new account; no live CLI resumed across accounts.
- A Subagent hosted on another Machine on its parent's account is proven
  only as far as the rule that gives it the account. Its start there is
  the same refusal as a Delegate's, but no test runs one across two
  Servers.
- What a Session that was at rest when the account changed does with work
  it said it would start itself (`ScheduledWork`): such a Session counts
  as at work, so it keeps its account until that ends.
