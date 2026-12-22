# Changes

The Panel's Changes tab shows what differs in the Thread's checkout, file by file. While it
is in view it follows the checkout, whoever changed it. A pull request's Code shows the
same kind of diff of what was pushed, and follows the pull request's head.

## Sub-features

- `changes-follow` an edit or a commit made outside Ferrite shows within a few seconds,
  with no press.
- `changes-pr-follow` a push to the open pull request shows in its Code within about half
  a minute, with no press.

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
- **A push.** Needs a pull request whose head you can move. Launch with a stand-in `gh`
  first on `PATH` that answers for one, with the repo's `origin` on github.com and its
  branch tracking the pull request's. Open Code, move the head the stand-in answers, wait
  45 s: `fv text panel` shows the new lines and counts.

## Gotchas

- On Windows the stand-in must be a `gh.exe`: a `.cmd` is not found by every caller.
- A Server from before this answers no revision, and there Changes follow only its
  Thread's own agent.
