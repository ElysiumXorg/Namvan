// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { quietTerminalCaret } from '../ui/terminalCaret.ts';

test('the hidden terminal caret rests for one paint, never across input or composition', t => {
  const input = Object.assign(new EventTarget(), {
    readOnly: false, selectionStart: 4, selectionEnd: 4,
    setSelectionRange(start, end) { assert.deepEqual([start, end], [4, 4]); },
  });
  const selection = { isCollapsed: true, removeAllRanges() { assert.ok(this.isCollapsed); } };
  const jobs = new Map();
  let next = 0;
  function enqueue(fn) { jobs.set(++next, fn); return next; }
  function step() {
    assert.equal(jobs.size, 1);
    const [id, job] = jobs.entries().next().value;
    jobs.delete(id);
    job();
  }
  const mocks = {
    CSS: { supports: () => false }, window: Object.assign(new EventTarget(), { setTimeout: enqueue }),
    document: { activeElement: input, hasFocus: () => true, getSelection: () => selection },
    clearTimeout: id => jobs.delete(id), requestAnimationFrame: enqueue, cancelAnimationFrame: id => jobs.delete(id),
  };
  for (const [key, value] of Object.entries(mocks)) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => { if (old) Object.defineProperty(globalThis, key, old); else delete globalThis[key]; });
  }
  const emit = type => input.dispatchEvent(new Event(type));
  const dispose = quietTerminalCaret(input);
  emit('focus');
  step(); step();
  assert.equal(input.readOnly, true);
  step();
  assert.equal(input.readOnly, false);
  assert.equal(jobs.size, 0);
  emit('input'); emit('keyup');
  step(); step();
  emit('keydown');
  assert.equal(input.readOnly, false);
  emit('compositionstart'); emit('input'); emit('keyup');
  assert.equal(jobs.size, 0);
  emit('compositionend');
  selection.isCollapsed = false;
  step(); step();
  assert.equal(input.readOnly, false);
  selection.isCollapsed = true;
  emit('paste');
  step(); step();
  dispose();
  emit('keyup');
  assert.equal(input.readOnly, false);
  assert.equal(jobs.size, 0);
});
