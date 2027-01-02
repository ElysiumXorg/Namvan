<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  const paths = {
    mark: 'M4 20V4L20 20V4',
    plus: 'M12 5v14M5 12h14',
    controls: 'M3 7h4m4 0h10M3 17h10m4 0h4M7 7a2 2 0 1 0 4 0 2 2 0 1 0-4 0m6 10a2 2 0 1 0 4 0 2 2 0 1 0-4 0',
    library: 'M4 4v16m4-16v16m4-16v16m4-15 4 14',
    bell: 'M6 9a6 6 0 0 1 12 0c0 5 2 6 2 8H4c0-2 2-3 2-8ZM10 20a2.5 2.5 0 0 0 4 0',
    clip: 'M20 12 11 21a6 6 0 0 1-8-8L13 3a4 4 0 0 1 6 6L9 19a2 2 0 0 1-3-3l9-9',
    chat: 'M8 10h8m-8 4h4M5 4h14a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2H9l-5 3v-3a2 2 0 0 1-1-2V6a2 2 0 0 1 2-2Z',
    shell: 'M4 5h16a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1ZM7 9l3 3-3 3m6 0h4',
    folder: 'M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2ZM3 10h18',
    edit: 'M4 17 16 5l3 3L7 20H4zM14 7l3 3m-6 10h9',
    arrow: 'M12 20V4m-7 7 7-7 7 7',
    branch: 'M6 8a3 3 0 1 0 0-6 3 3 0 1 0 0 6Zm0 14a3 3 0 1 0 0-6 3 3 0 1 0 0 6ZM6 8v8m3 2c8 0 9-3 9-9m0 0a3 3 0 1 0 0-6 3 3 0 1 0 0 6Z',
    lock: 'M6 10h12a1 1 0 0 1 1 1v9H5v-9a1 1 0 0 1 1-1Zm2 0V7a4 4 0 0 1 8 0v3m-4 4v2',
    close: 'M6 6l12 12M18 6 6 18',
    refresh: 'M20 11a8 8 0 0 0-14-5L3 9m0-5v5h5m-4 4a8 8 0 0 0 14 5l3-3m0 5v-5h-5',
    expand: 'M14 4h6v6m0-6-7 7m-3 9H4v-6m0 6 7-7',
    restore: 'M20 10h-6V4m0 6 7-7M4 14h6v6m0-6-7 7',
    clock: 'M21 12a9 9 0 1 0-18 0 9 9 0 1 0 18 0ZM12 7v5l3 2',
    spark: 'M10 4c0 6-3 9-8 9 5 0 8 3 8 9 0-6 3-9 8-9-5 0-8-3-8-9Zm8-2v6m-3-3h6',
    panel: 'M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1Zm5 0v16',
    check: 'm4 12 5 5L20 6',
  };
  let { name, size = 16 }: { name: keyof typeof paths; size?: number } = $props();
</script>
<svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width={name === 'mark' ? 4 : 1.65} stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
  <path d={paths[name]} />
</svg>
