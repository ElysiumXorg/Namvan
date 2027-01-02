<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { tick } from 'svelte';
  import Icon from './Icon.svelte';
  import { addResource, type Agent, type Chat, type Catalog } from './chat';

  let { agent, chat, load }: { agent: Agent; chat: Chat; load: (kind: Catalog) => void } = $props();
  let dialog: HTMLDialogElement;
  let search: HTMLInputElement;
  let visible = $state(false);
  let kind = $state<Catalog>('skills');
  let query = $state('');
  let matches = $derived((chat[kind] ?? []).filter(item =>
    `${item.server ?? ''} ${item.name} ${item.description ?? ''}`.toLowerCase().includes(query.trim().toLowerCase())));

  function tab(next: Catalog) {
    kind = next;
    query = '';
    chat.catalogError = '';
    if (!chat[kind] && !chat.loadingCatalog) load(kind);
    void tick().then(() => search?.focus());
  }

  export function show() {
    visible = true;
    dialog.showModal();
    tab('skills');
  }
</script>

<dialog bind:this={dialog} aria-labelledby="resources-title" onclose={() => { visible = false; query = ''; }}>
  <div class="detail-title">
    <h2 id="resources-title">{agent} tools</h2>
    <button class="icon" aria-label="Refresh catalog" disabled={chat.loadingCatalog} onclick={() => load(kind)}><Icon name="refresh"/></button>
    <button class="icon" aria-label="Close catalog" onclick={() => dialog.close()}><Icon name="close"/></button>
  </div>
  {#if agent === 'Codex'}
    <div class="tabs">
      <button aria-pressed={kind === 'skills'} disabled={chat.loadingCatalog} onclick={() => tab('skills')}>Skills</button>
      <button aria-pressed={kind === 'mcp'} disabled={chat.loadingCatalog} onclick={() => tab('mcp')}>MCP tools</button>
    </div>
    <p>Listing MCP tools can connect to configured servers. Selecting a tool adds a request to the draft, not a direct tool call.</p>
  {:else}<p>Choose a skill to prefix your draft with its Pi command.</p>{/if}
  <input type="search" aria-label="Find a skill or tool" placeholder="Search…" bind:this={search} bind:value={query}/>
  {#if chat.catalogError}<p role="alert" class="error">{chat.catalogError}</p>
  {:else if chat.loadingCatalog}<p>Loading…</p>
  {:else if visible}
    <div class="catalog">
      {#each matches as item}
        <button class="nav" disabled={!item.name} onclick={() => { addResource(chat, agent, kind, item); dialog.close(); }}>
          <span>{item.server ? `${item.server} · ` : ''}{item.name}{#if item.description}<small>{item.description}</small>{/if}</span>
        </button>
      {:else}<p>{query ? 'No matches.' : 'No entries reported by this agent.'}</p>{/each}
    </div>
  {/if}
  <p>Review the draft and any attachments before sending.</p>
</dialog>

<style>
  dialog { width: min(510px, 90vw); }
  h2 { flex: 1; }
  .tabs { display: flex; gap: 6px; margin-top: 12px; }
  [aria-pressed=true] { color: var(--mint); border-color: var(--mint); }
  .catalog { max-height: 40vh; overflow-y: auto; margin-top: 8px; }
  .nav span { overflow-wrap: anywhere; }
  small { display: block; }
</style>
