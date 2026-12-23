# Changes

The Panel's Changes tab shows what differs in the Thread's checkout, file by file. While it
is in view it follows the checkout, whoever changed it. A pull request's Code shows the
same kind of diff of what was pushed, and follows the pull request's head.

## Sub-features

- `changes-follow` an edit or a commit made outside Ferrite shows within a few seconds,
  with no press.
- `changes-pr-follow` a push to the open pull request shows in its Code within about half
  a minute, with no press.

- `changes-read` a file's changes show with line numbers, syntax colour and the changed
  words marked, and the unchanged runs between them open with a press.
- `changes-scope` the picker reads the uncommitted changes, everything since the base, the
  last turn, or one commit of the branch.
- `changes-buttons` split, wrap, fold and Refresh stand in the row. Split sets the old side
  beside the new.
- `changes-comment` a comment on a line waits in the Thread's prompt and goes with the next
  one.

## How to get to it (user POV)

- `cmd-shift-d` opens Changes.
- `+` then `p` opens the pull request of the Thread's branch. Code is its last view.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`. Commit `greet.rs` to `/tmp/fv-$FV_RUN/repo`. One
  haiku Thread started with `--focus`. No prompt is needed.

- **An edit.** `fv key ctrl-shift-d`; `fv text panel` says `No changes`. Change a line of
  `greet.rs` from a shell, wait 6 s: `fv text panel` shows the file and both lines.
- **A commit.** `git commit -am edited` in the repo, wait 6 s: `No changes` again.
- **Reading.** With two changes far apart in one file, open it: `fv click --selector
  diff-file-<n>`. A row `⋯ N lines` stands between them; `fv click --selector
  diff-row-<n>-0` opens the first one. A shot shows the numbers and the colours.
- **A commit's diff.** Commit twice on a branch. `fv click --selector changes-scope`, press
  `Commits`, then a subject: the diff is that commit's, and the picker says its subject,
  cut short when it is long. The menu, opened again, ticks `Commits`. On a branch with no
  commits of its own `Commits` is greyed, resting on it opens nothing and its tooltip says why.
- **Staging twice.** Click `diff-file-0`, then `diff-stage-0` by its point. Wait 5 s and click
  the same point: the file is staged, then unstaged (`git status`).
- **The last turn.** Pick `Last turn` with no turn run yet: the tab says so in words. Edit a
  file, then have a signed-in agent (`fv launch --operator-home`) edit two others: only its
  two show. What you edit after the turn shows too (ADR 0021).
- **The buttons.** `fv click --selector changes-split`, `changes-wrap`, `changes-fold`,
  `changes-refresh`.
- **A comment.** `fv click --selector diff-row-0-1`, then `diff-add-comment`. `fv type
  "keep this"`, `fv key enter`: `fv find diff-comment` finds it under its line, and the
  prompt shows a chip with one comment.
- **A comment while the file changes.** Open the field on a line, type, and add lines above
  it from a shell. Wait 6 s: the field stands under the same line, with its words. Fold a
  file and edit it: it stays folded.
- **A comment is sent where it is drawn.** Commit nothing: write a new file of eight
  functions that share one line. Comment on that line of the fourth, add a function above
  from a shell, wait 6 s, send. `fv cli -- agent read 1` quotes the comment at the line it
  is drawn under, and the agent edits the fourth function.
- **Find while the file changes.** `ctrl-f`, type a word, add a line with it above the
  match: `fv text find-bar` counts one more and the marked match is the same one.
- **Keys alone.** `ctrl-shift-d`, `f6`, `down`: the first line is picked.
- **A push.** Needs a pull request whose head you can move. Launch with a stand-in `gh`
  first on `PATH` that answers for one, with the repo's `origin` on github.com and its
  branch tracking the pull request's. Open Code, move the head the stand-in answers, wait
  45 s: `fv text panel` shows the new lines and counts.

## Gotchas

- On Windows the stand-in must be a `gh.exe`: a `.cmd` is not found by every caller.
- A Server from before this answers no revision, and there Changes follow only its
  Thread's own agent.
