<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import type { Block } from './diff';

  let { blocks, start, count = 0, select }: {
    blocks: Block[]; start?: number; count?: number; select?: (row: number, extend: boolean) => void;
  } = $props();
  const lineHeight = 20;
  let cursor = $state(-1);
  let viewport = $state<HTMLDivElement>();

  // Reveal the first matching run on recheck, not on later agent updates
  // while the user may be reading a different part of the same file.
  onMount(() => {
    viewport?.querySelector('i')?.scrollIntoView({ block: 'center', inline: 'nearest' });
  });

  // Keep one gutter per run, even for a large new file. The numbers are
  // fixed-height, independent of horizontal scroll or the window's scale.
  function pick(block: Block, event: MouseEvent & { currentTarget: HTMLButtonElement }) {
    const offset = event.clientY - event.currentTarget.getBoundingClientRect().top;
    const row = event.detail ? Math.floor(offset / lineHeight) : 0;
    cursor = block.start + Math.min(Math.max(row, 0), block.count - 1);
    select?.(cursor, event.shiftKey);
  }

  function move(block: Block, event: KeyboardEvent) {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    event.preventDefault();
    const previous = cursor < block.start || cursor >= block.start + block.count ? block.start : cursor;
    cursor = Math.max(block.start, Math.min(block.start + block.count - 1, previous + (event.key === 'ArrowUp' ? -1 : 1)));
    select?.(cursor, event.shiftKey);
  }
</script>

{#if select && blocks.some(b => b.count)}
  <div class="patch" role="region" aria-label="File diff" bind:this={viewport}>{@render lines()}</div>
{:else}
  <div class="patch" role="textbox" aria-readonly="true" aria-multiline="true" aria-label="File diff" tabindex="0">{@render lines()}</div>
{/if}

{#snippet lines()}
  <div class="lines" style:line-height="{lineHeight}px">
    {#each blocks as block}
      <div class={block.kind}>
        {#if select && block.count}
          {const first = $derived(Math.max(block.start, start ?? 0))}
          {const last = $derived(Math.min(block.start + block.count, (start ?? 0) + count))}
          {#if start != null && last > first}
            <i style:top="{(first - block.start) * lineHeight}px" style:height="{(last - first) * lineHeight}px"></i>
          {/if}
          <button title="Select line · Shift to select a range" aria-label="Select {block.kind} lines from {parseInt(block.after) || parseInt(block.before)}"
            onclick={event => pick(block, event)} onkeydown={event => move(block, event)}>
            <span>{block.before}</span><span>{block.after}</span>
          </button>
        {:else}
          <span aria-hidden="true">{block.before}</span><span aria-hidden="true">{block.after}</span>
        {/if}
        <pre>{block.text}</pre>
      </div>
    {/each}
  </div>
{/snippet}

<style>
  .patch { flex: 1; overflow: auto; font: 12px var(--mono); tab-size: 4; }
  .lines { width: max-content; min-width: 100%; padding-bottom: 14px; }
  .lines div { position: relative; display: flex; white-space: pre; }
  span { user-select: none; min-width: 5ch; text-align: right; padding-right: 1ch; opacity: .65; }
  button { font: inherit; padding: 0; background: transparent; gap: 0; border: 0; border-radius: 0; white-space: pre; }
  button:hover:not(:disabled) { background: #ffffff18; }
  button:focus-visible { outline-offset: -2px; }
  i { position: absolute; inset-inline: 0; background: #82bcff26; border-left: 3px solid #9fcaff; pointer-events: none; }
  pre { font: inherit; margin: 0; padding: 0 12px 0 4px; }
  .meta { color: var(--muted); }
  .hunk { background: #212f3d; color: #b2d8fb; }
  .added { background: #19332a; color: #bdf1d8; }
  .removed { background: #3d2427; color: #ffb9b3; }
</style>
