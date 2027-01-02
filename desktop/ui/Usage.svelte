<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import type { Agent, Chat } from './chat';
  let { agent, chat }: { agent: Agent; chat: Chat } = $props();
  let dialog: HTMLDialogElement;
  let tokens = $derived(chat.tokens == null ? 'Usage' : `${chat.tokens.toLocaleString()} tokens`);

  function duration(minutes: number | null) {
    if (!minutes) return 'Window';
    if (minutes % 1440 === 0) return `${minutes / 1440}d`;
    return minutes % 60 ? `${minutes}m` : `${minutes / 60}h`;
  }
</script>

<button class="icon" aria-label="{agent} token usage and quota" onclick={() => dialog.showModal()}>
  {tokens}{#if chat.quota.length} · {chat.quota[0].used}% used{/if}
</button>
<dialog bind:this={dialog} aria-labelledby="usage-title">
  <h2 id="usage-title">{agent} usage</h2>
  <p>This chat · {chat.tokens == null ? 'No token count reported' : tokens}</p>
  <h3>Last reported account quota</h3>
  {#each chat.quota as window}
    <p>{duration(window.minutes)} · {window.used}% used{#if window.reset} · resets {new Date(window.reset * 1000).toLocaleString()}{/if}</p>
  {:else}
    <p>No quota reported by {agent}.</p>
  {/each}
  <div class="actions"><button onclick={() => dialog.close()}>Close</button></div>
</dialog>

<style>
  .icon { font: inherit; padding: 0 4px; color: var(--mint); }
  h3 { margin-left: 0; }
</style>
