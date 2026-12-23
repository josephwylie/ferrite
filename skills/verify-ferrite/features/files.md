# Files

The Files Surface in the Panel shows the Thread's folder as a tree, with each opened
file in its own tab above the editor. One row under the Panel's tabs (`files-head`) names
the open file and holds its buttons. Its file tabs are stops in the Panel's keyboard
row with the Panel's own tabs, so the keyboard moves along them, shows one and closes
one.

## Sub-features

- `files-open` double-clicking a tree row opens that file in a tab and shows it.
- `files-tab-keys` F6 enters the Panel's keyboard row. Left, right, home and end move
  along it. Enter shows the file tab the keyboard is on.
- `files-tab-close` delete, backspace or `cmd-w` close the file tab the keyboard is on.
  The keyboard moves to the tab that takes its place, or to the Files tab once the last
  file tab closes.
- `files-tab-keep` closing a tab that is not the shown one leaves the shown file shown,
  whichever side the closed tab was on.
- `files-search` `?words` in the filter lists the lines of the Thread's folder that
  match, as `name:line` and the line. A click or enter opens the file at that line, and
  only that match's row is highlighted.
- `files-no-match` a filter or a search that finds nothing says `No matches` in the tree.
- `files-tab-row` the shown file's tab stays whole in its row, with a whole tab at the
  row's start, however the row's width changes: the window, the Panel's edge, the tree,
  maximize and back. The Panel's own tabs do the same.
- `files-tree-width` the tree's right edge drags its width, one width for every Thread,
  kept in `files.json`. A double click puts it back.
- `files-head` the open file's name and, as buttons, Show changes, source or rendered,
  word wrap, copy contents, the tree and the Files menu.
- `files-cite` text selected in the open file offers Cite, which puts it in the
  Composer as a quote headed `path:lines`. `cmd-shift-l` does the same.
- `files-table` a `.csv` or `.tsv` file reads as a table, its first row the head. A cell
  longer than the widest column wraps; a longer heading is cut, with the rest on hover.
- `files-pdf` a PDF shows its pages in one column, on Windows and macOS. On Linux, and in
  a Thread on another machine, it is a note. A page far taller than wide is drawn in
  pieces. After the Panel's width changes, the pages stretch and are drawn again once it
  stands. One that needs a password says so.
- `files-paging` page up and down, home and end scroll a PDF, a table and rendered
  Markdown once it has been pressed. From the file tabs, page up and down scroll it too.
- `files-follow` an open file, rendered or source, shows what the disk holds after a turn
  ends, and after Files is brought forward again. Unsaved edits are kept.

## How to get to it (user POV)

- `cmd-shift-f`, or the Files tool in the title bar, opens the Files Surface.
- Double-click a file in the tree. Its tab appears above the editor.
- F6 puts the keyboard on the Panel's row, at the stop it last had, else on the shown
  Surface's tab.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`. Add `a.rs` (`fn main() {}`) to
  `/tmp/fv-$FV_RUN/repo` and commit it before the Thread starts. One haiku Thread
  started with `--focus`. No prompt is needed.

- **Open two tabs.** `fv key ctrl-shift-f`, then
  `fv click --selector files-row-0 --double` (`a.rs`) and
  `fv click --selector files-row-1 --double` (`README.md`). `fv find files-tab-0` and
  `files-tab-1` answer bounds. Here `a.rs` is 64 wide and `README.md` 121.
- **Which file is shown.** `files-show-source` is drawn only while a rendered file
  (Markdown or `.txt`) is shown. With `a.rs` and `README.md` it tells the two apart:
  drawn means `README.md`, `nothing drawn` means `a.rs`. `files-prose` cannot tell
  them apart if both files are `.txt`, because `.txt` renders as prose too.
- **The row's order.** It is the order the Panel draws: the Panel's Surface tabs
  (`Overview`, `Files`, …), then `+`, then maximize, then the file tabs, left to
  right. With Overview and Files open and two file tabs, the row is
  `Overview, Files, +, maximize, file 0, file 1`. Home goes to `Overview`, not to a
  file tab, and end goes to the last file tab.
- **Show with Enter.** `fv key f6 end left enter`: the keyboard enters at the Files
  tab, end goes to `README.md`, left to `a.rs`, and enter shows it
  (`files-show-source` is no longer drawn). Then `fv key right enter`:
  `files-show-source` is drawn again.
- **Close with the keyboard.** `fv key left delete`: `files-tab-1` is gone and the one
  tab left is 121 wide, `README.md`. `backspace` does the same. `ctrl-w` (`cmd-w` on
  macOS) closes the file tab the keyboard is on, not the Thread.
- **Close a tab beside the shown one.** With `a.rs`, `b.rs`, `c.rs` and `d.rs` open and
  `c.rs` shown, `fv click --selector files-tab-close-0`: the shot still shows `c.rs`.
- **Filter.** `files-filter` is always drawn. `fv key ctrl-p` puts the keyboard in it,
  and escape empties it.
- **Search.** `fv key ctrl-p`, `fv type "?println"`: `files-row-0` reads
  `a.rs:<line>` and the line from just before the match, the match in bold. `fv key enter` opens `a.rs` with the caret on that line.
- **No match.** `fv type "zzzz"` in the filter: `fv text files-tree-note` reads `No matches`.
- **The tab row.** Open ten files, show the last, then narrow the window or press
  `files-toggle-tree`: `fv find files-tab-9` stays inside the bounds of `files-tabs`.
- **Drag the tree.** `fv drag --from-selector files-tree-edge --to-x 1200 --to-y 400`:
  `fv find files-tree-column` answers the new width.
- **The row.** `fv click --selector files-wrap`, `files-copy`, `files-toggle-tree`,
  `files-more`. `files-show-source` and `files-show-rendered` are icons, for Markdown and
  `.txt`. Check wrap with a line longer than the editor.
- **Cite.** `fv drag` from one `editor-line-<n>` (from 0) to another, then
  `fv click --selector files-cite`: the Composer holds the quote.
- **CSV.** Open one: `files-table-head` and `files-table-row-0` are drawn, and
  `files-show-source` swaps in the editor.
- **PDF.** Open one: `files-pdf-page-0` is drawn; take a shot, since the page is an image.
  Write `broken` over it and open it again: `files-unshown` reads
  `This PDF could not be read`. A tall page's second piece is `files-pdf-page-0-1`.
- **Follow the disk.** Open `README.md`, write the file outside Ferrite, then leave Files
  and come back (`fv click` on the Overview tab, `fv key ctrl-shift-f`), or let the
  Thread's agent finish a turn. `fv text files-prose` reads the new text.
- **Delete on a Panel tab closes the Surface.** `f6 home right delete` with a fresh
  row lands on `Files` (home is `Overview`, right is `Files`) and closes the whole
  Files Surface. Delete on `+` or maximize does nothing. To reach a file tab from
  home, press right past `Files`, `+` and maximize.

## Gotchas

- Linux has no screenshots, and nothing in the window reads out which stop holds the
  keyboard. Prove each step by what it changes: which file shows
  (`files-show-source`), which tabs are drawn, and their widths.
- A pointer press on a file tab shows that file, but the keyboard stays where it was,
  as it does for every Panel stop. Keys pressed after the click do not reach the tab,
  and `fv key delete` answers `unhandled: ["delete"]`. Use F6 to bring the keyboard to
  the row.
- F6 returns to the stop the keyboard last had in that Thread's Panel, so after a
  close it lands on the tab that took the closed one's place, not on the Files tab.
- Tree rows are sorted without regard to case: `a.rs` comes before `README.md`.
