# Side chat

A tab of the Panel that asks a fork of the Thread's agent quick questions and leaves the
Thread as it is. What its agent asks (an approval, a question) shows in the tab and is
answered there. While the keyboard is in the side chat, its keys act on the side chat's
agent alone.

## Sub-features

- `side-chat-ask` a question goes to the fork; the Thread's chat does not change.
- `side-chat-decision` an approval shows in the tab, and its buttons and keys answer it.
- `side-chat-escape` Escape stops the side chat's agent, never the Thread's.
- `side-chat-composer` its Composer is the Thread's: model, mode, attachments, `/` menu, Stop.
- `side-chat-kept` closing its tab keeps the chat; `+` `s` brings the last one closed back. Delete ends it. A restart keeps the chats and their tabs.
- `side-chat-aside` `Ask in side chat`, beside Cite on selected text, puts the passage in its Composer.
- `side-chat-parked` parking the Thread keeps its Panel and its side chats; deleting it, open or parked, deletes them.
- `side-chat-mode` a new side chat shows its Thread's permission mode before its first turn, starts in it, and `shift-tab` changes it.
- `side-chat-hidden` while its tab is hidden, a request marks the Thread's nav row, parked or not; the row, `cmd-d` and the alert, which names the Thread, open the tab.
- `side-chat-links` a link or a file in its answer opens on the Panel it is drawn in, its Thread's; `View live output` opens the list under its own line.

## How to get to it (user POV)

- The Panel's `+` menu, then `Side chat` (`s`).
- Text selected in the Thread's chat, then `Ask in side chat`.
- In its line: `enter` or `cmd-enter` sends, `escape` stops its agent, `cmd-w` closes its tab.
- On a waiting request: `Allow once` and `Deny`, `1` to `3`, `cmd-enter`, `cmd-.`.

## Driving it with fv

Preconditions: a run launched with `--operator-home` where `claude` is signed in there,
and Thread `1` with one finished turn (the core recipe in `SKILL.md`): an agent with no
turn has nothing to fork.

- **Open.** Show the Panel (`fv key cmd-alt-b`), `fv click --selector panel-plus`, `fv key s`. `side-chat-empty` shows while the agent forks, then `start-hero` inside `side-chat`.
- **Decision.** `fv type "Use the Bash tool to run: touch side.txt . Do nothing else."`, `fv key enter`, then wait until `fv cli -- thread get 2` says `blocked` (the fork is Thread `2` in a fresh run). `fv find decision-head` lies inside `fv find side-chat`. `fv shot side-chat-approval`. `fv key 1`: the card goes and `repo/side.txt` exists.
- **Kept.** Type part of a question, `fv key cmd-w`, then `panel-plus` and `s`: the same words and the typed part are back, and `fv cli -- thread list` counts no new Thread.
- **Parked.** With the side chat answered, park the Thread (the row's archive mark) and press its row in Parked: the Panel, its tabs and the chat are back. Park it again and delete it from the row's menu: `ls` of the Store's threads directory holds neither `1` nor `2`, and a restart lists no `New thread`.
- **Mode.** `fv key shift-tab` in the Thread to `Plan`, then open a side chat: its Composer says `Plan` before its first turn.
- **Aside.** Drag over words of the Thread's answer; `fv find selection-reply-aside`, then `fv click --selector selection-reply-aside`: the side chat opens with a quote chip.
- **Hidden.** Ask for another tool, then hide the Panel (`fv key cmd-alt-b`). `fv shot side-chat-hidden`: the Thread's nav row has the amber dot. `fv key cmd-d`, or a press on the row, brings the Panel back on the side chat with its card. So does the row from another tab, and from another Thread.
- **Links.** Ask it to `Reply with exactly this Markdown and nothing else, no tools: [example](https://example.com/) is a page. Then a new paragraph: [README.md](README.md) is the file.` No selector names a link: `fv shot`, then press each by its place. The first: `fv find browser-toolbar`. The second, back on `panel-tab-SideChat-0`: `fv find files-row-0`. A file outside the Thread's checkout: `fv find panel-preview`, in a tab of its own. `panel.json` names no Panel for Thread `2`.
- **Live output.** Have it run a long command in the background, allow it, then `fv click --selector tool-background-live`: `background-tree-command` lies inside `side-chat`.
- **Menu.** On a waiting card, `fv click --selector request-more-2-<serial>`: `fv find decision-allow-menu` ends inside the window, at the Panel's default width and dragged to its least.
- **Escape.** Have the Thread run `sleep 45 && touch main.txt` (`fv cli -- agent prompt 1 "…"`) and the side chat `sleep 60 && touch side-late.txt`, and allow both (`fv cli -- decision answer`). With the keyboard in the side chat, `fv key escape`: `thread get 2` says `interrupted` and `thread get 1` still `working`. `main.txt` comes, `side-late.txt` never does.

## Gotchas

- The fork is a Thread of the Server that no window lists: `decision list` names it by its own id, not by the Thread's.
- Give the side chat a command for a long turn, not a long text: a debug build draws a reply of thousands of lines so slowly that `fv` times out.
