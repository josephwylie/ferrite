# Pull requests

The Panel's Pull request tab shows the PR of the Thread's branch and changes it: merge by
a method the repository allows, close, reopen, mark ready or draft. `gh` runs each change
once, on the Thread's machine, and its own words show when it refuses.

## Sub-features

- `pr-merge` Merge opens a menu with a row for each method the repository allows, each
  naming the branch it lands on. One press on a row merges.
- `pr-auto-merge` a PR its base branch holds back offers Auto-merge where the repository
  allows it; once on, the button is Cancel auto-merge.
- `pr-state` a draft's button is Ready for review. `⋯` has Convert to draft, Close (which
  asks twice) and, for a closed PR, Reopen.
- `pr-refused` a refusal stands under the header in `gh`'s words, and the PR stays as it is.
- `pr-review` the Timeline opens with a field and Comment, Request changes and Approve; the
  PR's own author has Comment only.
- `pr-reply` a review thread takes a reply, and Resolve or Unresolve.
- `pr-fix` Fix on a failed check hands the Thread's agent its name and the end of its log.
- `pr-poll` while checks run the shown PR is read again every 30 s, and no more after.

## How to get to it (user POV)

- Start a Thread in a checkout whose branch has a PR, open the Panel (`cmd-alt-b`), then
  `+` and Pull request.

## Driving it with fv

Never press these on a real pull request. `fake_gh.py` stands in for `gh`: it answers from
a folder, writes down every call and changes nothing on GitHub.

Preconditions:

- `python3 skills/verify-ferrite/scripts/fake_gh.py install <dir> --pr example/rows#48`,
  then `PATH=<dir>/bin:$PATH FERRITE_GH=<dir>/bin/gh fv launch`, with `<dir>` absolute: on
  its own, `PATH` does not come before a Homebrew `gh`. `fv doctor` all `ok`.
- In the run's repo: `git remote add origin https://github.com/example/rows.git` and
  `git checkout -b fix/rows`. One haiku Thread there with `--focus`. No prompt is needed.
- The PR tab open: `fv key ctrl-alt-b`, `fv click --selector panel-plus`, then Pull request.

Steps:

- **Merge.** `fv click --selector pr-primary`: `Squash into main` and `Rebase onto main`.
  `fv click --selector context-menu-row-0`. The PR shows `Merged`, and `fake_gh.py calls
  <dir>` has one `pr merge <its url> --squash --match-head-commit=…`.
- **Pressed twice.** Put `{"slow": 3}` in `<dir>/settings.json`
  and click the row twice: still one merge call.
- **Refused.** `fake_gh.py refuse <dir> merge "GraphQL: …"`, then merge: the words stand
  under the header, and Merge can be pressed again.
- **No network.** `refuse <dir> merge "error connecting to api.github.com"` and the same for
  `read`, then merge: the words show, and Merge and `⋯` keep their rows. `refuse <dir> read ""`
  and Retry: the read's error goes.
- **Auto-merge.** `fake_gh.py set <dir> 'mergeStateStatus="BLOCKED"'`, and
  `autoMergeAllowed` true in its `repository`: the button is Auto-merge.
- **Close.** `⋯`, then Close twice (a double click only arms it). The pill is `Closed`; `⋯` has Reopen.
- **A fork's clone.** `git remote add upstream https://github.com/acme/rows.git` before the
  Thread starts: the tab shows the fork's PR, not `A stranger's`, and `calls` names its url.
- **Reply.** Give `reviewThreads` in `<dir>/pr.json` a node with an `id`,
  `viewerCanReply` and `viewerCanResolve`. Timeline, `pr-reply-open-0`, type, `ctrl-enter`:
  one `addPullRequestReviewThreadReply` with the words. `pr-resolve-0`: the thread folds
  as resolved.
- **Review.** Type in `pr-say`, then `pr-say-changes`: one `pr review <its url>
  --request-changes` with the words. `pr-say-approve` needs no words.
- **Fix.** `fake_gh.py set <dir>` its `checks` to one with `conclusion` `FAILURE` and a
  `detailsUrl` `https://github.com/example/rows/actions/runs/1/job/2`, then `fv click
  --selector pr-check-fix-0`: the prompt in the conversation holds the log's words.
- **Poll.** Set a check's `status` to `IN_PROGRESS`: `calls` has one more read each 30 s
  until it is `COMPLETED`.

## Gotchas

- To see a real public PR, `install --real "$(command -v gh)"`: reads go to GitHub, and
  every write is still refused.
- After `fake_gh.py set`, close the tab and open it again to have the PR read.
