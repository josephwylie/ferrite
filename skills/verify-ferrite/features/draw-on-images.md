# Drawing on images

An image waiting in a draft has a pencil on its chip. It opens the image under drawing tools
(pen, line, arrow, shapes, steps, text). Done puts the marks into the copy the agent is
sent; the pencil opens the same marks again until the prompt goes.

## Sub-features

- `draw-open` the pencil opens the image under the tools.
- `draw-marks` arrows, shapes and typed labels, each undone with `cmd-z` (`ctrl-z` on Windows).
- `draw-sent` the file the agent receives has the marks, at the image's own size.
- `draw-again` the pencil opens the marks made before; none left puts the original back.
- `draw-many` each image of a draft is drawn on apart from the others.

## How to get to it (user POV)

- The pencil on an image's chip over the Composer.

## Driving it with fv

Preconditions:

- `fv launch --operator-home`; `fv doctor` all `ok`. A PNG in the Project's folder. One haiku
  Thread started with `--focus` and `--args=--permission-mode --args=bypassPermissions`.

- **Attach.** `fv key ctrl-shift-f`, right-click the image's row
  (`fv click --selector files-row-0 --right`) and click `context-menu-row-0`; `tray-image-0`
  is drawn.
- **Draw.** `fv click --selector tray-image-0-draw`; `image-drawing` is drawn. Click
  `annotation-tool-Arrow`, then `fv drag` across the picture. Click `annotation-tool-Text`,
  click the picture, `fv type` a label, `fv key enter`. Shoot.
- **Done.** Click `image-drawing-done`; the sheet goes and the chip's picture has the marks.
- **Again.** The pencil opens on both marks; `fv key cmd-z` takes the label off, then
  `image-drawing-cancel` leaves the draft as it was.
- **Sent.** Send "What does the label drawn on this image say?" The agent quotes the label.
  Its file is the path in the Thread's log: open it and see the marks, and check its size
  against the original's.

## Gotchas

- An image under 640 pixels on its longer side is sent enlarged by a whole factor, or marks on
  it could not be read.
- Enter is Done, but in a label it ends the label.
- Done with the label still in its field keeps the label.
- A photo stored on its side is drawn on and sent upright.
- SVG, TIFF and HEIC images have no pencil.
