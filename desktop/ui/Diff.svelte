<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { agents, canDraft, type Agent, type Task, type Turn } from './chat';
  import Icon from './Icon.svelte';
  import GitActions from './GitActions.svelte';
  import Editor from './Editor.svelte';
  import Patch from './Patch.svelte';
  import { groups, parseDiff, excerpt, locate, reviewDraft, sameView, type Change, type Changes, type Review } from './diff';

  let { projectId, task, draft, close }: {
    projectId: number; task: Task; draft: (task: Task, agent: Agent, text: string) => void; close: () => void;
  } = $props();
  let changes = $state.raw<Changes>();
  let sections = $derived(groups.map(group => ({ ...group, files: changes?.files.filter(f => f.kind === group.kind) ?? [] })));
  let selected = $state.raw<Change>();
  let text = $state<string>();
  let preview = $derived(text == null ? undefined : parseDiff(text));
  let error = $state('');
  let loading = $state(false);
  let staging = $state(false);
  let expanded = $state(false);
  let editor: Editor;
  let revision = 0;
  let view = $state<'workspace' | 'reviews' | 'mine' | Turn>('workspace');
  let mine = $derived(task.reviews.filter(note => note.mine));
  let selection = $derived(task.selection);
  let start = $derived(selection && sameView(selection, selected) && preview
    ? locate(preview.blocks, selection.lines) : undefined);
  let anchor: number | undefined;

  async function show(file: Change, keepView = false) {
    const request = ++revision;
    selected = file;
    // Keep the scroll container and comment editor mounted across refreshes.
    if (!keepView) {
      anchor = undefined;
      text = undefined;
    }
    error = '';
    try {
      const result = await invoke<string>('git_patch', { projectId, taskId: task.id, path: file.path, kind: file.kind });
      if (request !== revision) return;
      if (result !== text) anchor = undefined;
      text = result;
    } catch (e) {
      if (request !== revision) return;
      text = undefined;
      error = String(e);
    } finally { if (request === revision) loading = false; }
  }

  export function isExpanded() { return expanded; }

  export async function refresh() {
    const request = ++revision;
    const wanted = selection ?? selected;
    loading = true;
    error = '';
    try {
      const result = await invoke<Changes>('git_changes', { projectId, taskId: task.id });
      if (request !== revision) return;
      changes = result;
      const file = result.files.find(f => sameView(f, wanted)) ?? result.files.find(f => f.path === wanted?.path);
      if (file) return show(file, sameView(file, selected));
      selected = text = undefined;
      loading = false;
    } catch (e) {
      if (request !== revision) return;
      changes = selected = text = undefined;
      error = String(e);
      loading = false;
    }
  }

  async function stage() {
    if (!selected || text == null || loading || staging) return;
    staging = true;
    try {
      await invoke('git_stage', { projectId, taskId: task.id, path: selected.path, kind: selected.kind, preview: text });
      await refresh();
    } catch (e) { error = String(e); }
    finally { staging = false; }
  }

  function choose(row: number, extend: boolean) {
    if (!selected || !preview) return;
    if (!extend || start == null) anchor = row;
    const lines = excerpt(preview.blocks, anchor ?? start ?? row, row);
    task.selection = { path: selected.path, kind: selected.kind, lines, comment: '', mine: false };
  }

  function save(note: Review) {
    if (!task.reviews.includes(note)) task.reviews.push(note);
  }

  function check(note: Review) {
    // Locate the saved lines in a fresh patch, never in the cached preview.
    text = undefined;
    task.selection = note;
    view = 'workspace';
    void refresh();
  }

  function handoff(note: Review, agent: Agent) {
    save(note);
    expanded = false;
    draft(task, agent, reviewDraft(note, agent));
  }

  // A New chat discards its turn history, not task-owned review notes.
  $effect(() => {
    if (typeof view !== 'string' && !agents.some(a => task.chats[a].turns.includes(view as Turn))) view = 'workspace';
  });
  onMount(() => { void refresh(); });
</script>

{#snippet quote(note: Review)}
  <small>{note.path} · {note.kind}{note.mine ? ' · My edit' : ''}</small>
  <pre>{note.lines.map(l => `${l.before ?? ' '}\t${l.after ?? ' '}\t${l.text}`).join('\n')}</pre>
{/snippet}

{#snippet send(note: Review)}
  {#each agents.filter(name => name !== 'Pi') as reviewer}
    <button disabled={!canDraft(task, reviewer)} onclick={() => handoff(note, reviewer)} title="Add these lines and comment to the {reviewer} draft">Review with {reviewer}</button>
  {/each}
  <button disabled={!canDraft(task, 'Pi')} onclick={() => handoff(note, 'Pi')} title="Add these lines and comment to the Pi draft">To Pi</button>
{/snippet}

<section class={['changes', { expanded }]} aria-label="Git changes">
  <div class="heading">
    <strong>Changes</strong>
    <select aria-label="Change source" bind:value={view}>
      <option value="workspace">Workspace</option>
      <option value="reviews">Reviews ({task.reviews.length})</option>
      <option value="mine">My edits ({mine.length})</option>
      {#each agents as agent}
        {#if task.chats[agent].turns.length}
          <optgroup label="Reported by {agent}">
            {#each task.chats[agent].turns as turn, i}
              <option value={turn}>{agent} · Turn {i + 1}{turn.patch ? '' : ' · No patch'}</option>
            {/each}
          </optgroup>
        {/if}
      {/each}
    </select>
    <button class="icon" title="Refresh" aria-label="Refresh changes" disabled={loading || staging} onclick={refresh}><Icon name="refresh"/></button>
    <button class="icon" title={expanded ? 'Restore panel' : 'Expand changes'} aria-label={expanded ? 'Restore panel' : 'Expand changes'}
      onclick={() => { expanded = !expanded; }}><Icon name={expanded ? 'restore' : 'expand'}/></button>
    <button class="icon" title="Close" aria-label="Close changes" onclick={close}><Icon name="close"/></button>
  </div>
  {#if typeof view !== 'string'}
    <div class="hint">Agent-reported patches only. Shell commands and other tools may not report edits.</div>
    {#if view.patch}<Patch blocks={parseDiff(view.patch).blocks}/>{:else}<p>No patch reported for this turn.</p>{/if}
  {:else if view !== 'workspace'}
    <div class="reviews">
      {#each view === 'mine' ? mine : task.reviews as note (note)}
        <article>
          {@render quote(note)}
          {#if note.comment}<div class="comment">{note.comment}</div>{/if}
          <div class="controls">
            <button onclick={() => check(note)}>Recheck</button>
            {@render send(note)}
            <button class="icon" aria-label="Remove review" onclick={() => {
              if (selection === note) task.selection = undefined;
              task.reviews = task.reviews.filter(n => n !== note);
            }}><Icon name="close"/></button>
          </div>
        </article>
      {:else}
        <p>{view === 'mine' ? 'Mark your own lines in Workspace. Namvan does not guess authorship.' : 'Select line numbers in Workspace to add a review.'}</p>
      {/each}
    </div>
  {:else}
    {#if changes}
      <div class="branch" title={changes.branch}>
        <Icon name="branch"/><span>{changes.branch}</span>
        {#if !staging}<GitActions {projectId} taskId={task.id} {refresh}/>{/if}
      </div>
      {#if changes.files.length}
        <div class="files">
          {#each sections as section}
            {#if section.files.length}
              <h3>{section.title} <span>{section.files.length}</span></h3>
              {#each section.files as file}
                <button class={['nav', { chosen: file === selected }]} disabled={loading || staging} title={file.path}
                  aria-pressed={file === selected} onclick={() => { task.selection = undefined; void show(file); }}>
                  <b class={file.kind === 'untracked' ? 'A' : file.status}>{file.status}</b><span>{file.path}</span>
                </button>
              {/each}
            {/if}
          {/each}
        </div>
      {/if}
    {/if}
    {#if loading && !preview}<p>Checking this project…</p>
    {:else if error}<p class="error" role="alert">{error}</p>
    {:else if !changes?.files.length}<p>No changes in this project.</p>
    {:else if !selected}<p>{selection ? 'This path is no longer in the list.' : 'All changes in this folder, including other tasks. Select a file to view its diff.'}</p>
    {:else}
      <div class="file-title">
        <span title={selected.path}>{selected.path}</span>
        {#if preview && (preview.added || preview.removed)}
          <b class="A">+{preview.added}</b><b class="D">−{preview.removed}</b>
        {/if}
        {#if preview && selected.status !== 'D'}
          <button class="icon" title="Edit working file" disabled={loading || staging} onclick={() => { if (selected) void editor.show(selected.path); }}>Edit…</button>
        {/if}
        {#if preview && (selected.kind === 'unstaged' || selected.kind === 'untracked')}
          <button class="icon" disabled={loading || staging} onclick={stage}>Stage file</button>
        {/if}
      </div>
      {#if !preview}<p>Loading diff…</p>
      {:else if !preview.blocks.length}<p>No diff available. Refresh to check for changes.</p>
      {:else}
        <Patch blocks={preview.blocks} {start} count={selection?.lines.length} select={choose}/>
        {#if !selection && (preview.added || preview.removed)}<div class="hint">Click a line number to review · Shift-click for a range</div>{/if}
      {/if}
    {/if}
    {#if selection && !error && (preview || (!selected && !loading))}
      {const note = $derived(selection)}
      <article>
        <div class="controls">
          <small class={{ error: start == null }}>{start == null ? 'Changed or moved · original excerpt' : `${note.lines.length} selected · matches current diff`}</small>
          <button class="icon" aria-label="Clear selection" onclick={() => { task.selection = undefined; }}><Icon name="close"/></button>
        </div>
        {#if start == null}{@render quote(note)}{/if}
        <textarea rows="2" aria-label="Review comment" placeholder="Comment on these lines…" bind:value={note.comment}></textarea>
        <div class="controls">
          <label class="toggle"><input type="checkbox" bind:checked={note.mine} onchange={event => { if (event.currentTarget.checked) save(note); }}/> My edit</label>
          <button disabled={task.reviews.includes(note)} onclick={() => save(note)}>{task.reviews.includes(note) ? 'Saved' : 'Save'}</button>
          {@render send(note)}
        </div>
      </article>
    {/if}
  {/if}
</section>
<Editor bind:this={editor} {projectId} taskId={task.id} {refresh}/>

<style>
  .changes { display: flex; flex-direction: column; min-height: 0; min-width: 0; border-left: 1px solid var(--line); background: #161819; }
  .heading, .branch, .file-title { display: flex; align-items: center; gap: 7px; padding: 0 13px; flex: none; border-bottom: 1px solid var(--line); font-size: 13px; }
  .heading { height: 57px; }
  select { margin: 0 auto 0 0; min-width: 0; width: auto; padding: 4px; font-size: 12px; }
  .branch, .file-title { min-height: 39px; color: var(--muted); background: #1c1f20; }
  .file-title { font-size: 12px; color: #dde2df; }
  .branch span, .file-title span, .nav span { flex: 1; overflow: hidden; white-space: pre; text-overflow: ellipsis; }
  .files { overflow: auto; flex: none; max-height: 28%; padding: 0 9px 9px; border-bottom: 1px solid var(--line); }
  h3 { margin: 12px 7px 4px; }
  .nav { font-size: 12px; padding: 5px 8px; border-radius: 5px; }
  b { font: 12px var(--mono); color: #efbc77; }
  .A { color: var(--mint); }
  .D, .U { color: #ffaaa4; }
  p { padding: 20px 15px; font-size: 13px; white-space: pre-wrap; overflow-wrap: anywhere; overflow: auto; }
  .hint { color: var(--muted); font-size: 12px; padding: 9px 13px; border-top: 1px solid var(--line); }
  .reviews { overflow: auto; }
  article { background: var(--panel); padding: 8px 14px; border-top: 1px solid var(--line); font-size: 13px; overflow-wrap: anywhere; }
  .changes > article { overflow: auto; flex: none; max-height: 34%; }
  .controls { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .controls button { font-size: 12px; padding: 4px 7px; }
  .controls .icon { margin-left: auto; }
  .controls label { margin: 0 auto 0 0; font-size: 12px; }
  pre { background: #161819; padding: 8px; margin: 6px 0; overflow: auto; font: 12px/20px var(--mono); tab-size: 5; max-height: 16vh; }
  textarea { margin: 5px 0 9px; padding: 6px; font-size: 13px; background: #181b1c; border-radius: 6px; }
  textarea:focus { outline: 1px solid var(--mint); }
  .comment { white-space: pre-wrap; margin-bottom: 10px; }
  @media (max-width: 1040px) {
    .changes { position: absolute; right: 0; inset-block: 0; width: min(600px, 85vw); box-shadow: -18px 0 60px #0005; }
  }
  .changes.expanded { position: absolute; inset: 0; width: 100%; }
</style>
