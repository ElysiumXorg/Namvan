<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { hasQuestion, inUse, openProject, waiting, type Project } from './chat';
  import Icon from './Icon.svelte';

  let { projects = $bindable(), current, activate }: {
    projects: Project[]; current: Project; activate: (id: number) => void;
  } = $props();
  let modal: HTMLDialogElement;
  let path = $state('');
  let saving = $state(false);
  let error = $state('');
  const mac = navigator.platform.startsWith('Mac');

  export function show() {
    path = '';
    error = '';
    modal.showModal();
  }

  function select(id: number) {
    activate(id);
    modal.close();
  }

  async function open(path: string | null) {
    if (saving) return;
    error = '';
    saving = true;
    try {
      const info = await invoke<Pick<Project, 'id' | 'folder'>>('open_project', { path });
      openProject(projects, info);
      select(info.id);
    } catch (e) {
      if (!modal.open) modal.showModal();
      error = String(e);
    } finally { saving = false; }
  }

  async function browse() {
    error = '';
    try {
      const picked = await invoke<string | null>('pick_folder', { folder: current.folder });
      if (picked) await open(picked);
    } catch (e) { error = String(e); }
  }

  async function close(project: Project) {
    if (saving) return;
    saving = true;
    error = '';
    try {
      const wasCurrent = project.id === current.id;
      await invoke('close_project', { projectId: project.id });
      projects = projects.filter(p => p.id !== project.id);
      if (wasCurrent) activate(projects[0]?.id ?? 0);
    } catch (e) { error = String(e); }
    finally { saving = false; }
  }

  onMount(() => { void open(null); });
</script>

<dialog bind:this={modal} class="projects" aria-labelledby="projects-title">
  <div class="detail-title">
    <h2 id="projects-title">Projects</h2>
    <button class="icon" aria-label="Done" onclick={() => modal.close()}><Icon name="close"/></button>
  </div>
  {#if projects.length}
    <div class="project-list">
      {#each projects as project (project.id)}
        <div class="project-row">
          <button class={['nav', { chosen: current.id === project.id }]} disabled={saving} onclick={() => select(project.id)}>
            <Icon name={current.id === project.id ? 'check' : 'folder'}/>
            <span>{project.folder}</span><small>{project.tasks.length} {project.tasks.length === 1 ? 'task' : 'tasks'}<br/>{waiting(project) ? 'Waiting' : hasQuestion(project) ? 'Question' : inUse(project) ? 'Working' : 'Idle'}</small>
          </button>
          <button class="icon" disabled={saving || inUse(project)}
            aria-label="Close {project.folder}" title="Close project and clear its temporary chats" onclick={() => close(project)}><Icon name="close"/></button>
        </div>
      {/each}
    </div>
    <p>Closing a project clears its tasks, temporary chats and drafts. Terminal sessions stay open.</p>
  {/if}
  <form onsubmit={event => { event.preventDefault(); void open(path); }}>
    <label>Open project folder<input placeholder="Absolute folder path" bind:value={path} required spellcheck="false" /></label>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions">
      {#if mac}<button type="button" disabled={saving} onclick={browse}><Icon name="folder"/> Browse…</button>{/if}
      <button class="primary" disabled={saving || !path}>Open</button>
    </div>
  </form>
</dialog>
