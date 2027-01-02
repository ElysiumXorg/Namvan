<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { tick } from 'svelte';
  import { editText } from './diff';

  let { projectId, taskId, refresh }: { projectId: number; taskId: number; refresh: () => void } = $props();
  let dialog: HTMLDialogElement;
  let input = $state<HTMLTextAreaElement>();
  let path = $state('');
  let original = $state<string>();
  let source = $derived(original == null ? undefined : editText(original));
  let draft = $state('');
  let dirty = $derived(source && draft !== source.text);
  let busy = $state(false);
  let error = $state('');

  export async function show(file: string) {
    path = file;
    busy = true;
    dialog.showModal();
    try {
      original = await invoke<string>('edit_read', { projectId, taskId, path });
      draft = source!.text;
    } catch (e) { error = String(e); }
    finally { busy = false; }
    await tick();
    input?.focus();
  }

  async function save() {
    if (!dirty || !source || busy) return;
    busy = true;
    error = '';
    try {
      const text = draft.replaceAll('\n', source.ending);
      await invoke('edit_save', { projectId, taskId, path, original, text });
      dialog.close();
      refresh();
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="editor-title" oncancel={e => { if (dirty || busy) e.preventDefault(); }}
  onclose={() => { original = undefined; draft = error = path = ''; }}>
  <h2 id="editor-title">Edit working file</h2>
  <p class="path">{path}</p>
  {#if source}
    <textarea aria-label="File contents" bind:this={input} bind:value={draft} readonly={busy} wrap="off" spellcheck="false" autocorrect="off" autocapitalize="off"
      onkeydown={e => { if ((e.metaKey || e.ctrlKey) && e.key === 's' && !e.isComposing) { e.preventDefault(); void save(); } }}></textarea>
    <p>UTF-8 · {source.mixed ? 'Mixed endings will be normalized to ' : ''}{source.label} · Does not stage changes or send text to agents.</p>
  {:else if busy}<p>Opening…</p>{/if}
  {#if error}<p role="alert" class="error">{error}</p>{/if}
  <div class="actions">
    <button disabled={busy} onclick={() => dialog.close()}>{dirty ? 'Discard edits' : 'Close'}</button>
    <button class="primary" disabled={busy || !dirty} onclick={save}>Save file</button>
  </div>
</dialog>

<style>
  dialog { width: min(920px, 90vw); }
  .path { white-space: pre-wrap; }
  textarea { height: 56vh; font: 13px/1.55 var(--mono); tab-size: 4; resize: none; }
</style>
