<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { Channel, invoke } from '@tauri-apps/api/core';
  import { Terminal } from '@xterm/xterm';
  import { FitAddon } from '@xterm/addon-fit';
  import '@xterm/xterm/css/xterm.css';
  import { onMount } from 'svelte';
  import { quietTerminalCaret } from './terminalCaret';

  let { name, pid, detach }: { name: string; pid: number; detach: () => void } = $props();
  let host: HTMLDivElement;
  let message = $state('Connecting…');

  onMount(() => {
    const terminal = new Terminal({
      cursorBlink: false, fontSize: 13, fontFamily: 'ui-monospace, "SF Mono", Menlo, monospace',
      theme: { background: '#131516', foreground: '#e7ebe9', cursor: '#a3e8c5' },
      disableStdin: true,
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(host);
    fit.fit();
    // The daemon answers cursor position reports, including when detached.
    terminal.parser.registerCsiHandler({ final: 'n' }, params => params[0] === 6);
    let id: number | undefined;
    let disposed = false;
    let ended = false;
    let releaseCaret: (() => void) | undefined;
    let writes = Promise.resolve();
    const size = () => ({ rows: terminal.rows, cols: terminal.cols });
    const initial = size();
    const encoder = new TextEncoder();
    const events = new Channel<ArrayBuffer | { message: string }>();

    function end(reason: string) {
      if (disposed || ended) return;
      ended = true;
      releaseCaret?.();
      terminal.options.disableStdin = true;
      message = reason;
    }
    function send(command: string, args: Record<string, unknown>) {
      if (!id || ended || disposed) return;
      // IPC commands can complete out of order; serialize keystrokes, paste
      // and resize for this attachment. Never replay anything after detach.
      writes = writes.then(async () => {
        if (!ended && !disposed) await invoke(command, { id, ...args });
      }).catch(e => end(String(e)));
    }
    events.onmessage = event => {
      if (disposed || ended) return;
      if (event instanceof ArrayBuffer) terminal.write(new Uint8Array(event));
      else end(event.message);
    };
    terminal.onData(data => send('terminal_input', { data: Array.from(encoder.encode(data)) }));
    terminal.onBinary(data => send('terminal_input', { data: Array.from(data, c => c.charCodeAt(0)) }));
    terminal.onResize(() => send('terminal_resize', size()));
    terminal.attachCustomKeyEventHandler(event => {
      if (event.ctrlKey && event.key === '\\') {
        if (event.type === 'keydown') detach();
        return false;
      }
      return true;
    });
    const observer = new ResizeObserver(() => {
      if (!disposed && !ended && host.clientWidth && host.clientHeight) fit.fit();
    });
    observer.observe(host);
    invoke<number>('attach_terminal', { name, pid, ...initial, events }).then(handle => {
      if (disposed) return invoke<void>('detach_terminal', { id: handle });
      if (ended) return;
      id = handle;
      if (initial.rows !== terminal.rows || initial.cols !== terminal.cols) send('terminal_resize', size());
      terminal.options.disableStdin = false;
      if (navigator.platform.startsWith('Mac') && terminal.textarea && !terminal.options.screenReaderMode) {
        releaseCaret = quietTerminalCaret(terminal.textarea);
      }
      terminal.focus();
      message = '';
    }).catch(e => end(String(e)));
    return () => {
      disposed = true;
      observer.disconnect();
      releaseCaret?.();
      terminal.dispose();
      if (id) void invoke('detach_terminal', { id });
    };
  });
</script>

<div class="terminal" bind:this={host}></div>
<div class="terminal-status" role="status">{message || `PID ${pid} · Ctrl-\\ to detach · Session stays running`}</div>

<style>
  .terminal { flex: 1; min-height: 0; overflow: hidden; padding: 10px; background: #131516; }
  .terminal-status { padding: 8px 14px; color: var(--muted); font-size: 12px; overflow-wrap: anywhere; }
</style>
