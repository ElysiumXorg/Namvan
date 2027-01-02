<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import Icon from './Icon.svelte';
  import { agents, type Task, type Agent } from './chat';

  let { projectId, task, sessions, run, inspect }: {
    projectId: number; task: Task; sessions: { name: string; running: boolean; pid: number; exitCode: number | null }[];
    run: (projectId: number, task: Task) => Promise<void>; inspect: (name: string) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let opening = $state(false);
  let error = $state('');
  let script = $state('');
  let after = $state<Agent | ''>('');
  let automation = $derived(task.automation);
  let last = $derived(automation.last && sessions.find(s => s.pid === automation.last?.pid && s.name === automation.last.name));
  let changed = $derived(script !== automation.script || after !== automation.after);

  function show() {
    error = '';
    script = automation.script;
    after = automation.after;
    dialog.showModal();
  }

  async function preview(address: string | null) {
    if (opening) return;
    opening = true;
    error = '';
    try {
      await invoke('web_preview', { projectId, taskId: task.id, address });
      if (address) dialog.close();
    } catch (e) { error = String(e); }
    finally { opening = false; }
  }

  function save() {
    automation.script = script;
    automation.after = script.trim() ? after : '';
    after = automation.after;
    automation.error = '';
  }
</script>

<button class={['icon tools', { highlight: automation.after, error: automation.error }]}
  title="Web preview and automation" aria-label="Task tools" onclick={show}>
  <Icon name="controls"/> Tools{automation.error ? ' !' : automation.after ? ' •' : ''}
</button>
<dialog bind:this={dialog} aria-labelledby="task-tools-title" oncancel={e => { if (opening) e.preventDefault(); }}>
  <div class="detail-title">
    <h2 id="task-tools-title">Tools · {task.title}</h2>
    <button class="icon" aria-label="Close task tools" disabled={opening} onclick={() => dialog.close()}><Icon name="close"/></button>
  </div>
  <p>{task.folder}</p>
  <form onsubmit={e => { e.preventDefault(); void preview(task.preview); }}>
    <label>Web preview<input type="url" required bind:value={task.preview} autocomplete="off" spellcheck="false" placeholder="http://localhost:5173/"/></label>
    <p>Open a running local site in a separate private window. The site may load external resources.</p>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions">
      <button type="button" disabled={opening} onclick={() => preview(null)}>Close preview</button>
      <button disabled={opening || !task.preview.trim()}>Open preview</button>
    </div>
  </form>
  <label>Automation<textarea rows="3" placeholder="Shell command to run in this task" spellcheck="false" autocorrect="off" autocapitalize="off" bind:value={script}></textarea></label>
  <label>Run<select bind:value={after}>
    <option value="">Manually</option>
    {#each agents as agent}<option value={agent}>After each successful {agent} turn</option>{/each}
  </select></label>
  <p>Runs as /bin/sh in a new private daemon terminal. No chat text is substituted. Commands can change files and appear in process lists. Settings last until quit.</p>
  {#if automation.after}<p class="highlight">Active after {automation.after} turns. Save changes to update or disable.</p>{/if}
  {#if automation.error}<p class="error" role="alert">{automation.error}</p>{/if}
  {#if last}
    <button class="icon result" onclick={() => { if (last) { dialog.close(); inspect(last.name); } }}>View {last.name} · {last.running ? 'Running' : `Exit ${last.exitCode ?? '—'}`}</button>
  {/if}
  <div class="actions">
    <button disabled={automation.starting || !changed || (task.done && !!after)} onclick={save}>Save automation</button>
    <button class="primary" disabled={task.done || automation.starting || !script.trim() || changed} onclick={() => run(projectId, task)}>Run now</button>
  </div>
</dialog>

<style>
  .tools { margin-left: auto; font-size: 12px; gap: 5px; }
  dialog { width: min(465px, 90vw); font-size: 14px; font-weight: 400; letter-spacing: normal; user-select: text; }
  form { padding-bottom: 16px; border-bottom: 1px solid var(--line); }
  textarea { font: 13px/1.45 var(--mono); }
  .result { margin-top: 8px; color: var(--mint); }
</style>
