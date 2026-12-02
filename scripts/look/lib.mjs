// Opens the look prototype in headless Chromium and drives it into a named state from states.json.
import { createRequire } from 'node:module';
import { execSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { homedir } from 'node:os';

const HERE = dirname(fileURLToPath(import.meta.url));
export const REPO = resolve(HERE, '../..');
export const PROTOTYPE = join(REPO, 'docs/design/look/prototype.html');
export const STATES = JSON.parse(readFileSync(join(HERE, 'states.json'), 'utf8'));
export const FROZEN_AT = new Date('2026-12-03T20:01:00');

function loadPlaywright() {
  for (const base of [import.meta.url, join(execSync('npm root -g').toString().trim(), '/')]) {
    try { return createRequire(base)('playwright'); } catch {}
  }
  throw new Error('playwright is not installed (npm i -g playwright)');
}

// The global playwright may expect a newer browser build than the one in the cache. Fall back to the
// newest cached headless shell, then the newest cached Chrome for Testing.
function chromiumPath(chromium) {
  if (existsSync(chromium.executablePath())) return undefined;
  const cache = join(homedir(), 'Library/Caches/ms-playwright');
  const newest = prefix => readdirSync(cache).filter(d => d.startsWith(prefix))
    .sort((a, b) => +b.split('-').pop() - +a.split('-').pop())[0];
  const shell = newest('chromium_headless_shell-');
  if (shell) return join(cache, shell, 'chrome-headless-shell-mac-arm64/chrome-headless-shell');
  const chrome = newest('chromium-');
  if (chrome) return join(cache, chrome, 'chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing');
  throw new Error(`no Chromium in ${cache}`);
}

export async function launch() {
  const { chromium } = loadPlaywright();
  return chromium.launch({ executablePath: chromiumPath(chromium) });
}

export function stateUrl(state, { flair = 'on' } = {}) {
  const q = new URLSearchParams(state.query);
  if (flair === 'off') q.set('flair', 'off');
  return `${pathToFileURL(PROTOTYPE).href}?${q}`;
}

const HIDE_PBAR = '.pbar{display:none!important}.win{height:100%!important}';

// Returns { page, context, error }. error is set when a step failed or `expect` is not visible.
export async function openState(browser, state, { flair = 'on', pbar = false } = {}) {
  const { width, height, deviceScaleFactor } = STATES.window;
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor });
  const page = await context.newPage();
  // An installed clock still flows with real time until paused, which made the art differ run to run.
  await page.clock.install({ time: FROZEN_AT });
  await page.clock.pauseAt(new Date(FROZEN_AT.getTime() + 1000));
  if (!pbar) {
    await page.addInitScript(css => {
      const add = () => { const s = document.createElement('style'); s.textContent = css; document.head.append(s); };
      if (document.head) add();
      else new MutationObserver((_, o) => { if (document.head) { o.disconnect(); add(); } })
        .observe(document, { childList: true, subtree: true });
    }, HIDE_PBAR);
  }
  await page.goto(stateUrl(state, { flair }));
  // The art canvases paint in Geist Mono and the still ones paint once, so load the faces and repaint.
  await page.evaluate(async () => {
    await Promise.all(['400 13px Inter', '450 13px Inter', '500 13px Inter', '600 13px Inter',
      '400 12px "Geist Mono"', '500 12px "Geist Mono"'].map(f => document.fonts.load(f)));
    await document.fonts.ready;
    window.flair();
  });
  let error = null;
  try {
    for (const step of state.steps) await runStep(page, step);
  } catch (e) { error = `step failed: ${e.message.split('\n')[0]}`; }
  await page.waitForTimeout(700);
  if (!error && state.expect && !(await page.locator(state.expect).first().isVisible()))
    error = `expected ${state.expect} to be visible`;
  return { page, context, error };
}

async function runStep(page, step) {
  const [kind, arg] = Object.entries(step)[0];
  const first = sel => page.locator(sel).filter({ visible: true }).first();
  if (kind === 'click') await first(arg).click({ timeout: 3000 });
  else if (kind === 'hover') await first(arg).hover({ timeout: 3000 });
  else if (kind === 'advance') await page.clock.runFor(arg);
  else if (kind === 'scrollTop') await page.evaluate(([sel, top]) => {
    const el = document.querySelector(sel); el.style.scrollBehavior = 'auto';
    el.scrollTop = top; el.dispatchEvent(new Event('scroll')); el.style.scrollBehavior = '';
  }, arg);
  else if (kind === 'dragSelect') {
    const box = await first(arg).boundingBox();
    const y = box.y + 8;
    await page.mouse.move(box.x + 1, y);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.6, y, { steps: 4 });
    await page.mouse.up();
  } else throw new Error(`unknown step ${kind}`);
}

// Finite animations and transitions jump to their end; infinite loops pause at 30% of one iteration.
export async function freeze(page) {
  await page.evaluate(() => {
    for (const a of document.getAnimations()) {
      const t = a.effect.getComputedTiming();
      if (t.iterations === Infinity) { a.pause(); a.currentTime = 0.3 * t.duration; }
      else a.finish();
    }
  });
}
