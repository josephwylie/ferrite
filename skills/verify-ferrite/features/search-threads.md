# Search across past Threads

The palette (`cmd-k`) lists messages from every Thread, open, parked or archived, that
say the words typed. Enter on one opens its Thread at that message, with the words marked.

## Sub-features

- `search-rows` at two characters, a `Messages` section follows the palette's own rows:
  who said it (a bubble for you, a bot for the agent), the Thread, the words, the age.
- `search-place` late answers move no row above them and never the cursor.
- `search-count` the section's heading says how many matched when not all are listed.
- `search-jump` Enter or a click opens the Thread at the message, its words marked.
- `search-far` a message above what the transcript draws is shown with what stood round
  it, and `Earlier messages aren't shown here.` and `Later messages aren't shown here.`
  at its ends.
- `search-back` the scroll-to-end pill, End or a sent prompt goes back to the live end.
- `search-none` nothing found reads `No matches`.

## How to get to it (user POV)

- `cmd-k`, then type two characters or more. The words may stand apart in a message;
  messages that say them together come first, then the newest.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`. For a jump far back a Thread needs more than 200
  Blocks: stop the app, write a log of a few hundred turns into the run's Store as
  `threads/<id>/log.jsonl`, and start it again. No agent is needed to read it.

- **Rows.** `fv key cmd-k`, `fv type "harbour gate"`: `fv find palette-section-messages`
  is drawn below the last of the palette's own rows. `fv text palette-row-N` reads one,
  counted from the palette's first.
- **Jump.** `fv key enter` with only messages listed, else `fv key down` to one. The
  marked words are in view in `fv shot`.
- **Far.** The same on a message hundreds of turns back: `scroll-to-end` is drawn.
  `fv click --selector scroll-to-end` shows the newest message.
- **Nothing.** `fv type "zzqx"`: `fv text palette-empty` reads `No matches`.
- **By mouse.** `fv click --selector palette-row-N` on a message's row does as Enter.

## Gotchas

- One letter is a status filter (`b`, `w`, `i`, `d`) or a short search of Threads; it
  lists no messages. Neither do the palette's other tabs.
- The first search after a start reads every log. `palette-searching` shows only when an
  answer takes longer than a moment.
- Words an agent wrote inside markup it does not draw, such as a link's address, are found
  but not marked: the message's top is brought into view.
