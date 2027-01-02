<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { freshTask, taskBusy, taskStatus, type Task } from './chat';
  import Icon from './Icon.svelte';

  let { projectId, folder, tasks = $bindable(), active, select }: {
    projectId: number; folder: string; tasks: Task[]; active: Task; select: (task: Task) => void;
  } = $props();
  let rows = $derived(tasks.map(task => ({ task, state: taskStatus(task) })));
  let dialog: HTMLDialogElement;
  let title = $state('');
  let editing = $state<Task>();
  let done = $state(false);
  let separate = $state(false);
  let branch = $state('');
  let saving = $state(false);
  let error = $state('');

  function show(task?: Task) {
    editing = task;
    title = task?.title ?? '';
    done = task?.done ?? false;
    separate = false;
    branch = '';
    error = '';
    dialog.showModal();
  }

  async function create(title: string, branch: string | null) {
    const info = await invoke<{ id: number; folder: string }>('create_task', { projectId, branch });
    const created = freshTask(info.id, title, info.folder);
    tasks.push(created);
    return created;
  }

  async function save(remove = false) {
    if (saving) return;
    const task = editing;
    if (task && taskBusy(task) && (remove || done !== task.done)) return;
    saving = true;
    error = '';
    try {
      if (remove && task) {
        if (tasks.length === 1) await create('General', null);
        await invoke('delete_task', { projectId, taskId: task.id });
        const wasActive = task.id === active.id;
        tasks = tasks.filter(t => t.id !== task.id);
        if (wasActive) select(tasks[0]);
      } else if (task) {
        task.title = title.trim();
        task.done = done;
      } else {
        select(await create(title.trim(), separate ? branch.trim() : null));
      }
      dialog.close();
    } catch (e) { error = String(e); }
    finally { saving = false; }
  }
</script>

<div class="section-title">Tasks
  <button class="icon" disabled={saving} aria-label="New task" title="New task" onclick={() => show()}><Icon name="plus" size={18}/></button>
</div>
<div class="tasks">
  {#each rows as { task, state } (task.id)}
    <div class="task-row">
      <button class={['nav', { chosen: task.id === active.id }]} onclick={() => select(task)} title={`${task.title} · ${task.folder}`}>
        {#if task.done}<Icon name="check" size={14}/>
        {:else}<span class={['dot', { working: state === 'Working', waiting: state === 'Waiting', reply: state === 'Question' }]}></span>{/if}
        {#if task.folder !== folder}<Icon name="branch" size={13}/>{/if}
        <span class="title">{task.title}</span>
        {#if state !== 'Open' && state !== 'Done'}<small class="highlight">{state}</small>{/if}
      </button>
      <button class="icon" title="Edit task" aria-label="Edit {task.title}" onclick={() => show(task)}><Icon name="edit" size={14}/></button>
    </div>
  {/each}
</div>

<dialog bind:this={dialog} aria-labelledby="task-title" oncancel={event => { if (saving) event.preventDefault(); }}>
  <form onsubmit={event => { event.preventDefault(); void save(); }}>
    <h2 id="task-title">{editing ? 'Edit task' : 'New task'}</h2>
    <label>Task name<input required bind:value={title} disabled={saving} placeholder="What are you working on?" /></label>
    {#if editing}
      <label class="toggle"><input type="checkbox" bind:checked={done} disabled={saving || taskBusy(editing)}/> Completed</label>
      <p>{editing.folder}</p>
      <p>Deleting clears chats, reviews, drafts, preview and automation. Terminal processes, worktrees and branches stay intact.</p>
    {:else}
      <label class="toggle"><input type="checkbox" bind:checked={separate} disabled={saving}/> New Git worktree</label>
      {#if separate}
        <label>New branch<input required bind:value={branch} disabled={saving} spellcheck="false" placeholder="feature/login" /></label>
        <p>Starts at HEAD in a sibling folder next to the repository, without uncommitted edits. The worktree and branch remain after deletion or quit.</p>
      {:else}
        <p>Separate Pi, Codex and Claude chats, sharing files in {folder}.</p>
      {/if}
    {/if}
    {#if error}<p class="error">{error}</p>{/if}
    <div class="actions">
      {#if editing}<button class="error" type="button" disabled={saving || taskBusy(editing)} onclick={() => save(true)}>Delete</button>{/if}
      <button type="button" disabled={saving} onclick={() => dialog.close()}>Cancel</button>
      <button class="primary" disabled={saving || !title.trim()}>{editing ? 'Save' : 'Create task'}</button>
    </div>
  </form>
</dialog>

<style>
  .tasks { overflow: auto; max-height: 24vh; flex: none; }
  .task-row { display: flex; align-items: center; gap: 2px; }
  .dot.reply { background: var(--mint); }
  .nav { min-width: 0; padding: 7px 10px; }
  .title { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; flex: 1; }
  .actions .error { margin-right: auto; }
</style>
