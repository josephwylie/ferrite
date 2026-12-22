---
status: accepted
date: 2026-12-10
---

# One set of accounts on every linked computer

The operator has more than one account with some providers, such as two
Claude Max subscriptions. Today a Machine runs on whatever its CLI is
signed in as. To move every Machine to the other account, the operator
signs in again on each one, by hand or through the sheet of ADR 0051.
Settings › Accounts is one page for all the operator's computers: every
computer and remote on it holds the same accounts and runs each provider
on the same active account. The accounts belong to the operator, and the
computers linked together are where they live. There is no Ferrite
account service: the linked computers are the account.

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

The held accounts and each provider's active account are one state, the
same on every linked computer, with no computer its master (below). Each
operator action is on the whole set: add an account, renew its token,
remove it, make it active. A Thread follows the active account at its
next turn: its Session is resumed with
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
  starts (`SessionEvent::AccountLabel`). A held Claude account is named by
  the operator: the + of Settings › Accounts asks its name before its
  sign-in starts, and the name is kept on its record, so every Machine
  has it. Nothing else can name one: on a setup token `claude auth status
  --json` gives `authMethod` `oauth_token` and no email or plan, a
  Session's `initialize` gives only `account.tokenSource` and
  `apiProvider`, and Anthropic's profile endpoint refuses the token (403).
  A renewal keeps the name. The name the operator gave wins over one a
  Session reports; a plan shows as a Session reports it. An account with
  no name, as a Server before names adds it, reads `Account 3f9a`, from
  the random part of its id.
- **Readings.** An account's windows are a list, each named by how long it
  runs and, where it meters some models alone, by the provider's own name
  for them (`LimitWindow`: `5-hour`, `Weekly`, `Weekly · Opus`). The limits
  cache keeps them by provider and account, each window with the time it
  was taken. A window shows the readings of the account its Thread runs
  on.
- **Warnings.** A window rising past the operator's threshold is named,
  with its account when that has a name: "Weekly · Opus on
  you@example.com is past your 80% warning."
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

## Why one token on every computer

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

## One set, replicated

Each computer's Server holds a copy of the set
(`ferrite_core::account::AccountSet`):

- **A record per account**, by its id: who it is, its provider, when its
  token was made, and when the record last changed (`changed_ms`). A
  removed account keeps its record as a marker, with no token, label or
  provider, so the removal travels. Its token is deleted from the
  credential store the moment the record is marked.
- **Each provider's active account**, and when it was set (`set_ms`).

Two copies merge with no I/O and no clock (`AccountSet::merge`): per
account the record that changed later wins, a removal winning a tie, and
per provider the setting made later wins. A tie that remains is broken by
comparing the records themselves, which both sides see alike. The merge is
commutative, associative and idempotent, which its tests check over many
states and every order of four copies. A Server takes a change only if it
wins this way, so a change repeated, late or crossing another changes
nothing.

The window carries the set both ways
(`ferrite_client::cockpit::account_sync`). It merges the copies of every
connected Machine whose Server shares one, this computer's included, and
gives each Machine the first thing its copy lacks: a held account, by
taking its token from a Machine whose copy has that very record (this
computer first) and putting it there; a removal; a later active account.
Accounts go before active accounts, so an account is there before it is
made active. Each Machine has one step under way at a time. It runs every
pump, so a Machine that connects, or whose copy changes, is caught up.
When every copy is the merge it asks nothing, and a step a Machine
refused is not asked again until its copy or the set moves. A Machine
that is not connected is skipped and catches up when it connects; nothing
is queued. Two computers that are each other's Machine each carry the
other's changes, and settle on the same set.

A marker is forgotten once it is older than a token's life, one year,
when no computer can still hold the token it removed. One an active
account names is kept, so that setting still reads as removed.

What stays each computer's own:

- **The `Cli` account**, its own CLI sign-in. Making `Cli` active for a
  provider is a setting of the set like any other: every computer then
  runs that provider on its own sign-in.
- **Its status for a held account**: whether it holds it, and how its
  token stands there (`active`, `expiring`, `expired`), in its
  `held_accounts`. Whether a Machine is reachable is the window's.
- **The expiry warnings it has given.**

A Thread whose active or pinned account has not reached its computer yet
fails its start by name, and never runs on another account in its place.
A held account that is removed reads as `Cli` wherever it was active.

This is not setup sync. It rides the window's accounts protocol, not ADR
0050's table, and no credential enters a sync manifest, a base or the sync
trash.

## Protocol

A window and a Server of different versions degrade as the protocol does
for a new field:

- `ProviderState.accounts` lists each account's label and readings. A
  Server before it sends only `limits`, which a window reads as the `Cli`
  account's. A Server after it sends `limits` too, the `Cli` account's,
  for a window before it.
- `RateLimits` keeps `five_hour` and `weekly` as the fields they always
  were, and every other window in `others`, each with its `minutes` and
  `scope`. A window or Server before `others` skips it, and shows the two.
- A window's `saved_at` is when its reading was taken. A Server before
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
- `start {name?}`, `finish {code}`, `cancel`: an account added there,
  called `name`, as ADR 0051's sign-in walks its page. A Server before
  `name` ignores it and adds the account unnamed. `finish` answers `account_added` with the
  new account, under an id the Server makes, or `code_refused`.
- `take {id}`: its token (`account_token`), as `Withheld`, for the window
  to put on another Machine.
- `put {id, provider, label, made_ms, token}`: keep it.
- `account_expiring {id, provider, name, expires_ms, days}`: sent once per
  threshold, 14 and 3 days before the expiry. The window toasts it in the
  allowance warning's frame: "Expires within 14 days. work@example.com on
  studio-pc. Add it again before then, or its Threads stop."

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

Each Machine's Server keeps its copy of the set in
`<settings>/accounts/accounts.json`: each held account's id, provider,
label, when made, when changed and the expiry warnings given; each
removal's id and when; each provider's active account and when set. No
setup sync moves the file: ADR 0050's table does not name it. Each token is kept in the system credential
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

- **The active account** of each provider is part of the set. A provider
  never set is on `Cli`.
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
- **With no Thread shown,** the nav foot's ring reads the provider's
  active account on that Machine.
- **A Draft** offers the same Account section as a Thread, and its pin
  is kept with its binding in `drafts.json`. Another provider drops it,
  and so does another Machine when it is the `Cli` sign-in. A pin to an
  account the Draft could not run on now, such as one removed since,
  reads as following and is not sent. The first send carries the pin in
  `bootstrap`'s `account`, so the Thread is made pinned and its first
  Session starts on it.

## The window's calls

Settings › Accounts uses these, none of which takes a Machine. Each acts
on this computer's Server, and the merge carries it to the rest
(`ferrite_client::cockpit::Cockpit`):

- `add_account(name)`, then `finish_account(code)`, or `cancel_account()`.
- `renew_account(id)`, then `finish_account(code)`: a new token in its
  place, on every Machine.
- `remove_account(id)`.
- `activate_account(provider, account)`.
- `account_set()` reads the merged set, `held_accounts(machine)` each
  Machine's status, `active_account(machine, provider)` what a Thread there
  runs on next, and `account_sync_failure(machine)` why a Machine could not
  be caught up.

The protocol gains, each degrading as a new field does:

- `held_accounts` carries `removed`, the markers, and each account's
  `changed_ms`. A Server that sends `removed`, empty or not, shares its
  copy; one before it sends none, and the window leaves it to its own.
  Its `active` lists each provider that was set, `cli` included, with its
  `set_ms`. A Server before it sends none, which reads as every provider
  on `cli`.
- `put`, `remove` and `activate` take `changed_ms` or `set_ms`, which the
  window sends as it carries a change from another Machine; each is taken
  only if it wins there, and answered `changed`. Without one it is a change
  made there, now: `remove` then removes only an account held there, and
  `activate` refuses, by name, a held account that is not there or is
  another provider's.
- `renew {id}`: start `setup-token` for a new token of an account held
  there, which `finish` keeps in its place. A Server before it answers
  `unsupported`.
- `activate {provider, account}`: a Server before it answers
  `unsupported`.
- `pin_account {thread, account?}`: pin a Thread from its next turn, or
  with no account let it follow. A Server before it reads an op it does
  not know and answers `unsupported`.
- `ThreadState.pin`: the account a Thread is pinned to. Absent: it
  follows.
- `bootstrap {account?}`: a Draft's pin, from its first Session. A
  Server that takes it welcomes with `bootstrap_account`; one before it
  would ignore the field and start on the active account, so the window
  offers a Draft there no Account section and sends no pin.

## Tradeoffs

- **"Later" is each computer's wall clock.** Two computers whose clocks
  disagree can pick the wrong winner of two changes made close together,
  as setup sync trusts a file's modification time (ADR 0050). Both still
  pick the same one, so they never disagree with each other.
- **No master.** A change made on any computer, by its own window or
  another's, is the set's. An operator who renews a token on one computer
  and removes the account on another sees the later of the two win.
- **A computer away for over a year** may still hold an account whose
  removal every other computer has forgotten. Its token has expired by
  then, and it comes back to the others as expired, to be removed again.

## Reading an account's usage with no Thread

Readings come from a Session's events, so an account no Thread has run
on read "Not reported", a held account most of all: it has run nothing
when it is added. A Server reads such an account's usage itself
(`Engine::read_usage`, `engine/usage.rs`). It starts a Session on that
account alone, the way it hosts a Subagent for another Machine
(`Spawner::start`, no Thread, no log), in the system's temporary
folder. It asks the Session for the account's windows
(`Session::read_limits`), takes the answer into the limits cache as a
turn's reading is taken, warnings included, and ends the Session. Where
the read answers nothing and the provider's turns report more, it sends
one turn and ends at its reading, or at its end. A read is given up
after 90 seconds, and one that finds nothing leaves the account as it
was.

Read on a Windows computer, 2026-12-11, with each CLI's own sign-in:

| Provider | How it is read | What it costs |
| --- | --- | --- |
| Claude | The `get_usage` control request of `claude -p --input-format stream-json` 2.1.341, the CLI's `/usage`: `rate_limits.five_hour` and `seven_day`, each a `utilization` in percent and an RFC 3339 `resets_at`, or `null` for a window with no use yet; and `limits`, whose `weekly_scoped` entries (2.1.354) meter one model's week and name it (`scope.model.display_name`). `rate_limits_available` says whether it could read. | No model call: under 3 s. |
| Claude, read finds nothing | One turn: `haiku` at `low` effort, `--tools ""`, `--strict-mcp-config`, `--disable-slash-commands`, `--no-session-persistence`, the prompt "Hi". It reports `rate_limit_event`. | One small model call: about 4,300 input tokens, nearly all a cache write, and 50 out ($0.00075 at list price), drawn from the account's 5-hour window. |
| Codex | The app server's `account/rateLimits/read` (0.171.0), answered as `account/rateLimits/updated` tells: `rateLimits.primary` and `secondary` by `windowDurationMins`, and each other limit of `rateLimitsByLimitId` under its `limitName`. | No model call: the CLI reads ChatGPT's usage endpoint. |
| Gemini | `agy usage --json` (1.5.28), as each Session already polls after a turn. The Gemini group's windows are the account's; another group's carry its name. | No model call. |
| Grok | Nothing: its CLI has no usage read, and its ACP turns report none. It stays "Not reported". | None. |

So a Claude CLI sign-in, a Codex and a Gemini account are read for
nothing. A held Claude account is read by `get_usage` if its token
allows; if not, by one turn.

When a read runs:

- **An account added or renewed** is read on the Server that added it, as
  its `account_added` is answered. The add does not wait for the read and
  cannot fail by it.
- **Settings › Accounts or the Usage page opened.** The window asks each
  Machine `accounts {step: read_usage}`. That Server reads each account it
  can run: each held account it holds whose token has not expired, and each
  provider's CLI sign-in. One is read again once its last try is five
  minutes old, whatever that brought: a turn does not report every window,
  every window may have reset, and a read that failed may work now. Only an
  account's first try in the Server's life may run a turn, and only while
  it has no reading. A Server before it answers `unsupported`.

- **A CLI signed in from Ferrite** is read on the Server it was signed in
  on, for no turn's price.

Nothing else starts a read: no timer, and no retry but the next opening. While a read runs, the
Server lists the account in `ProviderState.accounts` with `reading`, and
Settings says "Reading…" in place of "Not reported", as a Machine's
sign-in says "Checking…". A window before `reading` shows "Not reported"
until the reading comes.

A read that fails because the account must sign in again says so. Codex
0.171.0 answers with an error whose text quotes the service's body, and only
the codes `token_expired` and `token_revoked` there count: any other failure
stays "Not reported". The Server lists the account with `sign_in_expired`,
the Usage page says "Sign in again", a button that opens the account in
Settings, and Settings says "Expired" beside its sign-in button, though
`codex login status` still says signed in. Windows read before it expired
stay on the page, with the button under the account's name; a reading by
another computer whose sign-in works needs no button. Such an account is read at every opening, fresh or not,
since the operator may have signed in elsewhere. A read that works, a
Thread's reading or a sign-in from Ferrite takes the word away.

A restart ends every read under way and hands
none on.

## The cache and the log

The limits cache keeps `<store>/rate-limits/{provider}.json` at schema 3:
a list of accounts, each with its label and windows. A schema 2 file holds
one provider's windows, which every Session took on the CLI sign-in. It is
read as the `Cli` account's readings, and the next change writes schema 3.

The log is schema 20: a Main turn's `completion_observation` record names
its `account`. A log before it names none, and its turns read as `Cli`.

## What is not proven

- Whether a Session on a setup token reports usage windows, to
  `get_usage` or in a turn's `rate_limit_event`. Both were seen only on
  the CLI's own sign-in. A token without a subscription session may
  report neither, and its account then stays "Not reported".
- Codex's `account/rateLimits/read` answering with windows: the sign-in
  it was run on had been revoked, and it answered with the error. The
  answer's shape is the CLI's own schema (`app-server
  generate-json-schema`).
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
  read as unreadable there: its copy still lists them, so the window does
  not put them again, and a take from it fails by name.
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
