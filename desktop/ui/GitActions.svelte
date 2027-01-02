<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';

  type Action = 'commit' | 'push' | 'pr';
  type Plan = { branch: string; head: string | null; files?: { path: string }[]; remote?: string };
  const labels = { commit: 'Commit staged files', push: 'Push to origin', pr: 'Create pull request' };
  let { projectId, taskId, refresh }: { projectId: number; taskId: number; refresh: () => void } = $props();
  let dialog: HTMLDialogElement;
  let action = $state<Action>('commit');
  let plan = $state.raw<Plan>();
  let busy = $state(false);
  let error = $state('');
  let result = $state('');
  let title = $state('');
  let body = $state('');
  let base = $state('main');
  let ready = $derived(plan && !busy && (action === 'push' || title.trim() &&
    (action === 'commit' ? plan.files?.length : base.trim() && base.trim() !== plan.branch)));

  async function show(kind: Action) {
    action = kind;
    plan = undefined;
    error = result = title = body = '';
    dialog.showModal();
    busy = true;
    try { plan = await invoke<Plan>('git_plan', { projectId, taskId, action }); }
    catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function execute() {
    if (!ready) return;
    error = '';
    busy = true;
    try {
      result = await invoke<string>('git_execute', { projectId, taskId, expected: plan, title, body, base: base.trim() });
      plan = undefined;
      refresh();
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }
</script>

<div class="git-actions">
  <button class="icon" onclick={() => show('commit')}>Commit…</button>
  <button class="icon" onclick={() => show('push')}>Push…</button>
  <button class="icon" onclick={() => show('pr')}>PR…</button>
</div>

<dialog bind:this={dialog} aria-labelledby="git-title" oncancel={event => { if (busy) event.preventDefault(); }}>
  <h2 id="git-title">{labels[action]}</h2>
  {#if plan}
    <p>{plan.branch} · {plan.head?.slice(0, 10) ?? 'Initial commit'}</p>
    {#if action === 'commit'}
      <p>All staged changes in this worktree, including edits outside this task. No push.</p>
      {#if plan.files?.length}
        <code>{plan.files.map(f => JSON.stringify(f.path)).join('\n')}</code>
      {:else}<p>Stage a file in Changes first.</p>{/if}
    {:else}
      <p>Origin · {plan.remote}</p>
      {#if action === 'pr'}
        <label>Base branch<input bind:value={base} disabled={busy}/></label>
        <p>Uses the pushed branch. No automatic push or fork.</p>
      {:else}
        <p>Push this commit and its history to the same branch name on origin.</p>
      {/if}
    {/if}
    {#if action !== 'push'}
      <label>Title<input bind:value={title} disabled={busy}/></label>
      <label>Description<textarea rows="4" bind:value={body} disabled={busy}></textarea></label>
    {/if}
  {/if}
  {#if error}<p role="alert" class="error">{error}</p>{/if}
  {#if busy}<p>Working…</p>{/if}
  {#if result}<code>{result}</code>{/if}
  <div class="actions">
    <button disabled={busy} onclick={() => dialog.close()}>{plan ? 'Cancel' : 'Close'}</button>
    {#if plan}<button class="primary" disabled={!ready} onclick={execute}>{labels[action]}</button>{/if}
  </div>
</dialog>

<style>
  .git-actions { display: flex; }
  .icon { font-size: 12px; }
  code, .error { white-space: pre-wrap; overflow: auto; max-height: 25vh; }
</style>
