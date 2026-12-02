#!/usr/bin/env node
// Screenshots every prototype state in states.json at 1440x900 @2x (2880x1800 PNG).
// usage: node scripts/look/proto_shots.mjs <out-dir> [--flair off] [--pbar] [--only id,id]
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { STATES, launch, openState, freeze, stateUrl } from './lib.mjs';

const { values, positionals } = parseArgs({ allowPositionals: true, options: {
  flair: { type: 'string', default: 'on' }, pbar: { type: 'boolean', default: false }, only: { type: 'string' } } });
const out = positionals[0];
if (!out) { console.error('usage: proto_shots.mjs <out-dir> [--flair off] [--pbar] [--only id,id]'); process.exit(2); }
const flair = values.flair === 'off' ? 'off' : 'on';
const pbar = values.pbar;
const only = values.only?.split(',');

mkdirSync(out, { recursive: true });
const browser = await launch();
const results = [];
try {
  for (const state of STATES.states.filter(s => !only || only.includes(s.id))) {
    const { page, context, error } = await openState(browser, state, { flair, pbar });
    await freeze(page);
    const file = `${state.id}.png`;
    await page.screenshot({ path: join(out, file) });
    await context.close();
    results.push({ id: state.id, file, url: stateUrl(state, { flair }), steps: state.steps, expect: state.expect, error });
    console.log(`${error ? 'FAIL' : 'ok  '} ${state.id}${error ? `  ${error}` : ''}`);
  }
} finally { await browser.close(); }

// The listing always names every state, so a partial run (--only) cannot shrink it.
const listing = STATES.states.map(s => results.find(r => r.id === s.id) ||
  { id: s.id, file: `${s.id}.png`, url: stateUrl(s, { flair }), steps: s.steps, expect: s.expect });
writeFileSync(join(out, 'states.json'), JSON.stringify({ flair, pbar, freeze: STATES.freeze, steps: STATES.steps, window: STATES.window, states: listing }, null, 2));
const failed = results.filter(r => r.error);
console.log(`${results.length - failed.length}/${results.length} states shot into ${out}`);
process.exit(failed.length ? 1 : 0);
