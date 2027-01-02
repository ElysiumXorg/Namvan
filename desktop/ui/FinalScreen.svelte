<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  let { name, pid }: { name: string; pid: number } = $props();
  let screen = $state<string>();
  let error = $state('');
  let reading = $state(false);
  async function toggle() {
    if (screen != null) { screen = undefined; return; }
    error = '';
    reading = true;
    try { screen = await invoke<string>('final_screen', { name, pid }); }
    catch (e) { error = String(e); }
    finally { reading = false; }
  }
</script>
<button disabled={reading} onclick={toggle}>{screen == null ? 'View final screen' : 'Hide final screen'}</button>
{#if error}<p class="error">{error}</p>{/if}
{#if screen != null}<pre>{screen || 'Empty screen'}</pre>{/if}
<style>
  pre { font: 12px/1.45 var(--mono); overflow: auto; padding: 12px; background: #131516; }
</style>
