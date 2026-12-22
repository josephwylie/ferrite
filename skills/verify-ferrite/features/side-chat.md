# Side chat

A tab of the Panel that asks a fork of the Thread's agent quick questions and leaves the
Thread as it is. What its agent asks (an approval, a question) shows in the tab and is
answered there. While the keyboard is in the side chat, its keys act on the side chat's
agent alone.

## Sub-features

- `side-chat-ask` a question goes to the fork; the Thread's chat does not change.
- `side-chat-decision` an approval shows in the tab, and its buttons and keys answer it.
- `side-chat-escape` Escape stops the side chat's agent, never the Thread's.
- `side-chat-alert` the alert of a request asked while the tab is hidden opens the tab.

## How to get to it (user POV)

- The Panel's `+` menu, then `Side chat` (`s`).
- In its line: `enter` or `cmd-enter` sends, `escape` stops its agent, `cmd-w` closes it.
- On a waiting request: `Allow once` and `Deny`, `1` to `3`, `cmd-enter`, `cmd-.`.

## Driving it with fv

Preconditions: a run launched with `--operator-home` where `claude` is signed in there,
and Thread `1` with one finished turn (the core recipe in `SKILL.md`): an agent with no
turn has nothing to fork.

- **Open.** Show the Panel (`fv key cmd-alt-b`), `fv click --selector panel-plus`, `fv key s`. `fv find side-chat-composer` answers; `fv focus` names `SideChat`.
- **Decision.** `fv type "Use the Bash tool to run: touch side.txt . Do nothing else."`, `fv key enter`, then wait for `fv find approval-prompt`. Its bounds lie inside `fv find side-chat`. `fv shot side-chat-approval`. `fv key 1`: the card goes and `repo/side.txt` exists.
- **Escape.** Start a long turn on the Thread (`fv cli -- agent prompt 1 "Use the Bash tool to run: sleep 60"`, allowed), then press in the side chat (`fv click --selector side-chat-composer`) and `fv key escape`. `fv cli -- thread get 1` still says the Thread works. Ask the side chat something long and press `escape`: its turn stops and the Thread's goes on.
- **Alert.** Ask the side chat for a tool, hide the Panel (`fv key cmd-alt-b`), and press the toast that rises: the Panel comes back on the side chat with its card.

## Gotchas

- The fork is a Thread of the Server that no window lists: `decision list` names it by its own id, not by the Thread's.
