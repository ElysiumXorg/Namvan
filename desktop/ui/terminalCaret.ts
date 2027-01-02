// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

// xterm draws the visible cursor. On macOS, WebKit also animates a native
// insertion point in its transparent input, even with cursorBlink off.
export function quietTerminalCaret(input: HTMLTextAreaElement) {
  if (CSS.supports('caret-animation', 'manual')) {
    input.style.setProperty('caret-animation', 'manual');
    return;
  }

  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  let idle = 0, frame = 0, restore = 0;
  let composing = false;

  function resume() {
    if (!restore) return;
    clearTimeout(restore);
    restore = 0;
    input.readOnly = false;
  }

  function cancel() {
    clearTimeout(idle);
    cancelAnimationFrame(frame);
    resume();
  }

  function pause() {
    const selection = document.getSelection();
    const pos = input.selectionStart;
    if (composing || input.readOnly || document.activeElement !== input || !document.hasFocus()
      || pos !== input.selectionEnd || !selection?.isCollapsed) return;

    // Re-establish only the collapsed caret as non-editable for this paint.
    // Restore editability on the next task (or earlier on input). Never blur,
    // insert dummy text, or leave the helper read-only while idle.
    input.readOnly = true;
    restore = window.setTimeout(resume, 0);
    selection.removeAllRanges();
    input.setSelectionRange(pos, pos);
  }

  function schedule() {
    cancel();
    if (!composing) idle = window.setTimeout(() => { frame = requestAnimationFrame(pause); }, 500);
  }

  for (const event of ['keydown', 'beforeinput', 'blur']) input.addEventListener(event, cancel, options);
  for (const event of ['focus', 'keyup', 'input', 'paste']) input.addEventListener(event, schedule, options);
  input.addEventListener('compositionstart', () => { composing = true; cancel(); }, options);
  input.addEventListener('compositionend', () => { composing = false; schedule(); }, options);
  window.addEventListener('focus', schedule, { signal: listeners.signal });
  window.addEventListener('blur', cancel, { signal: listeners.signal });
  return () => { listeners.abort(); cancel(); };
}
