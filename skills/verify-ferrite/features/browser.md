# Browser

The Panel's Browser shows the Thread's web pages, shared with its agent. One row holds
Back, Forward, Reload, the address, annotate and a `⋯` menu. While the page, the address
or the find bar has the keyboard, a browser's keys act on the page and never on Ferrite.

## Sub-features

- `browser-row` Back and Forward are live only when there is a page to go to. The zoom
  shows only while it is not 100%, and a press resets it.
- `browser-keys` `cmd-[` `cmd-]` `cmd-r` `cmd-l` `cmd-t` `cmd-w` `cmd-f` `cmd-=` `cmd--`
  `cmd-0` and the developer tools (`cmd-alt-i`, `f12`) are the Browser's. The page gets
  everything it types and edits with. `f6` leaves the Browser. From the address, the find bar
  and an empty tab, `cmd-enter`, `cmd-b`, `cmd-i` and `cmd-u` do nothing, and `tab` walks the row
  to the page.
- `browser-find` a bar over the page counts and steps. Escape, in its line or on its
  buttons, closes it and gives the page the keyboard.
- `browser-focus` the keyboard stays in the Browser when what had it goes: on the page, or on
  the address where there is none. Nothing typed there reaches the Composer.
- `browser-start` a tab with no page lists recent pages and the Thread's local servers.

## How to get to it (user POV)

- `+` in the Panel's tabs, then `b`; or a link in the transcript.

## Driving it with fv

Preconditions:

- Launch with `FERRITE_HEADLESS_PAGES=<absolute file>` in the environment. The headless
  window has no Chromium: with this it has stand-in pages, which load at once, draw a
  few coloured blocks and find every text three times. What each page is given is a line in the
  file. Without it the Browser says it is unavailable.
- Baseline run; one haiku Thread started with `--focus`. No prompt is needed.

- **Empty.** `fv key ctrl-alt-b`, `fv click --selector panel-plus`, `fv key b`. `fv find browser-start`; the
  address has the keyboard.
- **Open.** `fv type http://localhost:5173/one`, `fv key enter`. `fv find browser-page`.
  `fv type x`: the file has a `Key` line for `x`, so the page took the keyboard.
- **History.** `fv key ctrl-l`, type `http://localhost:5173/two`, `enter`, then `ctrl-[`
  and `ctrl-]`: `BrowserBack` and `BrowserForward` in the file, and the focused Thread is
  the same. `fv click --selector browser-back` does the same.
- **Find.** `ctrl-f`, type a word: `find-count` reads `1 of 3`. `enter` steps, moving
  the caret does not, `escape` closes.
- **Zoom.** `ctrl-=`: `fv text browser-zoom` is `110%`. Click it: gone.
- **New tab.** `ctrl-t`: `browser-recent-0` is the page last shown. Its × shows under the
  pointer and forgets it. `ctrl-w` closes the new tab, then the page, then the Browser.
- **Close at once.** On the only page, `fv key ctrl-t ctrl-w ctrl-w`: `browser-start` is there and
  `browser-notice` is not. The page's report crosses its close only now and then, so repeat it
  with the machine busy.
- **Focus.** Type a draft first, then give a page the keyboard. `ctrl-=`, `ctrl-l`, `tab` to
  `browser-zoom`, `enter`: `fv focus` says `browser-page`. The same after `enter` on
  `browser-cancel-new-tab` and on a `browser-close-tab-<n>`, and after a click on
  `browser-tab-<n>`. With no page left it says `browser-address`. `fv text composer-block`
  still reads the draft.
- **Long address.** Open one longer than the row, then `f6`: it fills the row in a shot.
- **Out.** `f6`, then `fv focus`: the page no longer has the keyboard.

## Gotchas

- The page itself, its scrolling, its find marks and the developer tools' window are real
  only in the packaged app: `scripts/probe-browser-window.py <ferrite> --provider claude
  --keys --output <dir>` opens a window, so run it in CI (`browser-window.yml`).
