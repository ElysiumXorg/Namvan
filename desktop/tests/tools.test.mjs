// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { addDraft, addResource, freshTask, freshProject, activeTask, notifications, shouldRun, status, taskBusy, update } from '../ui/chat.ts';

const started = { type: 'started' };
const settled = { type: 'settled', aborted: false };

test('skill and MCP choices go only to the intended draft; no copied catalog contents or actions', () => {
  const task = freshTask(1, 'Work', '/example');
  const { Pi, Codex, Claude } = task.chats;
  const skill = { name: 'review', description: 'private' };
  const tool = { server: 'local', name: 'search', description: 'private' };
  for (const chat of [Pi, Codex]) {
    chat.draft = 'keep';
    chat.loadingCatalog = true;
    assert.equal(taskBusy(task), true);
    update(chat, { type: 'catalog', kind: 'skills', items: [skill] });
  }
  assert.equal(taskBusy(task), false);
  addResource(Pi, 'Pi', 'skills', skill);
  assert.equal(Pi.draft, '/skill:review keep');
  addResource(Codex, 'Codex', 'skills', skill);
  assert.equal(Codex.draft, 'keep');
  assert.equal(Codex.skill, 'review');
  update(Codex, { type: 'catalog', kind: 'mcp', items: [tool] });
  addResource(Codex, 'Codex', 'mcp', tool);
  assert.equal(Codex.draft, 'keep\n\nUse this MCP tool: {"server":"local","tool":"search"}\n');
  assert.equal(Codex.entries.length + Pi.entries.length, 0);
  assert.equal(Claude.draft, '');
  update(Codex, { type: 'closed', message: 'gone' });
  assert.equal(Codex.mcp, null);
  assert.equal(Codex.skills, null);
  const draft = Codex.draft;
  addResource(Codex, 'Codex', 'mcp', tool);
  assert.equal(Codex.draft, draft);
  update(Pi, { type: 'reset', cancelled: false });
  assert.equal(Pi.skills, null);
});

test('catalog failures release only the correct chat and keep its draft', () => {
  const task = freshTask(1, 'Work', '/example');
  for (const [agent, command] of [['Pi', 'get_commands'], ['Codex', 'catalog']]) {
    const chat = task.chats[agent];
    chat.draft = 'keep';
    chat.loadingCatalog = true;
    update(chat, { type: 'rejected', command, text: 'unavailable' });
    assert.equal(status(chat), 'Ready');
    assert.equal(chat.draft, 'keep');
    assert.equal(chat.catalogError, 'unavailable');
    assert.deepEqual(chat.entries, []);
  }
});

test('Claude has separate drafts, approvals, usage and notifications', () => {
  const p = freshProject(1, '/example');
  const task = activeTask(p);
  const { Claude, Codex } = task.chats;
  assert.ok(addDraft(task, 'Claude', 'review'));
  update(Claude, { type: 'permissions', mode: 'auto' });
  assert.equal(Claude.permissionMode, 'auto');
  assert.equal(Codex.permissionMode, '');
  update(Claude, started);
  update(Claude, { type: 'dialog', id: 'one', method: 'approval', title: 'Read?' });
  assert.equal(notifications([p])[0].agent, 'Claude');
  assert.ok(!addDraft(task, 'Claude', 'not yet'));
  update(Claude, { type: 'dismiss', id: 'one' });
  update(Claude, { type: 'usage', tokens: 10 });
  update(Claude, settled);
  update(Claude, started);
  update(Claude, { type: 'usage', tokens: 6 });
  assert.equal(Claude.tokens, 16);
  assert.equal(Codex.tokens, null);
  assert.equal(Codex.draft, '');
  update(Claude, { type: 'closed', message: 'gone' });
  assert.equal(Claude.permissionMode, '');
});

test('automation requires an opted-in exact task, agent and successful new turn', () => {
  const task = freshTask(1, 'Work', '/a');
  const other = freshTask(1, 'Work', '/b');
  const { Codex, Claude } = task.chats;
  const fires = event => shouldRun(task, 'Codex', Codex, event);
  update(Codex, started);
  task.automation.script = 'check';
  assert.ok(!fires(settled));
  task.automation.after = 'Codex';
  assert.ok(fires(settled));
  for (const event of [started, { type: 'settled' }, { type: 'final', text: 'not a command' },
    { ...settled, aborted: true }, { ...settled, error: '' }, { ...settled, error: 'failed' }]) assert.ok(!fires(event));
  update(Claude, started);
  assert.ok(!shouldRun(task, 'Claude', Claude, settled));
  assert.ok(!shouldRun(task, 'Codex', other.chats.Codex, settled));
  update(Codex, settled);
  assert.ok(!fires(settled));
  update(Codex, started);
  update(Codex, { type: 'final', text: 'ask', followUps: [{ title: 'why', options: [] }] });
  assert.ok(!fires(settled));
  update(Codex, settled);
  update(Codex, started);
  update(Codex, { type: 'final', text: '', error: 'failed' });
  assert.ok(!fires(settled));
  update(Codex, { type: 'final', text: 'retry' });
  assert.ok(fires(settled));
  task.done = true;
  assert.ok(!fires(settled));
  assert.equal(task.automation.script, 'check');
});
