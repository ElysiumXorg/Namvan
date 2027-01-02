// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { editText, excerpt, locate, parseDiff, reviewDraft, sameView } from '../ui/diff.ts';

test('editor preserves line endings, BOM and missing final newline and detects mixed files', () => {
  for (const original of ['', 'one\n', '\uFEFFone\r\ntwo', 'one\rtwo\r']) {
    const { text, ending, mixed } = editText(original);
    assert.equal(mixed, false);
    assert.ok(!text.includes('\r'));
    assert.equal(text.replaceAll('\n', ending), original);
  }
  assert.equal(editText('one\r\ntwo\n').mixed, true);
});

test('diff numbers follow each hunk, including added lines that resemble file headers', () => {
  const patch = ['--- a/file', '+++ b/file', '@@ -2,2 +2,3 @@', ' a', '-old', '\\ No newline at end of file',
    '+++ new', '+', '@@ -12 +13 @@ end', '-before', '+after', ''].join('\n');
  const { blocks, added, removed } = parseDiff(patch);
  assert.equal(added, 3);
  assert.equal(removed, 2);
  assert.equal(blocks.map(b => b.text).join(''), patch);
  assert.equal(blocks[2].before, '2\n');
  assert.equal(blocks[2].after, '2\n');
  assert.equal(blocks[5].after, '3\n4\n');
  assert.equal(blocks.at(-2).before, '12\n');
  assert.equal(blocks.at(-1).after, '13\n');
});

test('metadata, binary notices and combined diffs stay verbatim', () => {
  for (const patch of ['Binary files a/file and b/file differ\n', 'new file mode 100644\n',
    '@@@ -1 -1 +1,2 @@@\n++name\n--old\n']) {
    const { blocks, added, removed } = parseDiff(patch);
    assert.equal(blocks.map(b => b.text).join(''), patch);
    assert.equal(added + removed, 0);
  }
  assert.deepEqual(parseDiff('').blocks, []);
});

test('range review sends the literal path and anchored rows, never context or headers', () => {
  const { blocks } = parseDiff('--- a/f\n+++ b/f\n@@ -3,2 +3,3 @@ hidden\n context\n-old\n+new\n+more\n');
  const lines = excerpt(blocks, 2, 1);
  assert.deepEqual(lines, [{ before: 4, after: null, text: '-old' }, { before: null, after: 4, text: '+new' }]);
  assert.equal(locate(blocks, lines), 1);
  const note = { path: 'a\n"b', kind: 'unstaged', lines, comment: 'verify' };
  const prompt = reviewDraft(note, 'Codex');
  assert.match(prompt, /Do not edit/);
  assert.match(prompt, /My comment: verify/);
  assert.doesNotMatch(prompt, /hidden|context|more|@@/);
  assert.deepEqual(JSON.parse(prompt.split('\n')[2]), { path: note.path, lines });
  assert.match(reviewDraft(note, 'Pi'), /verify the revision/);
  for (const changed of ['@@ -4 +4 @@\n-old\n+fixed', '@@ -5 +5 @@\n-old\n+new', '@@ -4 +4,0 @@\n-old', '']) {
    assert.equal(locate(parseDiff(changed).blocks, lines), undefined);
  }
});

test('refresh keeps the same Git view and locates a saved range deep in a new preview', () => {
  const file = { path: 'catalog.csv', kind: 'untracked', status: '?' };
  const patch = '@@ -0,0 +1,12000 @@\n' + Array.from({ length: 12000 }, (_, i) => `+row ${i + 1}\n`).join('');
  const lines = excerpt(parseDiff(patch).blocks, 11987, 11989);
  assert.deepEqual(lines.map(row => row.after), [11988, 11989, 11990]);
  assert.ok(sameView({ ...file }, file));
  assert.equal(locate(parseDiff(patch).blocks, lines), 11987);
  assert.equal(locate(parseDiff(patch.replace('row 11989', 'changed')).blocks, lines), undefined);
  assert.ok(!sameView(file, undefined));
  assert.ok(!sameView(file, { ...file, path: 'other.csv' }));
  assert.ok(!sameView({ ...file, kind: 'unstaged' }, { ...file, kind: 'staged' }));
});

test('tool patches keep adjacent file headers out of the selected source lines', () => {
  const { blocks, added, removed } = parseDiff('@@ -0,0 +1,2 @@\n+a\n+b\n--- file\n+++ file\n@@ -7 +7 @@\n-c\n+d\n');
  assert.equal(added, 3);
  assert.equal(removed, 1);
  assert.deepEqual(excerpt(blocks, 1, 1), [{ before: null, after: 2, text: '+b' }]);
  assert.deepEqual(excerpt(blocks, 2, 3).map(l => l.text), ['-c', '+d']);
});
