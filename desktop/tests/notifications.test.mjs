// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { activeTask, dismiss, freshProject, freshTask, notifications, selectNotification, update } from '../ui/chat.ts';

const start = { type: 'started' };
const end = { type: 'settled', aborted: false };
const question = { type: 'final', text: 'private', followUps: [{ title: 'private', options: ['choice'] }] };
const request = { type: 'dialog', method: 'approval', id: '1', title: 'private', message: 'private' };

test('one row per chat; open the exact project, task and agent without answering or copying content', () => {
  const projects = [freshProject(1, '/a/repo'), freshProject(2, '/b/repo')];
  const [a, b] = projects;
  for (const p of projects) p.tasks.push(freshTask(2, 'Review', p.folder));
  const { Pi, Codex: followUp } = a.tasks[1].chats;
  const { Codex } = b.tasks[1].chats;
  Codex.draft = 'private';
  for (const chat of [Pi, followUp, Codex]) update(chat, start);
  update(Pi, end);
  update(followUp, question);
  assert.equal(notifications(projects).length, 1);
  update(followUp, end);
  update(Codex, request);
  update(Codex, { ...request, id: '2' });
  const rows = notifications(projects);
  assert.deepEqual(rows.map(row => row.kind), ['Waiting', 'Question', 'Turn ended']);
  assert.deepEqual(rows[0], { projectId: 2, taskId: 2, agent: 'Codex', title: 'Review', folder: '/b/repo', kind: 'Waiting' });
  assert.ok(!JSON.stringify(rows).includes('private'));
  assert.ok(selectNotification(projects, rows[0]));
  assert.equal(a.activeId, 1);
  assert.equal(b.activeId, 2);
  assert.equal(activeTask(b).agent, 'Codex');
  assert.equal(Codex.draft, 'private');
  assert.deepEqual(Codex.questions.map(q => q.id), ['1', '2']);
  dismiss(Codex, '1');
  assert.deepEqual(notifications(projects), rows);
  update(Codex, { type: 'dismiss', id: '2' });
  assert.equal(selectNotification(projects, rows[0]), false);
  followUp.followUps = [];
  assert.deepEqual(notifications(projects), [rows[2]]);
});

test('a follow-up survives model lookup, preparation and rejection until the next turn starts', () => {
  const project = freshProject(1, '/repo');
  const { Codex } = activeTask(project).chats;
  for (const event of [start, question, end]) update(Codex, event);
  Codex.loadingModels = true;
  assert.equal(notifications([project])[0].kind, 'Question');
  update(Codex, { type: 'models', models: [] });
  Codex.preparing = Codex.pending = true;
  assert.equal(notifications([project])[0].kind, 'Question');
  Codex.preparing = false;
  update(Codex, { type: 'rejected', command: 'prompt', text: 'private' });
  assert.deepEqual(notifications([project]).map(row => row.kind), ['Question']);
  update(Codex, start);
  assert.deepEqual(notifications([project]), []);
});

test('closed or replaced chats cannot leave notices or route to a namesake', () => {
  const project = freshProject(1, '/repo');
  const task = activeTask(project);
  const chat = task.chats.Codex;
  update(chat, start);
  update(chat, question);
  update(chat, end);
  const [row] = notifications([project]);
  task.done = true;
  assert.deepEqual(notifications([project]), []);
  task.done = false;
  update(chat, { type: 'reset', cancelled: false });
  assert.equal(selectNotification([project], row), false);
  update(chat, request);
  project.tasks = [freshTask(2, task.title, task.folder)];
  assert.deepEqual(notifications([project]), []);
  const reopened = freshProject(2, '/repo');
  for (const event of [start, question, end]) update(activeTask(reopened).chats.Codex, event);
  assert.equal(selectNotification([reopened], row), false);
  assert.equal(activeTask(reopened).agent, 'Pi');
});

test('notify only on actual settlement, not streaming, tools, retry, aborted or repeated settlements', () => {
  const p = freshProject(1, '/repo');
  const { Pi } = activeTask(p).chats;
  for (const event of [end, start, { type: 'delta', text: 'x' }, { type: 'final', text: '', error: 'retry' },
    { type: 'tool', id: 'a', state: 'done', name: 'edit' }, { type: 'final', text: 'answer' }, { type: 'handled' }]) {
    update(Pi, event);
    assert.deepEqual(notifications([p]), []);
  }
  update(Pi, end);
  assert.equal(notifications([p])[0].kind, 'Turn ended');
  Pi.unseen = null;
  update(Pi, end);
  update(Pi, start);
  update(Pi, { ...end, aborted: true });
  assert.deepEqual(notifications([p]), []);
});

test('failed turns and interrupted requests report errors, cleared on the next accepted turn', () => {
  for (const [agent, ...events] of [
    ['Pi', { type: 'rejected', command: 'prompt', text: 'private' }],
    ['Pi', start, { type: 'final', text: '', error: 'private' }, end],
    ['Codex', start, { ...end, error: 'private' }],
    ['Codex', start, request, { type: 'closed', message: 'private' }],
  ]) {
    const p = freshProject(1, '/repo');
    const chat = activeTask(p).chats[agent];
    update(chat, { type: 'rejected', command: 'models', text: 'private' });
    assert.deepEqual(notifications([p]), []);
    for (const event of events) update(chat, event);
    assert.deepEqual(notifications([p]).map(row => row.kind), ['Error']);
    update(chat, start);
    assert.deepEqual(notifications([p]), []);
  }
});
