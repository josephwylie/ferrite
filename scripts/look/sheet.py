#!/usr/bin/env python3
"""Side-by-side sheets of prototype and app screenshots, at full resolution.

  sheet.py pair PROTO.png APP.png OUT.png [--id ID] [--diff] [--crop x,y,w,h] [--zoom N]
  sheet.py batch PROTO_DIR APP_DIR OUT_DIR [--diff] [--crop x,y,w,h] [--zoom N]
  sheet.py index DIR

pair writes one sheet: prototype left, app right, a labelled header, and with --diff a third panel
that marks every pixel whose channels differ by more than 8/255. It prints the diff score.
batch pairs files by name (thread.png with thread.png), writes one sheet per state, scores.json and
index.html. index rebuilds index.html for the sheets already in DIR.

--crop takes CSS px of the 1440-wide window (the PNGs are 2x, so 2880 wide) and zooms the crop
with nearest-neighbour sampling, so every source pixel stays a hard-edged block. Nothing is ever
downscaled.

The score: `mean` is the mean absolute channel difference (0 to 255) and `changed` the share of
pixels whose largest channel difference exceeds 8.
"""
import argparse
import html
import json
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFont

CSS_WIDTH = 1440
THRESHOLD = 8
HEADER = 64
GAP = 8
INK = (236, 236, 236)
MUTED = (140, 140, 140)
BACK = (40, 0, 40)  # a colour neither screenshot uses, so the seams and padding stand out


def font(size):
    for path in ('/System/Library/Fonts/SFNSMono.ttf', '/System/Library/Fonts/Menlo.ttc'):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            pass
    return ImageFont.load_default(size=size)


def crop_box(spec, image):
    x, y, w, h = (float(v) for v in spec.split(','))
    s = image.width / CSS_WIDTH
    return tuple(round(v * s) for v in (x, y, x + w, y + h))


def prepare(path, crop, zoom):
    image = Image.open(path).convert('RGB')
    if crop:
        image = image.crop(crop_box(crop, image))
        if zoom > 1:
            image = image.resize((image.width * zoom, image.height * zoom), Image.NEAREST)
    return image


def default_zoom(crop, image_width):
    if not crop:
        return 1
    w = float(crop.split(',')[2]) * image_width / CSS_WIDTH
    return max(1, min(8, int(image_width // max(w, 1))))


def diff(a, b):
    """Returns (panel, score). Unchanged pixels show the prototype dimmed; changed ones show magenta."""
    w, h = max(a.width, b.width), max(a.height, b.height)
    pa, pb = Image.new('RGB', (w, h)), Image.new('RGB', (w, h))
    pa.paste(a)
    pb.paste(b)
    d = ImageChops.difference(pa, pb)
    r, g, bl = d.split()
    worst = ImageChops.lighter(ImageChops.lighter(r, g), bl)
    mask = worst.point(lambda v: 255 if v > THRESHOLD else 0)
    changed = mask.histogram()[255] / (w * h)
    mean = sum(sum(i * n for i, n in enumerate(ch.histogram())) for ch in (r, g, bl)) / (3 * w * h)
    panel = Image.blend(pa.convert('L').convert('RGB'), Image.new('RGB', (w, h)), 0.7)
    panel.paste(Image.new('RGB', (w, h), (255, 0, 200)), mask=mask)
    return panel, {'mean': round(mean, 3), 'changed': round(changed, 5)}


def make_sheet(proto, app, out, state_id, with_diff, crop=None, zoom=None):
    zoom = zoom or default_zoom(crop, Image.open(proto).width)
    a, b = prepare(proto, crop, zoom), prepare(app, crop, zoom)
    panels = [('PROTOTYPE', a), ('APP', b)]
    panel, score = diff(a, b)
    if with_diff:
        panels.append(('DIFF  >%d/255 in magenta' % THRESHOLD, panel))
    w, h = max(p.width for _, p in panels), max(p.height for _, p in panels)
    sheet = Image.new('RGB', (w * len(panels) + GAP * (len(panels) - 1), h + HEADER), BACK)
    draw = ImageDraw.Draw(sheet)
    big, small = font(30), font(22)
    note = '' if a.size == b.size else f'   SIZE MISMATCH prototype {a.size[0]}x{a.size[1]} app {b.size[0]}x{b.size[1]}'
    for i, (label, image) in enumerate(panels):
        x = i * (w + GAP)
        sheet.paste(image, (x, HEADER))
        draw.text((x + 16, 14), f'{label}  {state_id}', font=big, fill=INK)
    detail = f'mean {score["mean"]}  changed {score["changed"] * 100:.2f}%'
    if crop:
        detail += f'  crop {crop} css px  zoom {zoom}x'
    draw.text((sheet.width - 16, 20), detail + note, font=small, fill=MUTED, anchor='ra')
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    sheet.save(out, optimize=False, compress_level=3)
    return score


def write_index(directory):
    directory = Path(directory)
    scores = {}
    if (directory / 'scores.json').exists():
        scores = json.loads((directory / 'scores.json').read_text())
    sheets = sorted(p for p in directory.glob('*.png'))
    ranked = sorted(sheets, key=lambda p: -scores.get(p.stem, {}).get('changed', 0))
    rows = ''.join(
        f'<tr><td><a href="#{html.escape(p.stem)}">{html.escape(p.stem)}</a></td>'
        f'<td>{scores.get(p.stem, {}).get("changed", 0) * 100:.2f}%</td><td>{scores.get(p.stem, {}).get("mean", "")}</td></tr>'
        for p in ranked)
    figures = ''.join(
        f'<section id="{html.escape(p.stem)}"><h2>{html.escape(p.stem)}</h2>'
        f'<a href="{html.escape(p.name)}"><img src="{html.escape(p.name)}" loading="lazy"></a></section>'
        for p in sheets)
    (directory / 'index.html').write_text(f'''<!doctype html><meta charset="utf-8"><title>Look sheets</title>
<style>body{{background:#111;color:#ddd;font:14px -apple-system,sans-serif;margin:24px}}table{{border-collapse:collapse}}
td,th{{padding:4px 16px 4px 0;text-align:left}}a{{color:#9db1fb}}img{{width:100%;image-rendering:pixelated;border:1px solid #333}}
section{{margin:32px 0}}h2{{font-size:16px}}</style>
<h1>Look sheets</h1><p>{len(sheets)} sheets. Click a sheet to open it at full resolution. Ranked by share of changed pixels.</p>
<table><tr><th>state</th><th>changed</th><th>mean</th></tr>{rows}</table>{figures}''')
    return directory / 'index.html'


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest='cmd', required=True)
    for name, positional in (('pair', ('proto', 'app', 'out')), ('batch', ('proto_dir', 'app_dir', 'out_dir'))):
        p = sub.add_parser(name)
        for arg in positional:
            p.add_argument(arg)
        p.add_argument('--diff', action='store_true')
        p.add_argument('--crop')
        p.add_argument('--zoom', type=int)
        if name == 'pair':
            p.add_argument('--id')
    sub.add_parser('index').add_argument('dir')
    a = ap.parse_args()

    if a.cmd == 'pair':
        score = make_sheet(a.proto, a.app, a.out, a.id or Path(a.proto).stem, a.diff, a.crop, a.zoom)
        print(json.dumps({'sheet': a.out, **score}))
    elif a.cmd == 'batch':
        out = Path(a.out_dir)
        scores = {}
        app_dir = Path(a.app_dir)
        for proto in sorted(Path(a.proto_dir).glob('*.png')):
            app = app_dir / proto.name
            if not app.exists():
                print(f'skip {proto.stem}: no {app}', file=sys.stderr)
                continue
            scores[proto.stem] = make_sheet(proto, app, out / proto.name, proto.stem, a.diff, a.crop, a.zoom)
            print(f'{proto.stem}: changed {scores[proto.stem]["changed"] * 100:.2f}% mean {scores[proto.stem]["mean"]}')
        out.mkdir(parents=True, exist_ok=True)
        (out / 'scores.json').write_text(json.dumps(scores, indent=1))
        print(write_index(out))
    else:
        print(write_index(a.dir))


if __name__ == '__main__':
    main()
