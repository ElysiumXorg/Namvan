<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import type { Agent, Chat, Model } from './chat';
  import Icon from './Icon.svelte';

  let { agent, chat, refresh, choose }: {
    agent: Agent; chat: Chat; refresh: () => void; choose: (model: Model) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let search: HTMLInputElement;
  let query = $state('');
  let visible = $state(false);
  let results = $derived(chat.models.filter(m => `${m.provider ?? ''} ${m.name} ${m.id}`.toLowerCase().includes(query.trim().toLowerCase())));

  export function show() {
    query = '';
    visible = true;
    dialog.showModal();
    search.focus();
    if (!chat.models.length) refresh();
  }
</script>

<dialog bind:this={dialog} aria-labelledby="models-title" onclose={() => { visible = false; }}>
  <div class="detail-title">
    <h2 id="models-title">{agent} model</h2>
    {#if agent !== 'Claude'}<button class="icon" aria-label="Refresh models" disabled={chat.loadingModels} onclick={refresh}><Icon name="refresh"/></button>{/if}
    <button class="icon" aria-label="Close models" onclick={() => dialog.close()}><Icon name="close"/></button>
  </div>
  <input bind:this={search} aria-label="Search models" type="search" placeholder="Search models and providers" bind:value={query}/>
  {#if chat.modelError}<p class="error">{chat.modelError}</p>{/if}
  {#if chat.loadingModels}<p>Loading models…</p>
  {:else if visible && results.length}
    <div class="catalog">
      {#each results as model}
        <button class={['nav', { chosen: model.id === chat.model?.id && model.provider === chat.model.provider }]}
          onclick={() => { choose(model); dialog.close(); }}>
          <span>{model.name}<small>{model.provider ? `${model.provider} / ` : ''}{model.id}</small></span>
          {#if model.images}<small>Images</small>{/if}
        </button>
      {/each}
    </div>
  {:else if !chat.modelError}<p>{query ? 'No matching models.' : 'No models available.'}</p>{/if}
</dialog>

<style>
  dialog { width: min(500px, 90vw); }
  h2 { flex: 1; }
  .catalog { margin-top: 10px; max-height: 50vh; overflow: auto; }
  .nav span { flex: 1; overflow-wrap: anywhere; }
  small { display: block; }
</style>
