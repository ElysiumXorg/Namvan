// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { activeTask, addDraft, freshChat, freshProject, freshTask, update, dismiss, openProject, status, inUse, waiting, hasQuestion, taskStatus, replyText } from '../ui/chat.ts';

test('switching projects keeps drafts, streaming replies and dialog inputs separate', () => {
  const projects = [];
  const first = { id: 1, folder: '/a/sample' };
  openProject(projects, first);
  const a = activeTask(projects[0]).chats.Pi;
  a.draft = 'draft A';
  update(a, { type: 'started' });
  openProject(projects, { id: 2, folder: '/b/sample' });
  const b = activeTask(projects[1]).chats.Pi;
  update(a, { type: 'delta', text: 'only A' });
  assert.equal(status(a), 'Working');
  assert.equal(status(b), 'Ready');
  assert.deepEqual(b.entries, []);
  assert.equal(b.draft, '');
  for (const chat of [a, b]) {
    update(chat, { type: 'dialog', id: 'same', method: 'editor', title: 'Test', prefill: 'original' });
  }
  a.questions[0].reply = 'edited A';
  assert.equal(b.questions[0].reply, 'original');
  dismiss(b, 'same');
  openProject(projects, first);
  assert.equal(projects.length, 2);
  assert.equal(status(a), 'Waiting');
  assert.equal(a.questions[0].reply, 'edited A');
  assert.equal(a.draft, 'draft A');
});

test('a background Codex request stays with its project and blocks closing, not Pi', () => {
  const projects = [];
  openProject(projects, { id: 1, folder: '/a' });
  openProject(projects, { id: 2, folder: '/b' });
  const [a, b] = projects;
  const { Pi, Codex } = activeTask(a).chats;
  Codex.draft = 'follow up';
  update(Codex, { type: 'started' });
  update(Codex, { type: 'dialog', method: 'questions', id: 'q', fields: [{}, {}] });
  Codex.questions[0].answers[0] = 'one';
  update(activeTask(b).chats.Codex, { type: 'dismiss', id: 'q' });
  assert.deepEqual(Codex.questions[0].answers, ['one', '']);
  assert.ok(waiting(a) && inUse(a));
  assert.equal(inUse(b), false);
  assert.equal(status(Pi), 'Ready');
  assert.equal(Pi.draft, '');
  update(Codex, { type: 'dismiss', id: 'q' });
  assert.ok(!waiting(a) && inUse(a));
  update(Codex, { type: 'settled', aborted: false, error: 'failed turn' });
  assert.equal(inUse(a), false);
  assert.equal(Codex.entries.at(-1).text, 'failed turn');
  assert.deepEqual(Pi.entries, []);
});

test('task switches preserve drafts, files, model and pending questions in the owning chat', () => {
  const project = freshProject(3, '/example');
  const a = activeTask(project);
  a.agent = 'Codex';
  const chat = a.chats.Codex;
  chat.files.push(new File(['text'], 'note.txt'));
  chat.draft = 'a';
  chat.loadingModels = true;
  assert.ok(inUse(project));
  project.tasks.push(freshTask(2, 'Review', project.folder));
  project.activeId = 2;
  const b = activeTask(project);
  update(chat, { type: 'models', models: [{ id: 'one' }] });
  update(chat, { type: 'model', model: chat.models[0] });
  assert.ok(!inUse(project));
  update(chat, { type: 'dialog', id: 'q', method: 'approval' });
  assert.ok(waiting(project) && inUse(project));
  assert.equal(taskStatus(a), 'Waiting');
  assert.equal(taskStatus(b), 'Open');
  assert.equal(b.chats.Codex.model, null);
  assert.equal(b.chats.Codex.files.length, 0);
  assert.equal(b.chats.Codex.draft, '');
  b.done = true;
  assert.equal(taskStatus(b), 'Done');
  project.activeId = a.id;
  assert.equal(activeTask(project).agent, 'Codex');
  assert.equal(chat.files[0].name, 'note.txt');
  assert.equal(chat.model.id, 'one');
  assert.equal(chat.draft, 'a');
  update(chat, { type: 'closed', message: 'gone' });
  assert.ok(!inUse(project));
});

test('async Codex choices outlive completion and stay separate from blocking requests', () => {
  const p = freshProject(1, '/a');
  const task = activeTask(p);
  const { Pi, Codex } = task.chats;
  Codex.open = true;
  update(Codex, { type: 'started' });
  update(Codex, { type: 'final', text: 'Color?', followUps: [{ title: 'Color?', options: ['Amber', 'Cobalt'] }] });
  update(Codex, { type: 'final', text: '' });
  update(Codex, { type: 'settled', aborted: false });
  assert.equal(status(Codex), 'Question');
  assert.equal(taskStatus(task), 'Question');
  assert.ok(hasQuestion(p) && !waiting(p) && !inUse(p));
  assert.equal(Codex.questions.length, 0);
  Codex.followUps[0].selected = 'Cobalt';
  assert.equal(replyText(Codex), 'Cobalt');
  Codex.draft = 'Keep this draft';
  assert.equal(replyText(Codex), 'Cobalt\n\nKeep this draft');
  update(Pi, { type: 'started' });
  assert.ok(inUse(p) && hasQuestion(p));
  update(Pi, { type: 'dialog', method: 'confirm', title: 'Clear?', id: 'q' });
  assert.ok(waiting(p) && inUse(p));
  assert.equal(taskStatus(task), 'Waiting');
  update(Pi, { type: 'settled', aborted: false });
  update(Codex, { type: 'rejected', command: 'prompt', text: 'not accepted' });
  assert.equal(Codex.followUps[0].selected, 'Cobalt');
  assert.equal(Codex.draft, 'Keep this draft');
  update(Codex, { type: 'started' });
  assert.equal(Codex.followUps.length, 0);
  assert.equal(taskStatus(task), 'Working');
});

test('multiple follow-ups label selections; empty options permit a free reply and reset removes prompts', () => {
  for (const end of [{ type: 'closed', message: 'lost' }, { type: 'reset', cancelled: false },
    { type: 'settled', aborted: true }, { type: 'settled', aborted: false, error: 'failed' }]) {
    const chat = freshChat();
    update(chat, { type: 'final', text: '', followUps: [{ title: 'Pick one', options: ['One'] }, { title: 'Why?', options: [] }] });
    chat.draft = 'Because.';
    assert.equal(replyText(chat), 'Because.');
    chat.followUps[0].selected = 'One';
    assert.equal(replyText(chat), 'Pick one\nOne\n\nBecause.');
    assert.equal(chat.entries[0].text, 'Pick one\nWhy?');
    update(chat, end);
    assert.equal(chat.followUps.length, 0);
  }
});

test('delegation appends to one draft without submitting, copying files or answering requests', () => {
  const project = freshProject(1, '/repo');
  const source = activeTask(project);
  const target = freshTask(2, 'Other', '/repo-feature');
  project.tasks.push(target);
  source.chats.Pi.files.push(new File(['hidden'], 'private'));
  source.reviews.push({ comment: 'not forwarded' });
  const chat = target.chats.Codex;
  chat.draft = 'preserve';
  chat.pending = true;
  assert.equal(addDraft(target, 'Codex', 'new'), false);
  chat.pending = false;
  update(chat, { type: 'dialog', id: 'same', method: 'confirm' });
  assert.equal(addDraft(target, 'Codex', 'new'), false);
  assert.equal(chat.questions.length, 1);
  dismiss(chat, 'same');
  target.done = true;
  assert.equal(addDraft(target, 'Codex', 'new'), false);
  target.done = false;
  assert.ok(addDraft(target, 'Codex', 'new'));
  assert.equal(target.agent, 'Codex');
  assert.equal(chat.draft, 'preserve\n\nnew');
  assert.equal(chat.entries.length + chat.files.length + target.reviews.length, 0);
  assert.equal(source.chats.Codex.draft, '');
  assert.equal(source.folder, '/repo');
  assert.equal(target.folder, '/repo-feature');
});

test('Pi accumulates successful tool patches and per-message usage only within the owning chat', () => {
  const { Pi, Codex } = freshTask(1, 'A', '/repo').chats;
  update(Pi, { type: 'started' });
  for (const id of ['one', 'two']) {
    update(Pi, { type: 'final', text: '', tokens: 7 });
    update(Pi, { type: 'tool', name: 'edit', id, state: 'running' });
    for (let i = 0; i < 2; i++) update(Pi, { type: 'tool', name: 'edit', id, state: 'done', patch: id });
  }
  update(Pi, { type: 'settled', aborted: false });
  update(Pi, { type: 'started' });
  update(Pi, { type: 'tool', name: 'edit', id: 'three', state: 'failed', patch: 'not applied' });
  assert.deepEqual(Pi.turns, [{ patch: 'one\ntwo' }, { patch: '' }]);
  assert.equal(Pi.tokens, 14);
  assert.equal(Codex.tokens, null);
  assert.deepEqual(Codex.turns, []);
});

test('Codex aggregates replace rather than duplicate totals, quota and turn patches', () => {
  const chat = freshChat();
  update(chat, { type: 'started' });
  for (const n of [10, 20]) {
    update(chat, { type: 'patch', patch: String(n) });
    update(chat, { type: 'tokens', total: n });
    update(chat, { type: 'quota', windows: [{ used: n }] });
  }
  update(chat, { type: 'settled', aborted: false });
  update(chat, { type: 'patch', patch: 'late' });
  update(chat, { type: 'started' });
  update(chat, { type: 'patch', patch: 'next' });
  assert.deepEqual(chat.turns, [{ patch: '20' }, { patch: 'next' }]);
  assert.equal(chat.tokens, 20);
  assert.deepEqual(chat.quota, [{ used: 20 }]);
  update(chat, { type: 'reset', cancelled: false });
  assert.equal(chat.tokens, null);
  assert.deepEqual(chat.turns, []);
  assert.deepEqual(chat.quota, []);
});

test('rejected model changes leave the previous model selected', () => {
  const chat = freshChat();
  chat.model = { id: 'first' };
  chat.switchingModel = true;
  update(chat, { type: 'rejected', command: 'set_model', text: 'unavailable' });
  assert.equal(chat.model.id, 'first');
  assert.equal(chat.switchingModel, false);
  assert.equal(chat.modelError, 'unavailable');
});

test('authoritative text replaces streamed text; only settling ends a run', () => {
  const chat = freshChat();
  chat.pending = true;
  update(chat, { type: 'started' });
  update(chat, { type: 'delta', text: 'two' });
  update(chat, { type: 'delta', text: ' chunks' });
  assert.equal(chat.entries[0].text, 'two chunks');
  update(chat, { type: 'final', text: 'final answer' });
  update(chat, { type: 'handled' });
  assert.deepEqual(chat.entries, [{ type: 'assistant', text: 'final answer' }]);
  assert.equal(chat.running, true);
  update(chat, { type: 'settled', aborted: false });
  assert.equal(chat.running || chat.pending, false);
});

test('interleaved tools and timed-out dialogs use their own IDs', () => {
  const chat = freshChat();
  for (const id of ['a', 'b']) {
    update(chat, { type: 'tool', name: 'read', state: 'running', id });
    update(chat, { type: 'dialog', id, method: 'input', title: 'Test' });
  }
  update(chat, { type: 'tool', name: 'read', state: 'done', id: 'b' });
  dismiss(chat, 'a');
  dismiss(chat, 'a');
  assert.equal(chat.questions[0].id, 'b');
  assert.deepEqual(chat.entries.map(e => e.state), ['running', 'done']);
  update(chat, { type: 'closed', message: 'lost connection' });
  assert.deepEqual(chat.questions, []);
  assert.equal(chat.entries[0].state, 'failed');
  assert.equal(chat.open, false);
});

test('rejected prompts and cancelled resets preserve the conversation', () => {
  const chat = freshChat();
  chat.open = chat.pending = true;
  update(chat, { type: 'rejected', command: 'prompt', text: 'error' });
  assert.equal(chat.pending, false);
  update(chat, { type: 'reset', cancelled: true });
  assert.equal(chat.entries[0].text, 'error');
  update(chat, { type: 'reset', cancelled: false });
  assert.equal(chat.open, true);
  assert.equal(chat.entries.length, 0);
});
