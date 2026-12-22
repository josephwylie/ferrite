# Usage

Usage is a page in the board's place with three things to show. Limits lists every account
of every provider with each of its usage windows: the share used, a mark where even
spending would stand, and when the window resets. Cost and Tokens count what Claude and
Codex spent on this computer and every linked one, from their own history files.

## Sub-features

- `usage-open` the page opens over the board and gives it back.
- `usage-windows` each account has a line per window, a model's own week among them.
- `usage-spend` the range's total, bars by provider, and a table by model, day or type.
- `usage-facts` the pace mark, the reset time and the account's name each hold a tooltip.

## How to get to it (user POV)

- The nav's foot, Usage.
- `cmd-shift-u`.
- `cmd-k`, "Usage".

## Driving it with fv

Preconditions:

- Baseline run. For real readings launch with `--operator-home` and an agent signed in;
  otherwise every account says "Not reported".

- **Opens and goes back.** `fv click --selector nav-usage`; `fv find usage-page` is drawn
  and `fv text view-head` reads "Usage". `escape`: `usage-page` is gone. `fv key
  cmd-shift-u` twice does the same. Opened over Pull requests, `escape` goes back there.
- **Windows.** `fv text usage-claude-0` reads the account, its plan and its windows. A
  window's line is `usage-<provider>-<n>-<name>`, such as `usage-claude-0-weekly`; its
  mark ends in `-pace` and its time in `-resets`. A window with no reset has neither.
- **Expired sign-in.** With a CLI sign-in the provider refuses (Codex says
  `token_expired` or `token_revoked`), its account has `usage-codex-0-sign-in`, "Sign in
  again", which opens it in Settings > Accounts: "Expired" for that computer, with
  `account-sign-in-<n>`. Windows read before
  it expired stay, with the button under the account's name.
- **Cost and Tokens.** `fv key c`, `t` and `l` (or `usage-show-cost`, `-tokens`, `-limits`)
  change what shows. The run's home has no history, so write one first: a Claude session is
  `home/.claude/projects/x/a.jsonl` under the run, a line for each message as
  `crates/ferrite-engine/src/usage_history/tests.rs` (`claude`) builds it, stamped today. Within
  a minute `fv text usage-stats` reads the total and `usage-reading` is gone. A line added while the
  page is open is in the total within about a minute. Tokens of a model `prices.rs` does not
  list stand there as "No known price". `usage-range-24h`
  to `-90d` change how far back; `usage-by-model`, `-day` (`-hour` for 24h) and `-type` the table;
  a click on `usage-model-<id>` opens `usage-model-detail`.
- **Linked computers.** With a second machine linked (`machines.md`), Cost and Tokens count
  both. One that gives no count is named by the total, `usage-missing`, "Without box", with
  why under the pointer.
- **Narrow.** `fv resize 760 700`: the windows stand under the account's name.

## Gotchas

- Opening the page reads each account again when its last try is five minutes old, whatever
  that brought, so a share can change a few seconds after the page opens.
- A stand-in `codex` first on `PATH` that answers `account/rateLimits/read` proves a window
  reset without waiting a week.
- Names and shares are the operator's own: keep these shots out of a pull request.
