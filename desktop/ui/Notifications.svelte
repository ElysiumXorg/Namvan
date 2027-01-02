<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { notifications, selectNotification, type ChatNotice, type Project } from './chat';
  import Icon from './Icon.svelte';

  let { projects, activate }: { projects: Project[]; activate: (id: number) => void } = $props();
  let dialog: HTMLDialogElement;
  let visible = $state(false);
  let items = $derived(notifications(projects));
  const mac = navigator.platform.startsWith('Mac');
  let dock = $state(false);
  let badge = $derived(dock ? items.length : 0);
  let error = $state('');

  // Clear any old badge on webview reload. While disabled the effect does not
  // depend on chat activity; when enabled only a change in count reaches macOS.
  $effect(() => {
    if (!mac) return;
    const count = badge;
    error = '';
    invoke('set_dock_badge', { count }).catch(e => { if (badge === count) error = String(e); });
  });

  function visit(item: ChatNotice) {
    if (!selectNotification(projects, item)) return;
    dialog.close();
    activate(item.projectId);
  }
</script>

<button class={['icon bell', { highlight: items.length > 0 }]} aria-label="Chat notifications" title="Chat notifications"
  aria-haspopup="dialog" onclick={() => { visible = true; dialog.showModal(); }}>
  <Icon name="bell" size={18}/>
  <span aria-live="polite">{items.length || ''}</span>
</button>
<dialog bind:this={dialog} aria-labelledby="notifications-title" onclose={() => { visible = false; }}>
  <div class="detail-title">
    <h2 id="notifications-title">Chat notifications</h2>
    <button class="icon" aria-label="Close notifications" onclick={() => dialog.close()}><Icon name="close"/></button>
  </div>
  {#if visible}
    <div class="items">
      {#each items as item (`${item.projectId}:${item.taskId}:${item.agent}`)}
        <button class="nav" onclick={() => visit(item)}>
          <div>{item.title} · {item.agent}<small>{item.folder}</small></div>
          <small class={item.kind === 'Error' ? 'error' : 'highlight'}>{item.kind}</small>
        </button>
      {:else}
        <p>No pending questions or unseen results.</p>
      {/each}
    </div>
  {/if}
  {#if mac}
    <label class="toggle"><input type="checkbox" bind:checked={dock}/> Show count in the Dock until quit</label>
    <p>Only the number of chats. No message previews or terminal activity.</p>
    {#if error}<p class="error" role="alert">Could not update the Dock: {error}</p>{/if}
  {/if}
</dialog>

<style>
  .bell { flex: none; position: relative; width: 32px; height: 32px; }
  .bell span { position: absolute; right: -4px; top: -3px; }
  .bell span:not(:empty) { min-width: 16px; padding: 0 4px; border-radius: 10px; background: var(--mint); color: #15281f; font-size: 11px; font-weight: 650; line-height: 16px; }
  dialog { width: min(460px, 90vw); }
  .items { max-height: 48vh; overflow: auto; margin-top: 12px; }
  .nav div { flex: 1; overflow-wrap: anywhere; }
  .nav div small { display: block; }
  .nav > small { flex: none; }
</style>
