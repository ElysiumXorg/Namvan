// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import assert from 'node:assert/strict';
import test from 'node:test';
import { prepare } from '../ui/attachments.ts';

const png = new File([Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10)], 'sample.png');

test('images use native content blocks and text attachments retain UTF-8 and filenames', async () => {
  const file = new File(['one\n🧪'], 'a "quote".txt');
  const { message, images } = await prepare('look', [file, png]);
  assert.deepEqual(images, ['data:image/png;base64,iVBORw0KGgo=']);
  assert.deepEqual(JSON.parse(message.split('\n').at(-1)), [{ name: file.name, content: 'one\n🧪' }]);
  assert.ok(!message.includes('base64'));
  assert.ok((await prepare('', [png])).message);
  assert.deepEqual(await prepare('  exact\n', []), { message: '  exact\n', images: [] });
});

test('unsupported files or text-only models fail before submitting', async () => {
  await assert.rejects(prepare('look', [png], false), /accepts images/);
  for (const byte of [0, 255]) {
    await assert.rejects(prepare('look', [new File([Uint8Array.of(byte)], 'binary.png')]), /Unsupported file/);
  }
});
