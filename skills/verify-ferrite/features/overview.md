# Overview

The Panel's first tab: what needs the operator in this Thread. Its groups, top to bottom,
are Changes with the pull request, Servers, Background tasks, and the MCP servers' line.
A group with nothing to say is not drawn. The machine, folder, branch and context are the
details card's.

## Sub-features

- `overview-changes` the lines edited and the pull request; each opens its Surface.
- `overview-servers` a row per port the Thread's agent has something listening on. A
  press opens it in the Thread's Browser. On another machine's Thread the row names the
  machine and opens nothing.
- `overview-background` a row per piece of running work, its Stop always drawn. The row
  says `Stopping...` or why it could not stop.
- `overview-mcp` one line however many MCP servers there are, with how many need auth or
  failed. A press lists them.
- `overview-empty` with none of these, `No changes yet`.

## How to get to it (user POV)

- `cmd-alt-b` opens the Panel on it. `+` then `o` brings the tab back.

## Driving it with fv

Preconditions:

- `fv launch --operator-home` (a signed-in agent). One haiku Thread started with `--focus`,
  the Panel open.

- **Empty.** Before any prompt, `fv text panel-sections` is `No changes yet`, or the MCP
  line alone once the Session has said its servers.
- **Server and background work.** Prompt: `Run python -m http.server 5187 in the
  background and end your turn.` If it asks to run it, `fv key ctrl-enter` allows it.
  Within a few seconds `fv find panel-server-5187` and `fv find panel-background-0`
  answer, the server above.
- **Stop.** `fv click --selector panel-background-0` opens Background; back on the
  Overview, a click 18px in from the row's right end stops the work, and both rows go. `fv click`
  takes whole-number `--x` and `--y`.
- **Changes.** Prompt an edit of `a.rs`: `panel-changes` stands over the rest.
- **MCP.** `fv click --selector panel-mcp` lists `panel-mcp-0` and on; again folds them.

## Gotchas

- Servers are read every three seconds, and only while the Overview shows.
- A server the operator starts in a Terminal is not the agent's, so it is not listed.
- Port 8765 is reserved on some Windows machines; the prompt uses 5187.
- An MCP server that itself listens on a port is listed as a server.
