// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

// File objects come from the picker or clipboard. Only read them on Send;
// the transcript keeps names, not a second copy of the contents.
export async function prepare(draft: string, files: readonly File[], supportsImages?: boolean) {
  const texts: { name: string; content: string }[] = [];
  const images: string[] = [];
  for (const file of files) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const signature = String.fromCharCode(...bytes.subarray(0, 12));
    const mime = signature.startsWith('\x89PNG\r\n\x1a\n') ? 'png'
      : signature.startsWith('\xff\xd8\xff') ? 'jpeg'
      : /^GIF8[79]a/.test(signature) ? 'gif'
      : signature.startsWith('RIFF') && signature.slice(8) === 'WEBP' ? 'webp' : '';
    if (mime) {
      if (supportsImages === false) throw new Error(`Choose a model that accepts images for ${file.name}.`);
      let binary = '';
      for (let start = 0; start < bytes.length; start += 8192) {
        binary += String.fromCharCode(...bytes.subarray(start, start + 8192));
      }
      images.push(`data:image/${mime};base64,${btoa(binary)}`);
    } else {
      try {
        if (bytes.includes(0)) throw new Error();
        texts.push({ name: file.name, content: new TextDecoder('utf-8', { fatal: true }).decode(bytes) });
      } catch {
        throw new Error(`Unsupported file: ${file.name}. Choose UTF-8 text, PNG, JPEG, GIF or WebP.`);
      }
    }
  }
  let message = draft.trim() ? draft : 'Please review the attached files.';
  if (texts.length) message += `\n\nAttached text files (JSON):\n${JSON.stringify(texts)}`;
  return { message, images };
}
