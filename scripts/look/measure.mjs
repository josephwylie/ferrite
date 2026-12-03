#!/usr/bin/env node
// Measures the look prototype from computed styles in headless Chromium and writes
// docs/design/look/measured.json and measured.md. Every state in states.json is visited.
// usage: node scripts/look/measure.mjs [--only id,id] [--raw <dir>]
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { STATES, PROTOTYPE, REPO, launch, openState, freeze } from './lib.mjs';
import { COMPONENTS, LANDMARKS, ROW_TYPES, HOVERS, PRESSES } from './components.mjs';
import { SHEET_CHECKS } from './sheet-checks.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const OUT_JSON = join(REPO, 'docs/design/look/measured.json');
const OUT_MD = join(REPO, 'docs/design/look/measured.md');
const { values: args } = parseArgs({ options: { only: { type: 'string' }, raw: { type: 'string' } } });
const only = args.only?.split(',');

// ---------- colour ----------
const r3 = n => Math.round(n * 1000) / 1000;
const px = n => String(Math.round(n * 100) / 100);
const srgbGamma = c => (c <= 0.0031308 ? 12.92 * c : 1.055 * Math.pow(c, 1 / 2.4) - 0.055);
function oklabToSrgb(L, a, b) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s].map(srgbGamma);
}
const COLOR_RE = /#[0-9a-f]{3,8}\b|(?:rgba?|color|oklab|oklch|hsla?)\([^()]*\)/gi;
function parseColor(str) {
  str = str.trim();
  if (str === 'transparent') return { r: 0, g: 0, b: 0, a: 0 };
  let m;
  if ((m = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(str))) {
    const n = parseInt(m[1], 16);
    return { r: (n >> 16) / 255, g: ((n >> 8) & 255) / 255, b: (n & 255) / 255, a: m[2] ? parseInt(m[2], 16) / 255 : 1 };
  }
  if ((m = /^#([0-9a-f])([0-9a-f])([0-9a-f])$/i.exec(str)))
    return { r: parseInt(m[1] + m[1], 16) / 255, g: parseInt(m[2] + m[2], 16) / 255, b: parseInt(m[3] + m[3], 16) / 255, a: 1 };
  if (!(m = /^(rgba?|color|oklab|oklch)\(([^)]*)\)$/i.exec(str))) return null;
  const fn = m[1].toLowerCase();
  const [main, alpha] = m[2].includes('/') ? m[2].split('/') : [m[2], null];
  let parts = main.replace(/,/g, ' ').trim().split(/\s+/);
  let a = alpha != null ? alpha.trim() : (fn === 'rgba' || (fn === 'rgb' && parts.length === 4)) ? parts[3] : '1';
  a = a.endsWith('%') ? parseFloat(a) / 100 : parseFloat(a);
  const num = v => (v.endsWith('%') ? parseFloat(v) / 100 : parseFloat(v));
  if (fn === 'rgb' || fn === 'rgba') return { r: num(parts[0]) / (parts[0].endsWith('%') ? 1 : 255), g: num(parts[1]) / (parts[1].endsWith('%') ? 1 : 255), b: num(parts[2]) / (parts[2].endsWith('%') ? 1 : 255), a };
  if (fn === 'color') { if (parts[0] !== 'srgb') return null; parts = parts.slice(1); return { r: num(parts[0]), g: num(parts[1]), b: num(parts[2]), a }; }
  if (fn === 'oklab') { const [r, g, b] = oklabToSrgb(num(parts[0]), parseFloat(parts[1]), parseFloat(parts[2])); return { r, g, b, a }; }
  if (fn === 'oklch') { const h = (parseFloat(parts[2]) * Math.PI) / 180, C = parseFloat(parts[1]); const [r, g, b] = oklabToSrgb(num(parts[0]), C * Math.cos(h), C * Math.sin(h)); return { r, g, b, a }; }
  return null;
}
const c255 = v => Math.max(0, Math.min(255, Math.round(v * 255)));
const hex2 = v => c255(v).toString(16).padStart(2, '0');
function fmtColor(c) {
  if (!c) return null;
  return c.a >= 0.9995 ? `#${hex2(c.r)}${hex2(c.g)}${hex2(c.b)}` : `rgba(${c255(c.r)},${c255(c.g)},${c255(c.b)},${r3(c.a)})`;
}
const hex8 = c => `#${hex2(c.r)}${hex2(c.g)}${hex2(c.b)}${hex2(c.a)}`;
const normColor = s => fmtColor(parseColor(s));

function splitTop(s) { // split on commas outside parentheses
  const out = []; let depth = 0, cur = '';
  for (const ch of s) {
    if (ch === '(') depth++; else if (ch === ')') depth--;
    if (ch === ',' && !depth) { out.push(cur.trim()); cur = ''; } else cur += ch;
  }
  if (cur.trim()) out.push(cur.trim());
  return out;
}
function parseShadow(s) {
  if (!s || s === 'none') return [];
  return splitTop(s).map(layer => {
    const color = (layer.match(COLOR_RE) || ['rgba(0,0,0,0)'])[0];
    const nums = layer.replace(color, '').replace('inset', '').trim().split(/\s+/).filter(Boolean).map(parseFloat);
    const [x = 0, y = 0, blur = 0, spread = 0] = nums;
    return { inset: layer.includes('inset'), x, y, blur, spread, color: normColor(color) };
  });
}
const fmtShadow = layers => layers.map(l => `${l.inset ? 'inset ' : ''}${px(l.x)} ${px(l.y)} ${px(l.blur)} ${px(l.spread)} ${l.color}`).join(', ') || 'none';
const isRing = l => !l.x && !l.y && !l.blur && l.spread > 0 && l.spread <= 1.5;

// ---------- in-page collection ----------
const PROPS = ['color', 'backgroundColor', 'backgroundImage', 'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth',
  'borderTopColor', 'borderRightColor', 'borderBottomColor', 'borderLeftColor', 'borderTopStyle', 'borderRightStyle', 'borderBottomStyle', 'borderLeftStyle',
  'boxShadow', 'borderTopLeftRadius', 'borderTopRightRadius', 'borderBottomRightRadius', 'borderBottomLeftRadius',
  'fontFamily', 'fontSize', 'fontWeight', 'lineHeight', 'letterSpacing', 'fontVariantNumeric', 'textTransform', 'fontStyle',
  'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'marginTop', 'marginRight', 'marginBottom', 'marginLeft',
  'rowGap', 'columnGap', 'flexDirection', 'display', 'alignSelf', 'opacity', 'backdropFilter', 'filter', 'transform', 'scale', 'rotate', 'translate',
  'transformOrigin', 'transitionProperty', 'transitionDuration', 'transitionTimingFunction', 'transitionDelay',
  'animationName', 'animationDuration', 'animationTimingFunction', 'animationDelay', 'animationIterationCount', 'animationFillMode',
  'maskImage', 'textDecorationLine', 'maxWidth', 'minHeight', 'zIndex', 'strokeWidth', 'visibility'];

function pageCollect({ components, landmarks, rowTypes, props }) {
  const compOf = el => { for (const [n, s] of components) if (el.matches(s)) return n; return null; };
  const desc = el => el ? el.tagName.toLowerCase() + [...el.classList].slice(0, 3).map(c => '.' + c).join('') + (el.id ? '#' + el.id : '') : null;
  const fullComp = el => {
    const own = compOf(el); if (own) return [own, true];
    for (let p = el.parentElement; p; p = p.parentElement) { const c = compOf(p); if (c) return [`${c} › ${desc(el)}`, false]; }
    return [desc(el), false];
  };
  const visible = el => { const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); return r.width > 0 && r.height > 0 && cs.visibility !== 'hidden'; };
  const box = el => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(v => Math.round(v * 100) / 100); };
  const opacityOf = el => { let o = 1; for (let p = el; p && p !== document.documentElement; p = p.parentElement) o *= +getComputedStyle(p).opacity; return o; };

  const elements = [];
  const fontSamples = [];
  for (const el of document.body.querySelectorAll('*')) {
    if (el.closest('.pbar') || el.ownerSVGElement || ['SCRIPT', 'STYLE', 'BR'].includes(el.tagName)) continue;
    if (!visible(el)) continue;
    const cs = getComputedStyle(el);
    const s = {}; for (const p of props) s[p] = cs[p];
    const text = [...el.childNodes].some(n => n.nodeType === 3 && n.textContent.trim());
    const [comp, own] = fullComp(el);
    elements.push({ comp, own, d: desc(el), r: box(el), t: text, o: opacityOf(el), s });
    if (text) {
      el.dataset.probeFont = String(fontSamples.length);
      fontSamples.push({ id: fontSamples.length, key: `${cs.fontFamily.split(',')[0].replace(/"/g, '')}|${cs.fontWeight}|${cs.fontStyle}`, comp });
    }
  }
  const firstVisible = sel => [...document.querySelectorAll(sel)].find(visible);
  const marks = {};
  for (const [name, sel] of Object.entries(landmarks)) { const el = firstVisible(sel); if (el) marks[name] = box(el); }
  const rows = {};
  for (const e of elements) if (e.own && rowTypes.includes(e.comp)) (rows[e.comp] ||= []).push(e.r);
  const canvases = [...document.querySelectorAll('canvas[data-f]')].map(c => {
    const cs = getComputedStyle(c);
    return { field: c.dataset.f, glyphPx: +c.dataset.s || 10, still: c.dataset.still !== undefined, in: desc(c.parentElement),
      opacity: opacityOf(c), visibility: cs.visibility, mask: cs.maskImage, box: box(c), pixels: [c.width, c.height] };
  }).filter(c => c.box[2] > 0);
  const animations = document.getAnimations().map(a => {
    const t = a.effect.getTiming(), kf = a.effect.getKeyframes(), target = a.effect.target;
    return { type: a.constructor.name, name: a.animationName || a.transitionProperty, target: desc(target), comp: target ? fullComp(target)[0] : null,
      duration: t.duration, delay: t.delay, iterations: t.iterations, fill: t.fill, easing: kf[0]?.easing && kf[0].easing !== 'linear' ? kf[0].easing : t.easing,
      keyframes: kf.map(k => Object.fromEntries(Object.entries(k).filter(([key]) => !['computedOffset', 'composite'].includes(key)))) };
  });
  return { elements, landmarks: marks, rows, canvases, animations, fontSamples };
}

function pageTokens() {
  // The Google Fonts sheet is cross-origin and unreadable; only the prototype's own sheet matters.
  const rules = [...document.styleSheets].flatMap(sheet => { try { return [...sheet.cssRules]; } catch { return []; } });
  const names = new Set();
  for (const rule of rules) if (rule.style) for (const p of rule.style) if (p.startsWith('--')) names.add(p);
  const cs = getComputedStyle(document.body);
  const probe = document.createElement('i'); document.body.append(probe);
  const out = {};
  for (const n of names) {
    const raw = cs.getPropertyValue(n).trim();
    let color = null, length = null;
    if (CSS.supports('color', raw)) { probe.style.color = raw; color = getComputedStyle(probe).color; }
    else if (CSS.supports('width', raw)) { probe.style.width = raw; length = raw; }
    out[n] = { raw, color, length };
  }
  probe.remove();
  const keyframes = {};
  for (const rule of rules)
    if (rule instanceof CSSKeyframesRule) keyframes[rule.name] = [...rule.cssRules].map(k => `${k.keyText} { ${k.style.cssText} }`);
  return { tokens: out, keyframes };
}

// Style rules whose selector (pseudo-classes and pseudo-elements stripped) matches something now.
function pageRuleHits() {
  const rules = [...document.styleSheets].flatMap(sheet => { try { return [...sheet.cssRules]; } catch { return []; } });
  const hits = {};
  for (const rule of rules) if (rule.selectorText) for (const sel of rule.selectorText.split(',')) {
    const bare = sel.replace(/::[a-z-]+|:(hover|active|focus|focus-visible)\b/g, '').trim() || '*';
    if (bare.startsWith('.pbar')) continue;
    let hit = false; try { hit = !!document.querySelector(bare); } catch {}
    hits[sel.trim()] = hit;
  }
  return hits;
}

// ---------- CDP helpers ----------
async function cdpFor(page) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('DOM.enable'); await cdp.send('CSS.enable');
  return cdp;
}
async function nodeId(cdp, selector) {
  const { root } = await cdp.send('DOM.getDocument', { depth: 0 });
  const { nodeId } = await cdp.send('DOM.querySelector', { nodeId: root.nodeId, selector });
  return nodeId || null;
}
// Asks Chromium which face drew each text element, then sums glyphs per requested family and weight.
// A system face under a web-font request is a fallback for glyphs the web font lacks.
async function resolvedFonts(cdp, samples, into) {
  const { root } = await cdp.send('DOM.getDocument', { depth: 0 });
  for (const s of samples) {
    const { nodeId } = await cdp.send('DOM.querySelector', { nodeId: root.nodeId, selector: `[data-probe-font="${s.id}"]` });
    if (!nodeId) continue;
    const { fonts } = await cdp.send('CSS.getPlatformFontsForNode', { nodeId });
    const entry = (into[s.key] ||= { faces: {}, fallbackIn: new Set() });
    for (const f of fonts) {
      const face = `${f.familyName} (${f.postScriptName || '?'}, ${f.isCustomFont ? 'web font' : 'system'})`;
      entry.faces[face] = (entry.faces[face] || 0) + f.glyphCount;
      if (!f.isCustomFont) entry.fallbackIn.add(s.comp);
    }
  }
}

// Reads the first visible match, optionally with a forced :hover or :active and its transitions finished.
async function probe(page, cdp, selector, pseudo) {
  const mark = await page.evaluate(sel => {
    const el = [...document.querySelectorAll(sel)].find(e => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; });
    if (!el) return false;
    document.querySelectorAll('[data-probe]').forEach(e => e.removeAttribute('data-probe'));
    el.dataset.probe = '1'; return true;
  }, selector);
  if (!mark) return null;
  const id = pseudo ? await nodeId(cdp, '[data-probe="1"]') : null;
  if (id) await cdp.send('CSS.forcePseudoState', { nodeId: id, forcedPseudoClasses: [pseudo] });
  const out = await page.evaluate(props => {
    const el = document.querySelector('[data-probe="1"]');
    el.getAnimations({ subtree: true }).forEach(a => { if (a.effect.getComputedTiming().iterations !== Infinity) a.finish(); });
    const cs = getComputedStyle(el), r = el.getBoundingClientRect();
    const s = {}; for (const p of props) s[p] = cs[p];
    const icon = el.querySelector('svg.i');
    return { rect: [r.x, r.y, r.width, r.height], s, iconColor: icon ? getComputedStyle(icon).color : null, viewBox: el.viewBox?.baseVal?.width || 0 };
  }, PROPS);
  if (id) await cdp.send('CSS.forcePseudoState', { nodeId: id, forcedPseudoClasses: [] });
  return out;
}

// ---------- facts ----------
const num = v => parseFloat(v) || 0;
function collapse4(t, r, b, l) {
  [t, r, b, l] = [t, r, b, l].map(px);
  if (t === r && r === b && b === l) return t;
  if (t === b && r === l) return `${t} ${r}`;
  if (r === l) return `${t} ${r} ${b}`;
  return `${t} ${r} ${b} ${l}`;
}
const padding = s => collapse4(num(s.paddingTop), num(s.paddingRight), num(s.paddingBottom), num(s.paddingLeft));
const margin = s => collapse4(num(s.marginTop), num(s.marginRight), num(s.marginBottom), num(s.marginLeft));
const gapOf = s => px(s.flexDirection.startsWith('column') ? num(s.rowGap) : num(s.columnGap));
const radius = s => collapse4(num(s.borderTopLeftRadius), num(s.borderTopRightRadius), num(s.borderBottomRightRadius), num(s.borderBottomLeftRadius));
const family = s => s.fontFamily.split(',')[0].replace(/"/g, '').trim();
const lh = s => (s.lineHeight === 'normal' ? 'normal' : px(num(s.lineHeight)));
const ringOf = s => { const l = parseShadow(s.boxShadow).find(isRing); return l ? `${l.inset ? 'inset ' : ''}${l.color}` : 'none'; };
const blurOf = s => (s.backdropFilter === 'none' ? 'none' : s.backdropFilter);
function transitionMs(s, prop) {
  const props = s.transitionProperty.split(',').map(x => x.trim()), durs = s.transitionDuration.split(',').map(x => x.trim());
  const i = props.findIndex(p => p === prop || p === 'all');
  return i < 0 ? 'none' : `${Math.round(num(durs[i % durs.length]) * (durs[i % durs.length].endsWith('ms') ? 1 : 1000))}ms`;
}
function fact(get, p) {
  const s = p.s, [, , w, h] = p.rect;
  const F = {
    h: () => px(h), w: () => px(w), wxh: () => `${px(w)}x${px(h)}`, 'inner-w': () => px(w - num(s.paddingLeft) - num(s.paddingRight)),
    family: () => family(s), weight: () => s.fontWeight, size: () => px(num(s.fontSize)), lh: () => lh(s),
    font: () => `${px(num(s.fontSize))}/${s.fontWeight}`, 'family+font': () => `${family(s)} ${px(num(s.fontSize))}/${s.fontWeight}`,
    'family+size': () => `${family(s)} ${px(num(s.fontSize))}`, 'size/lh': () => `${px(num(s.fontSize))}/${lh(s)}`,
    'family+size/lh': () => `${family(s)} ${px(num(s.fontSize))}/${lh(s)}`, 'font+lh': () => `${px(num(s.fontSize))}/${s.fontWeight}/${lh(s)}`,
    padding: () => padding(s), gap: () => gapOf(s), radius: () => radius(s),
    bg: () => normColor(s.backgroundColor), color: () => normColor(s.color), 'border-top-color': () => normColor(s.borderTopColor),
    ring: () => ringOf(s), shadow: () => fmtShadow(parseShadow(s.boxShadow)), blur: () => blurOf(s), 'bg+blur': () => `${normColor(s.backgroundColor)} ${blurOf(s)}`,
    maxw: () => (s.maxWidth.endsWith('px') ? px(num(s.maxWidth)) : s.maxWidth), 'margin-bottom': () => px(num(s.marginBottom)),
    'margin-top': () => px(num(s.marginTop)), 'padding-left': () => px(num(s.paddingLeft)), 'padding-bottom': () => px(num(s.paddingBottom)),
    'border-left': () => `${px(num(s.borderLeftWidth))} ${normColor(s.borderLeftColor)}`, 'border-bottom': () => `${px(num(s.borderBottomWidth))} ${normColor(s.borderBottomColor)}`,
    // As drawn: an SVG's stroke-width is in its viewBox's units, so it scales with the drawn width.
    stroke: () => px(num(s.strokeWidth) * (p.viewBox ? w / p.viewBox : 1)), 'align-self': () => s.alignSelf, scale: () => (s.scale === 'none' ? '1' : s.scale),
    box: () => (parseColor(s.backgroundColor).a === 0 && s.boxShadow === 'none' && !num(s.borderTopWidth) ? 'none' : 'boxed'),
  };
  if (get.startsWith('tdur:')) return transitionMs(s, get.slice(5));
  if (!F[get]) throw new Error(`unknown fact ${get}`);
  return F[get]();
}
// Token-wise comparison: colours within tolerance, numbers within .05, other words exactly.
function same(actual, expected, approx) {
  const tok = v => String(v).match(/#[0-9a-f]{3,8}\b|(?:rgba?|color|oklab|oklch)\([^()]*\)|[^\s,]+/gi) || [];
  const A = tok(actual), E = tok(expected);
  if (A.length !== E.length) return false;
  const tol = (approx ? 4 : 1.5) / 255;
  return A.every((a, i) => {
    const ca = parseColor(a), ce = parseColor(E[i]);
    if (ca && ce) return Math.abs(ca.r - ce.r) <= tol && Math.abs(ca.g - ce.g) <= tol && Math.abs(ca.b - ce.b) <= tol && Math.abs(ca.a - ce.a) <= 0.006;
    const na = parseFloat(a), ne = parseFloat(E[i]);
    if (!isNaN(na) && !isNaN(ne) && /^[-\d.]+(px|ms|%)?$/.test(a) && /^[-\d.]+(px|ms|%)?$/.test(E[i])) return Math.abs(na - ne) <= 0.01 && a.replace(/[-\d.]/g, '') === E[i].replace(/[-\d.]/g, '');
    return a === E[i];
  });
}

// ---------- motion sequences ----------
async function captureAnimations(page) {
  return page.evaluate(() => document.getAnimations().map(a => {
    const t = a.effect.getTiming(), kf = a.effect.getKeyframes(), el = a.effect.target;
    const d = el ? el.tagName.toLowerCase() + [...el.classList].slice(0, 3).map(c => '.' + c).join('') + (el.id ? '#' + el.id : '') : null;
    return { type: a.constructor.name, name: a.animationName || a.transitionProperty, target: d, duration: t.duration, delay: t.delay,
      iterations: t.iterations, easing: kf[0]?.easing && kf[0].easing !== 'linear' ? kf[0].easing : t.easing,
      keyframes: kf.map(k => Object.fromEntries(Object.entries(k).filter(([key]) => !['computedOffset', 'composite', 'easing'].includes(key)))) };
  }));
}
const byId = id => STATES.states.find(s => s.id === id);
async function motionSequences(browser) {
  const seq = {};
  const run = async (stateId, fn) => {
    const { page, context } = await openState(browser, byId(stateId));
    try { await fn(page); } finally { await context.close(); }
  };
  const at = async (page, name) => (seq[name] = await captureAnimations(page));
  const gone = (page, sel) => page.evaluate(s => !document.querySelector(s), sel);

  await run('thread', async page => {
    await page.locator('.cfoot [data-pop=attach]').click(); await at(page, 'menu open (#pop)');
    await page.mouse.click(700, 500); seq['menu close: removed at once'] = await gone(page, '#pop');
  });
  await run('launch', async page => {
    await page.keyboard.press('Enter'); await at(page, 'launch exit');
    let ms = 0;
    while (ms < 2000 && (await page.evaluate(() => S.screen)) === 'launch') { await page.clock.runFor(10); ms += 10; }
    seq['launch arrival ms'] = ms;
    await at(page, 'launch arrival');
  });
  {
    const { page, context } = await openState(browser, { id: 'live', query: { screen: 'live' }, steps: [] });
    await at(page, 'live: prompt sent');
    await page.clock.runFor(1500); await at(page, 'live: streaming');
    await page.clock.runFor(9750); await at(page, 'live: turn ends (fold)');
    await page.clock.runFor(2500); await at(page, 'live: answer and next steps');
    await context.close();
  }
  await run('thread', async page => {
    await page.locator('[data-go=draft]').click(); await at(page, 'screen switch (thread to new thread)');
  });
  await run('thread', async page => {
    await page.locator('[data-go=settings]').click(); await at(page, 'dialog open (settings)');
    await page.keyboard.press('Escape'); seq['dialog close: removed at once'] = await gone(page, '.veil');
  });
  await run('thread', async page => {
    await page.locator('.worked').click(); await at(page, 'fold chevron (worked for)');
  });
  await run('steps', async page => {
    await page.locator('.steps > .srow[data-step]:nth-child(1)').click(); await at(page, 'step chevron');
  });
  await run('cite-pill', async page => {
    await at(page, 'cite pill');
    await page.locator('#citepill').click(); await at(page, 'cite popover and chip in');
    await page.keyboard.press('Enter'); seq['cite popover close: removed at once'] = await gone(page, '#citepop');
    await page.locator('.cites [data-cite-x]').click(); await at(page, 'chip out');
  });
  await run('thread', async page => {
    await page.locator('[data-act=details]').click(); await at(page, 'details card open');
    await page.locator('[data-act=details]').click(); seq['details card close: removed at once'] = await gone(page, '.dcard');
  });
  await run('find', async page => { await at(page, 'find bar open'); });
  await run('attach', async page => {
    await page.locator('.cites.tray .chip.img').click(); await page.clock.runFor(50); await at(page, 'lightbox open');
    await page.waitForTimeout(400); await page.locator('.lb-veil').click({ force: true }); await at(page, 'lightbox close');
  });
  return seq;
}

// One row per README Motion row: which measured animation stands for it.
const ms = v => `${Math.round(v)}ms`;
const anim = (list, pred) => (list || []).find(pred);
const fmtAnim = a => (a ? `${ms(a.duration)} ${a.easing}${a.delay ? ` delay ${ms(a.delay)}` : ''} (${a.type === 'CSSTransition' ? 'transition ' : ''}${a.name} on ${a.target})` : 'none');
function motionRows(seq) {
  const L = seq['live: streaming'];
  return {
    'Streamed text': { in: anim(L, a => a.target?.startsWith('span.w')), out: null },
    'Prompt bubble arriving': { in: anim(seq['live: prompt sent'], a => a.name === 'bubble-in'), out: null },
    Chevron: { in: anim(seq['step chevron'], a => a.name === 'rotate'), out: null,
      also: `fold chevron on "Worked for": ${fmtAnim(anim(seq['fold chevron (worked for)'], a => a.name === 'rotate'))}` },
    Menus: { in: anim(seq['menu open (#pop)'], a => a.target?.includes('#pop')) || null, out: seq['menu close: removed at once'] ? 'removed at once' : '?' },
    Popovers: { in: anim(seq['cite pill'], a => a.target?.includes('citepill')), out: seq['cite popover close: removed at once'] ? 'removed at once' : '?',
      also: `cite popover: ${fmtAnim(anim(seq['cite popover and chip in'], a => a.target?.includes('citepop')))}; details card: ${fmtAnim(anim(seq['details card open'], a => a.target?.includes('dcard')))}; find bar: ${fmtAnim(anim(seq['find bar open'], a => a.target?.includes('find')))}` },
    Dialog: { in: anim(seq['dialog open (settings)'], a => /veil|sheet/.test(a.target || '')) || null, out: seq['dialog close: removed at once'] ? 'removed at once' : '?',
      also: `the pane behind it: ${fmtAnim(anim(seq['dialog open (settings)'], a => a.name === 'arrive'))}` },
    Chips: { in: anim(seq['cite popover and chip in'], a => a.name === 'chip-in'), out: anim(seq['chip out'], a => a.type === 'CSSTransition' && a.target?.includes('chip')) },
  };
}
function parseReadmeMotion() {
  const md = readFileSync(join(REPO, 'docs/design/look/README.md'), 'utf8');
  const sect = md.split('## Motion')[1].split('\n## ')[0];
  return sect.split('\n').filter(l => /^\| (?!What|---)/.test(l)).map(l => {
    const [what, timing] = l.split('|').slice(1, 3).map(x => x.trim());
    const durs = [...timing.matchAll(/(\d+)ms/g)].map(m => +m[1]);
    const easing = (/`([^`]+)`/.exec(timing) || [])[1] || (/linear/.test(timing) ? 'linear' : null);
    return { what, timing, in: durs[0], out: /out/.test(timing) ? durs[1] : null, easing };
  });
}
const normEase = e => (e || '').replace(/\s+/g, '').replace(/0\./g, '.');
function motionCheck(seq, cmenuAnim) {
  const rows = motionRows(seq);
  rows.Menus.also = `composer menus (/ @ $): ${fmtAnim(cmenuAnim)}`;
  return parseReadmeMotion().map(r => {
    const m = rows[r.what] || {};
    const inA = m.in, outA = m.out;
    const inMs = inA ? inA.duration : 0;
    const outMs = typeof outA === 'object' && outA ? outA.duration : 0;
    const okIn = r.in === inMs && (!r.easing || normEase(r.easing) === normEase(inA?.easing));
    const okOut = r.out == null || r.out === outMs;
    return { what: r.what, readme: r.timing, measuredIn: inA ? fmtAnim(inA) : 'none: appears at once',
      measuredOut: outA == null ? '-' : typeof outA === 'string' ? `${outA} (0ms)` : fmtAnim(outA), also: m.also || '', match: okIn && okOut };
  });
}

// ---------- aggregation ----------
// The tokens and map screens document the prototype; they are not Ferrite surfaces, so they stay out of the token tables.
const DOC_STATES = ['tokens', 'map'];
function aggregate(states) {
  const colors = new Map(), exact = new Map(), type = new Map(), radii = new Map(), hair = new Map(), shadows = new Map(), glass = new Map();
  const comps = new Map(), spacing = new Map(), transitions = new Map(), animations = new Map();
  const add = (m, k, v) => { if (!m.has(k)) m.set(k, new Map()); const s = m.get(k); s.set(v, (s.get(v) || 0) + 1); };
  for (const [sid, st] of Object.entries(states)) if (!DOC_STATES.includes(sid)) for (const e of st.elements) {
    if (e.comp.startsWith('doc page') || e.comp.startsWith('art canvas')) continue;
    const s = e.s, base = e.comp.split(' › ')[0];
    const useColor = (prop, value) => { const c = parseColor(value); if (c && c.a > 0) { add(colors, hex8(c), `${prop} @ ${e.comp}`); exact.set(hex8(c), fmtColor(c)); } };
    if (e.o > 0) {
      if (e.t || e.d.startsWith('svg')) useColor('text', s.color);
      useColor('fill', s.backgroundColor);
      for (const side of ['Top', 'Right', 'Bottom', 'Left']) if (num(s[`border${side}Width`]) > 0 && s[`border${side}Style`] !== 'none') {
        useColor(`border-${side.toLowerCase()}`, s[`border${side}Color`]);
        add(hair, `${px(num(s[`border${side}Width`]))}px ${normColor(s[`border${side}Color`])}`, `border-${side.toLowerCase()} @ ${e.comp}`);
      }
      for (const l of parseShadow(s.boxShadow)) {
        const c = parseColor(l.color); if (c && c.a > 0) { add(colors, hex8(c), `${isRing(l) ? (l.inset ? 'inner ring' : 'ring') : 'shadow'} @ ${e.comp}`); exact.set(hex8(c), l.color); }
        if (isRing(l)) add(hair, `${px(l.spread)}px ${l.inset ? 'inset ' : ''}ring ${l.color}`, e.comp);
      }
      for (const c of (s.backgroundImage.match(COLOR_RE) || [])) useColor('gradient', c);
    }
    if (e.t) add(type, `${family(s)}|${px(num(s.fontSize))}|${s.fontWeight}|${lh(s)}|${s.letterSpacing}|${s.textTransform}|${s.fontVariantNumeric}`, base);
    const shadow = parseShadow(s.boxShadow).filter(l => !isRing(l));
    if (shadow.length) add(shadows, fmtShadow(parseShadow(s.boxShadow)), base);
    if (s.backdropFilter !== 'none') add(glass, `${normColor(s.backgroundColor)} ${s.backdropFilter}`, base);
    if (s.transitionDuration.split(',').some(d => num(d) > 0)) {
      const P = s.transitionProperty.split(','), D = s.transitionDuration.split(','), T = splitTop(s.transitionTimingFunction), De = s.transitionDelay.split(',');
      add(transitions, base, P.map((p, i) => `${p.trim()} ${D[i % D.length].trim()} ${T[i % T.length]}${num(De[i % De.length]) ? ` delay ${De[i % De.length].trim()}` : ''}`).join(', '));
    }
    if (s.animationName !== 'none') add(animations, base, `${s.animationName} ${s.animationDuration} ${s.animationTimingFunction}${num(s.animationDelay) ? ` delay ${s.animationDelay}` : ''} ×${s.animationIterationCount} ${s.animationFillMode}`);
    if (!e.own) continue;
    const r = radius(s); if (r !== '0') add(radii, r, e.comp);
    for (const [k, v] of [['padding', padding(s)], ['gap', gapOf(s)], ['margin', margin(s)]]) if (v !== '0') add(spacing, e.comp, `${k} ${v}`);
    if (!comps.has(e.comp)) comps.set(e.comp, { states: new Set(), count: 0, h: new Map(), w: new Map(), first: null });
    const c = comps.get(e.comp); c.states.add(sid); c.count++;
    c.h.set(px(e.r[3]), (c.h.get(px(e.r[3])) || 0) + 1); c.w.set(px(e.r[2]), (c.w.get(px(e.r[2])) || 0) + 1);
    // The thread screen is the reference; other states only stand in for parts it does not show.
    if (!c.first || (sid === 'thread' && c.first.state !== 'thread')) c.first = { state: sid, d: e.d, r: e.r, s };
  }
  return { colors, exact, type, radii, hair, shadows, glass, comps, spacing, transitions, animations };
}
const top = (m, n = 99) => [...m.entries()].sort((a, b) => b[1] - a[1]).slice(0, n);
const list = (m, n = 8) => { const t = top(m); return t.slice(0, n).map(([k, v]) => `${k}${v > 1 ? ` ×${v}` : ''}`).join('; ') + (t.length > n ? `; and ${t.length - n} more` : ''); };
const obj = m => Object.fromEntries([...m.entries()].map(([k, v]) => [k, v instanceof Map ? Object.fromEntries(v) : v]));

// ---------- run ----------
const browser = await launch();
const states = {};
const failures = [];
let rootTokens, keyframes;
const fontFaces = {};
const ruleHits = {};
const hovers = {}, presses = {}, sheet = [];
try {
  const wanted = STATES.states.filter(s => !only || only.includes(s.id));
  for (const state of wanted) {
    const { page, context, error } = await openState(browser, state);
    if (error) failures.push(`${state.id}: ${error}`);
    const data = await page.evaluate(pageCollect, { components: COMPONENTS, landmarks: LANDMARKS, rowTypes: ROW_TYPES, props: PROPS });
    await freeze(page);
    const cdp = await cdpFor(page);
    if (!rootTokens) ({ tokens: rootTokens, keyframes } = await page.evaluate(pageTokens));
    await resolvedFonts(cdp, data.fontSamples, fontFaces);
    for (const [name, sid, sel] of HOVERS) if (sid === state.id) {
      const base = await probe(page, cdp, sel), hov = await probe(page, cdp, sel, 'hover');
      if (base && hov) hovers[name] = { state: sid, selector: sel,
        rest: { fill: normColor(base.s.backgroundColor), text: normColor(base.s.color), ring: ringOf(base.s), icon: base.iconColor && normColor(base.iconColor) },
        hover: { fill: normColor(hov.s.backgroundColor), text: normColor(hov.s.color), ring: ringOf(hov.s), icon: hov.iconColor && normColor(hov.iconColor), underline: hov.s.textDecorationLine } };
    }
    for (const [name, sid, sel] of PRESSES) if (sid === state.id) {
      const p = await probe(page, cdp, sel, 'active'); if (p) presses[name] = { state: sid, selector: sel, scale: p.s.scale, transition: transitionMs(p.s, 'scale') };
    }
    for (const [section, claim, sid, sel, get, expected, opt = {}] of SHEET_CHECKS) if (sid === state.id) {
      const p = await probe(page, cdp, sel, opt.pseudo);
      const actual = p ? fact(get, p) : `no visible ${sel}`;
      sheet.push({ section, claim, state: sid, selector: sel, fact: get, expected, actual, agrees: !!p && same(actual, expected, opt.approx) });
    }
    for (const [sel, hit] of Object.entries(await page.evaluate(pageRuleHits))) ruleHits[sel] ||= hit;
    states[state.id] = data;
    await context.close();
    console.log(`${error ? 'FAIL' : 'ok  '} ${state.id}  ${data.elements.length} elements${error ? `  ${error}` : ''}`);
  }
  var seq = await motionSequences(browser);
} finally { await browser.close(); }

if (args.raw) { mkdirSync(args.raw, { recursive: true }); writeFileSync(join(args.raw, 'raw.json'), JSON.stringify(states)); }
const agg = aggregate(states);
const cmenuAnim = states['menu-slash']?.animations.find(a => a.name === 'rise-in' && a.target?.includes('cmenu'));
const motion = motionCheck(seq, cmenuAnim);

// whole-run facts for the sheet
const tokenColor = n => normColor(rootTokens[n]?.color || '');
const spacingOf = kinds => [...new Set([...agg.spacing.values()].flatMap(m => [...m.keys()].filter(v => kinds.includes(v.split(' ')[0])).flatMap(v => v.split(' ').slice(1).map(Number))))].filter(v => v > 0).sort((a, b) => a - b);
const spacingValues = spacingOf(['padding', 'gap']);
const marginValues = spacingOf(['margin']);
const size16 = [...agg.type.entries()].filter(([k]) => k.split('|')[1] === '16').flatMap(([, m]) => [...m.keys()]);
const WHOLE_RUN_FACTS = {
  'token:--oxide': () => [tokenColor('--oxide')], 'token:--merged': () => [tokenColor('--merged')],
  'spacing-set': () => [spacingValues.join(' '), spacingValues.join(' ') === '2 4 6 8 12 16 20'],
  'size-16-users': () => [size16.length ? size16.join(', ') : 'nothing outside the tokens page', size16.length > 0],
  'launch-exit': () => { const a = anim(seq['launch exit'], x => x.name === 'pull'); return [fmtAnim(a), a?.duration === 750]; },
  'launch-arrival': () => [`${seq['launch arrival ms']}ms (then ${fmtAnim(anim(seq['launch arrival'], x => x.name === 'arrive'))})`, seq['launch arrival ms'] === 720],
};
for (const [section, claim, sid, , get, expected] of SHEET_CHECKS) if (sid === null) {
  if (get.startsWith('motion:')) {
    const m = motion.find(x => x.what === get.slice(7));
    sheet.push({ section, claim, state: null, fact: get, expected, actual: m ? `${m.measuredIn}; out ${m.measuredOut}` : 'no README row', agrees: !!m?.match });
  } else {
    const [actual, ok] = WHOLE_RUN_FACTS[get]();
    sheet.push({ section, claim, state: null, fact: get, expected, actual, agrees: ok ?? same(actual, expected) });
  }
}
const order = new Map(SHEET_CHECKS.map((c, i) => [c[1], i]));
sheet.sort((a, b) => order.get(a.claim) - order.get(b.claim));

// colour roles from the root tokens
const tokenByHex = new Map();
for (const [n, t] of Object.entries(rootTokens)) if (t.color) { const c = parseColor(t.color); if (c) tokenByHex.set(hex8(c), [...(tokenByHex.get(hex8(c)) || []), n]); }
const colorRows = top(agg.colors).map(([h, uses]) => {
  return { hex8: h, css: agg.exact.get(h), token: (tokenByHex.get(h) || []).join(' '), count: [...uses.values()].reduce((a, b) => a + b, 0), uses: Object.fromEntries(uses) };
});

const fonts = Object.entries(fontFaces).sort().map(([key, f]) => {
  const [family, weight, style] = key.split('|');
  return { family, weight, style, faces: f.faces, fallbackIn: [...f.fallbackIn] };
});
const json = {
  meta: { generated: new Date().toISOString(), prototype: PROTOTYPE.replace(REPO + '/', ''), prototypeSha256: createHash('sha256').update(readFileSync(PROTOTYPE)).digest('hex'),
    window: STATES.window, freeze: STATES.freeze, states: Object.keys(states), failures },
  fonts,
  rootTokens: Object.fromEntries(Object.entries(rootTokens).map(([n, t]) => [n, { raw: t.raw, resolved: t.color ? normColor(t.color) : t.length || t.raw }])),
  colors: colorRows,
  typography: top(agg.type).map(([k, m]) => { const [fam, size, weight, lineHeight, letterSpacing, transform, numeric] = k.split('|'); return { family: fam, size: +size, weight: +weight, lineHeight, letterSpacing, transform, numeric, uses: Object.fromEntries(m) }; }),
  spacing: obj(agg.spacing), radii: obj(agg.radii), hairlines: obj(agg.hair), shadows: obj(agg.shadows), glass: obj(agg.glass),
  components: Object.fromEntries([...agg.comps.entries()].map(([n, c]) => {
    const s = c.first.s;
    return [n, { selector: COMPONENTS.find(x => x[0] === n)?.[1], states: [...c.states], count: c.count, heights: Object.fromEntries(c.h), widths: Object.fromEntries(c.w),
      first: { state: c.first.state, element: c.first.d, box: c.first.r, padding: padding(s), gap: gapOf(s), margin: margin(s), radius: radius(s),
        fill: normColor(s.backgroundColor), text: normColor(s.color), ring: ringOf(s), shadow: fmtShadow(parseShadow(s.boxShadow)),
        borders: ['Top', 'Right', 'Bottom', 'Left'].map(x => `${px(num(s[`border${x}Width`]))} ${normColor(s[`border${x}Color`])}`).join(' | '),
        font: `${family(s)} ${px(num(s.fontSize))}/${s.fontWeight} lh ${lh(s)} ls ${s.letterSpacing}`, blur: blurOf(s), opacity: s.opacity } }];
  })),
  hover: hovers, press: presses,
  motion: { transitions: obj(agg.transitions), animations: obj(agg.animations), keyframes, sequences: seq, readmeCheck: motion },
  geometry: Object.fromEntries(Object.entries(states).map(([id, s]) => [id, { landmarks: s.landmarks, rows: s.rows }])),
  art: Object.fromEntries(Object.entries(states).map(([id, s]) => [id, s.canvases])),
  operatorSheet: sheet,
  unusedRules: Object.keys(ruleHits).filter(s => !ruleHits[s]),
};
writeFileSync(OUT_JSON, JSON.stringify(json, null, 1));

// ---------- markdown ----------
const esc = v => String(v ?? '').replace(/\|/g, '\\|').replace(/\n/g, ' ');
const table = (head, rows) => [`| ${head.join(' | ')} |`, `| ${head.map(() => '---').join(' | ')} |`, ...rows.map(r => `| ${r.map(esc).join(' | ')} |`)].join('\n');
const md = [];
md.push(`# Measured look

Generated by \`node scripts/look/measure.mjs\` from computed styles of \`${json.meta.prototype}\` (sha256 \`${json.meta.prototypeSha256.slice(0, 12)}\`) in headless Chromium at ${STATES.window.width}x${STATES.window.height} @${STATES.window.deviceScaleFactor}x, on ${json.meta.generated.slice(0, 10)}. Do not edit by hand: change the prototype or the script and rerun. \`measured.json\` holds the same data plus element boxes for every state.

The prototype's own bar is hidden, so the window is the full 1440x900 viewport. ${STATES.freeze}

${Object.keys(states).length} states measured${failures.length ? `; failures: ${failures.join('; ')}` : ', none failed'}. Colours are sRGB; \`rgba(r,g,b,a)\` keeps the alpha the prototype draws with, over whatever sits behind.`);

md.push(`## Fonts

The face Chromium actually drew every text element with (CDP \`CSS.getPlatformFontsForNode\`), summed over all states as glyph counts. Inter and Geist Mono load from Google Fonts; without a network both fall back to system faces. A system face under a web-font request draws the glyphs the web font lacks.

${table(['requested family', 'weight', 'style', 'drawn with (glyphs)', 'system fallback used in'], fonts.map(f => [f.family, f.weight, f.style, Object.entries(f.faces).map(([k, v]) => `${k} ×${v}`).join('; '), f.fallbackIn.join(', ')]))}`);

md.push(`## Root tokens

Custom properties read with \`getComputedStyle(body)\` (the body carries \`data-look="warm"\`, the only look the prototype shows). Colour tokens are resolved by painting them on a probe element.

${table(['token', 'declared (after var substitution)', 'resolved'], Object.entries(json.rootTokens).map(([n, t]) => [n, t.raw, t.resolved]))}`);

md.push(`## Colours

Every distinct colour painted on a visible element across all states. \`text\` counts only elements with their own text or icons. A use reads \`role @ component\`.

${table(['colour', 'hex8', 'token', 'count', 'where'], colorRows.map(c => [c.css, c.hex8, c.token, c.count, list(new Map(Object.entries(c.uses)), 10)]))}`);

md.push(`## Type

Every distinct text style on an element that holds text. Line height \`normal\` means the element sets none.

${table(['family', 'size', 'weight', 'line height', 'letter spacing', 'transform', 'numerals', 'where'], json.typography.map(t => [t.family, t.size, t.weight, t.lineHeight, t.letterSpacing, t.transform, t.numeric, list(new Map(Object.entries(t.uses)), 8)]))}`);

md.push(`## Radii

${table(['radius (tl tr br bl)', 'components'], top(agg.radii).map(([r, m]) => [r, list(m, 14)]))}`);

md.push(`## Hairlines

Borders and 1px rings (a box-shadow with no offset or blur).

${table(['hairline', 'where'], top(agg.hair).map(([h, m]) => [h, list(m, 12)]))}`);

md.push(`## Shadows

${table(['box-shadow', 'components'], top(agg.shadows).map(([h, m]) => [h, list(m, 12)]))}`);

md.push(`## Glass

Surfaces with a backdrop filter: their fill and the filter.

${table(['fill and filter', 'components'], top(agg.glass).map(([h, m]) => [h, list(m, 12)]))}`);

md.push(`## Spacing by component

Padding (top right bottom left, CSS shorthand), gap (along the flex axis) and margin. Distinct padding and gap values in use: ${spacingValues.join(', ')}. Positive margins (auto margins show as their used px): ${marginValues.join(', ')}.

${table(['component', 'padding, gap, margin'], [...agg.spacing.entries()].sort().map(([c, m]) => [c, list(m, 10)]))}`);

md.push(`## Components

One instance of each component (the first on the thread screen, else the first anywhere), with every height and width it takes across all states.

${table(['component', 'selector', 'heights', 'widths', 'padding', 'gap', 'radius', 'fill', 'text', 'ring / borders', 'shadow', 'font', 'blur', 'first seen'],
  Object.entries(json.components).sort().map(([n, c]) => { const f = c.first; return [n, c.selector, list(new Map(Object.entries(c.heights)), 5), Object.keys(c.widths).length <= 3 ? list(new Map(Object.entries(c.widths)), 3) : 'varies',
    f.padding, f.gap, f.radius, f.fill, f.text, f.ring !== 'none' ? f.ring : f.borders.split(' | ').some(b => !b.startsWith('0 ')) ? f.borders : 'none',
    parseShadow(f.shadow === 'none' ? 'none' : f.shadow).some(l => !isRing(l)) ? f.shadow : '', f.font, f.blur === 'none' ? '' : f.blur, f.state]; }))}`);

md.push(`## Hover and press

Read by forcing \`:hover\` or \`:active\` on one element (CDP \`CSS.forcePseudoState\`) and finishing its transitions.

${table(['component', 'state', 'rest fill', 'hover fill', 'rest text', 'hover text', 'rest ring', 'hover ring', 'rest icon', 'hover icon'],
  Object.entries(hovers).map(([n, h]) => [n, h.state, h.rest.fill, h.hover.fill, h.rest.text, h.hover.text, h.rest.ring, h.hover.ring, h.rest.icon || '', h.hover.icon || '']))}

${table(['component', 'pressed scale', 'scale transition'], Object.entries(presses).map(([n, p]) => [n, p.scale, p.transition]))}`);

md.push(`## Motion

### Transitions by component

${table(['component', 'transitions (property duration easing)'], [...agg.transitions.entries()].sort().map(([c, m]) => [c, [...m.keys()].join(' / ')]))}

### Animations by component

${table(['component', 'animation (name duration easing iterations fill)'], [...agg.animations.entries()].sort().map(([c, m]) => [c, [...m.keys()].join(' / ')]))}

### Keyframes

${table(['name', 'keyframes'], Object.entries(keyframes).map(([n, k]) => [n, k.join(' ')]))}

### Captured sequences

\`document.getAnimations()\` read at each moment of a scripted interaction.

${Object.entries(seq).map(([name, v]) => Array.isArray(v) ? `**${name}**: ${v.length ? v.map(fmtAnim).join('; ') : 'nothing animates'}` : `**${name}**: ${v}`).join('\n\n')}

### Against the README Motion table

${table(['README row', 'README timing', 'measured in', 'measured out', 'also', 'match'], motion.map(m => [m.what, m.readme, m.measuredIn, m.measuredOut, m.also, m.match ? 'yes' : '**no**']))}`);

md.push(`## Operator sizing sheet

Each claim in the operator's sheet checked against the computed value. ${sheet.filter(s => !s.agrees).length} of ${sheet.length} differ.

${table(['section', 'claim', 'state', 'selector', 'sheet says', 'measured', 'agrees'], sheet.map(s => [s.section, s.claim, s.state || 'whole run', s.selector || s.fact, s.expected, s.actual, s.agrees ? 'yes' : '**differs**']))}`);

const G = ['thread', 'draft', 'launch', 'steps', 'pop-model', 'menu-slash', 'settings', 'palette', 'lightbox'];
md.push(`## Geometry

Landmark boxes as x, y, w, h in CSS px from the window's top left. Every state, and every row instance, is in \`measured.json\` under \`geometry\`.

${G.filter(g => states[g]).map(g => `### ${g}\n\n${table(['landmark', 'x', 'y', 'w', 'h'], Object.entries(states[g].landmarks).map(([n, r]) => [n, ...r.map(px)]))}`).join('\n\n')}`);

md.push(`## Art instances

Every art canvas, per state. \`glyph px\` is the font size of one glyph cell (\`data-s\`). Opacity multiplies every ancestor's.

${table(['state', 'field', 'glyph px', 'still', 'opacity', 'mask', 'box', 'canvas px'], Object.entries(json.art).flatMap(([id, cs]) => cs.map(c => [id, c.field, c.glyphPx, c.still ? 'yes' : 'no', r3(c.opacity), c.mask, c.box.map(px).join(' '), c.pixels.join('x')])))}`);

md.push(`## Rules that draw nothing

Selectors in the prototype's stylesheet (\`:hover\`, \`:active\`, \`:focus\` and pseudo-elements stripped) that match no element in any measured state. Classes that exist only mid-animation (\`.leaving\`, \`.arrive\`, \`.folding\`, \`.chip.out\`, \`.thought\`) land here too: ${json.unusedRules.map(s => `\`${s}\``).join(', ')}.`);

md.push(readFileSync(join(HERE, 'measured-notes.md'), 'utf8').trim());
writeFileSync(OUT_MD, md.join('\n\n') + '\n');
console.log(`wrote ${OUT_JSON} and ${OUT_MD}; ${failures.length} failed states; sheet: ${sheet.filter(s => !s.agrees).length}/${sheet.length} differ; motion: ${motion.filter(m => !m.match).length}/${motion.length} differ from README`);
process.exit(failures.length ? 1 : 0);
