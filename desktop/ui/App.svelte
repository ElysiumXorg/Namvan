<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { Channel, invoke } from '@tauri-apps/api/core';
  import { onMount, tick } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import Icon from './Icon.svelte';
  import Diff from './Diff.svelte';
  import Delegate from './Delegate.svelte';
  import Usage from './Usage.svelte';
  import Question from './Question.svelte';
  import Projects from './Projects.svelte';
  import Tasks from './Tasks.svelte';
  import Models from './Models.svelte';
  import Notifications from './Notifications.svelte';
  import Resources from './Resources.svelte';
  import TaskTools from './TaskTools.svelte';
  import FinalScreen from './FinalScreen.svelte';
  import { prepare } from './attachments';
  import { activeTask, addDraft, agents, freshChat, freshProject, update, dismiss, status, waiting, hasQuestion, replyText,
    shouldRun, type Agent, type Catalog, type Chat, type Model, type Project, type Task, type Update } from './chat';

  type Session = {
    name: string; pid: number; agent: string | null; parent: string | null;
    status: string; source: string; running: boolean; exitCode: number | null;
    private: boolean; unread: boolean; restored: boolean; cols: number; rows: number;
  };
  type Snapshot = { sessions: Session[]; warning?: string; offline?: boolean; error?: string };
  const examples = [
    { icon: 'folder', title: 'Explore project', text: 'Explain the structure of this project and its main entry points. Do not edit files.' },
    { icon: 'branch', title: 'Review changes', text: 'Review the uncommitted changes for bugs and missing tests. Do not edit files.' },
    { icon: 'spark', title: 'Plan a feature', text: 'Help me plan the implementation of ' },
  ] as const;

  let picker: Projects;
  let projects = $state<Project[]>([]);
  let currentId = $state(0);
  const empty = freshProject(0, '');
  let project = $derived(projects.find(p => p.id === currentId) ?? empty);
  let folder = $derived(project.folder);
  let task = $derived(activeTask(project));
  let models: Models;
  let resources: Resources;
  let delegate: Delegate;
  let filePicker = $state<HTMLInputElement>();
  let attention = $derived(projects.filter(p => p.id !== currentId && (waiting(p) || hasQuestion(p))).length);
  let snapshot = $state<Snapshot>({ sessions: [] });
  let connecting = $state(true);
  let selected = $state('');
  let attached = $state<{ name: string; pid: number }>();
  let sidebar = $state(true);
  const narrow = new MediaQuery('(max-width: 1040px)');
  let changes = $state(false);
  let showChanges = $derived(changes && !selected && !!folder);
  let diff = $state<Diff>();
  let active = $derived(snapshot.sessions.find(s => s.name === selected));
  let running = $derived(snapshot.sessions.filter(s => s.running));
  let groups = $derived([
    { title: 'Needs attention', items: running.filter(s => s.status === 'waiting' || s.unread) },
    { title: 'This task', items: running.filter(s => s.status !== 'waiting' && !s.unread && task.terminals.includes(s.pid)) },
    { title: 'Running', items: running.filter(s => s.status !== 'waiting' && !s.unread && !task.terminals.includes(s.pid)) },
    { title: 'Exited', items: snapshot.sessions.filter(s => !s.running) },
  ]);
  let modal: HTMLDialogElement;
  let action = $state<'create' | 'rename'>('create');
  let original = $state('');
  let name = $state('');
  let program = $state('shell');
  let privateSession = $state(false);
  let sessionError = $state('');
  let saving = $state(false);
  let editor = $state<HTMLTextAreaElement>();
  let transcript = $state<HTMLDivElement>();
  let agent = $derived(task.agent);
  let chat = $derived(task.chats[agent]);
  let chatLinks = $derived(agents.map(name => ({ name, state: status(task.chats[name]) })));
  let busy = $derived(chat.preparing || chat.pending || chat.running);
  let modelBusy = $derived(chat.loadingModels || chat.switchingModel || chat.loadingCatalog);
  let question = $derived(chat.questions[0]);
  let outgoing = $derived(replyText(chat));

  function draft(to: Task, agent: Agent, text: string) {
    if (!project.tasks.includes(to) || !addDraft(to, agent, text)) return;
    project.activeId = to.id;
    revealChat(currentId);
    void tick().then(() => {
      editor?.focus();
      editor?.setSelectionRange(to.chats[agent].draft.length, to.chats[agent].draft.length);
    });
  }

  function viewSession(name: string) {
    attached = undefined;
    selected = name;
  }

  function activate(id: number) {
    currentId = id;
    viewSession('');
    scrollToEnd();
  }

  function revealChat(id: number) {
    if (narrow.current) changes = false;
    activate(id);
  }

  // A result can arrive behind another chat, terminal, dialog or Changes.
  // Recheck when it comes into view, before updating the badge.
  function markSeen() {
    if (selected || !chat.unseen || (showChanges && (narrow.current || diff?.isExpanded()))) return;
    if (!document.hidden && document.hasFocus() && !document.querySelector('dialog[open]')) chat.unseen = null;
  }
  $effect.pre(markSeen);

  onMount(() => {
    const events = new Channel<Snapshot>();
    events.onmessage = next => {
      connecting = false;
      snapshot = next;
      if (!next.error) sessionError = '';
      // Associations are only hints for live processes. Never carry them
      // across disconnection, exit or replacement by a namesake.
      const live = new Set(next.sessions.filter(s => s.running).map(s => s.pid));
      for (const p of projects) for (const t of p.tasks) {
        if (t.terminals.some(pid => !live.has(pid))) t.terminals = t.terminals.filter(pid => live.has(pid));
        const last = t.automation.last;
        if (last && !next.sessions.some(s => s.private && s.name === last.name && s.pid === last.pid)) {
          t.automation.last = undefined;
        }
      }
      if (attached) {
        const renamed = next.sessions.find(s => s.running && s.pid === attached?.pid);
        if (renamed) selected = renamed.name;
      }
    };
    invoke('monitor', { events }).catch(e => {
      connecting = false;
      snapshot = { sessions: [], error: String(e) };
    });
  });

  function openForm(mode: 'create' | 'rename') {
    action = mode;
    original = mode === 'rename' ? selected : '';
    name = original;
    program = 'shell';
    privateSession = false;
    sessionError = '';
    modal.showModal();
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (saving) return;
    saving = true;
    sessionError = '';
    try {
      if (action === 'create') {
        const owner = task;
        const created = await invoke<{name: string; pid: number}>('new_session', { projectId: project.id, taskId: owner.id, name, program, private: privateSession });
        owner.terminals.push(created.pid);
        viewSession(created.name);
      } else {
        await invoke('rename_session', { name: original, newName: name });
        selected = name;
      }
      modal.close();
    } catch (e) { sessionError = String(e); }
    finally { saving = false; }
  }

  async function runAutomation(projectId: number, owner: Task) {
    const job = owner.automation;
    if (owner.done || !job.script.trim()) return;
    job.starting = true;
    job.error = '';
    try {
      const created = await invoke<{name: string; pid: number}>('run_automation', {
        projectId, taskId: owner.id, script: job.script,
      });
      job.last = created;
      owner.terminals.push(created.pid);
    } catch (e) { job.error = String(e); }
    finally { job.starting = false; }
  }

  function scrollToEnd() {
    void tick().then(() => { if (transcript) transcript.scrollTop = transcript.scrollHeight; });
  }

  function receive(target: Chat, event: Update) {
    const follow = target === chat && (!transcript || transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 60);
    update(target, event);
    if (event.type === 'dialog' && event.timeout != null) {
      setTimeout(() => dismiss(target, event.id), event.timeout);
    }
    if (follow) scrollToEnd();
  }

  function fail(target: Chat, e: unknown) {
    target.pending = false;
    target.entries.push({ type: 'error', text: String(e) });
    target.unseen = 'Error';
    if (target === chat) scrollToEnd();
  }

  // Capture all routing and state before awaiting file reads or process startup.
  function destination() {
    return { address: { projectId: project.id, taskId: task.id }, owner: agent, target: chat };
  }

  async function open(target: Chat, owner: Agent, address: {projectId: number; taskId: number}) {
    if (target.open) return;
    const events = new Channel<Update>();
    let closed = false;
    events.onmessage = event => {
      if (event.type === 'closed') closed = true;
      if (event.type === 'settled') {
        const source = projects.find(p => p.id === address.projectId)?.tasks.find(t => t.id === address.taskId);
        if (source && source.chats[owner] === target) {
          if (shouldRun(source, owner, target, event)) void runAutomation(address.projectId, source);
          if (diff && source.folder === task.folder) void diff.refresh();
        }
      }
      receive(target, event);
    };
    await invoke(`open_${owner.toLowerCase()}`, { ...address, events });
    if (closed) throw new Error(`${owner} exited during startup.`);
    target.open = true;
    target.modelError = '';
  }

  async function loadCatalog(kind: Catalog) {
    if (busy || modelBusy || question) return;
    const { address, owner, target } = destination();
    target.loadingCatalog = true;
    target.catalogError = '';
    try {
      await open(target, owner, address);
      if (owner === 'Pi') await invoke('pi_skills', address);
      else await invoke('codex_catalog', { ...address, kind });
    } catch (e) { target.loadingCatalog = false; target.catalogError = String(e); }
  }

  async function loadModels() {
    if (busy || modelBusy || question) return;
    const { address, owner, target } = destination();
    target.loadingModels = true;
    target.modelError = '';
    try {
      await open(target, owner, address);
      await invoke(`${owner.toLowerCase()}_models`, address);
    } catch (e) { target.loadingModels = false; target.modelError = String(e); }
  }

  async function chooseModel(model: Model) {
    const { address, owner, target } = destination();
    target.modelError = '';
    if (owner === 'Codex') { target.model = model; return; }
    target.switchingModel = true;
    try {
      await invoke(`${owner.toLowerCase()}_set_model`, { ...address, provider: model.provider, modelId: model.id });
    } catch (e) { target.switchingModel = false; target.modelError = String(e); }
  }

  async function send() {
    if (!folder || task.done || busy || modelBusy || question || (!outgoing.trim() && !chat.files.length)) return;
    const { address, owner, target } = destination();
    const { files, model, skill } = target;
    const draft = outgoing;
    // Keep files with their original draft until the local process accepts
    // the write. A failed read must not mix them into a later message.
    target.preparing = target.pending = true;
    try {
      const content = await prepare(draft, files, model?.images);
      await open(target, owner, address);
      const names = files.map(file => file.name);
      if (skill) names.unshift(`$${skill}`);
      target.entries.push({ type: 'user', text: draft, files: names });
      if (target === chat) scrollToEnd();
      if (owner === 'Codex') await invoke('codex_prompt', { ...address, ...content, model: model?.id ?? null, skill: skill || null });
      else await invoke(owner === 'Pi' ? 'prompt' : 'claude_prompt', { ...address, ...content });
      target.draft = target.skill = '';
      target.files = [];
    } catch (e) { fail(target, e); }
    finally { target.preparing = false; }
  }

  function newChat() {
    if (busy || modelBusy || question || task.done) return;
    const { address, owner, target } = destination();
    const chats = task.chats;
    if (!target.open) chats[owner] = freshChat();
    else {
      target.pending = true;
      if (owner === 'Pi') invoke('reset_chat', address).catch(e => fail(target, e));
      else invoke(`reset_${owner.toLowerCase()}`, address).then(() => {
        chats[owner] = { ...freshChat(), model: owner === 'Codex' ? target.model : null };
      }).catch(e => fail(target, e));
    }
    editor?.focus();
  }

  function stop() {
    const { address, owner, target } = destination();
    invoke(owner === 'Pi' ? 'abort' : `${owner.toLowerCase()}_abort`, address).catch(e => fail(target, e));
  }
</script>

<svelte:window onfocus={markSeen}/>
<svelte:document onvisibilitychange={markSeen} onclosecapture={markSeen}/>

<div class={['layout', { compact: !sidebar, split: showChanges }]}>
  {#if sidebar}
    <aside>
      <div class="brand"><span class="mark"><Icon name="mark" size={17} /></span>Namvan
        {#if folder}
          {#key task}<TaskTools projectId={currentId} {task} sessions={snapshot.sessions} run={runAutomation} inspect={viewSession}/>{/key}
        {/if}
      </div>
      <button class="nav project-picker" aria-label="Projects" title={folder || 'Open project'} onclick={() => picker.show()}>
        <Icon name="folder" size={18}/><span>{folder.split('/').pop() || folder || 'Open project'}</span>
        {#if attention}<small class="highlight">{attention} {attention === 1 ? 'needs' : 'need'} input</small>{:else}<Icon name="plus"/>{/if}
      </button>
      {#if folder}
        {#key currentId}
          <Tasks projectId={project.id} {folder} bind:tasks={project.tasks} active={task}
            select={chosen => { project.activeId = chosen.id; activate(currentId); }}/>
        {/key}
      {/if}
      {#each chatLinks as { name, state }}
        <button class={['nav chat-link', { chosen: !selected && agent === name }]} disabled={!folder}
          onclick={() => { task.agent = name; activate(currentId); }}>
          <Icon name="chat" size={18}/> {name} chat
          <small class={{ highlight: state === 'Working' || state === 'Waiting' || state === 'Question' }}>{state}</small>
        </button>
      {/each}
      <div class="section-title">All terminal sessions
        <button class="icon" aria-label="New terminal session" title="New terminal session" disabled={!folder || connecting || !!snapshot.error} onclick={() => openForm('create')}><Icon name="plus" size={18} /></button>
      </div>
      <div class="sessions">
        {#each groups as group}
          {#if group.items.length}
            <h3>{group.title} <span>{group.items.length}</span></h3>
            {#each group.items as session (session.name)}
              <button class={['nav session', { chosen: selected === session.name }]} onclick={() => viewSession(session.name)}>
                <span class="dot {session.running ? session.status : 'exited'}"></span>
                <span class="session-copy">
                  <b>{session.name}</b>
                  <small>{session.agent ?? 'Terminal'} · {session.restored ? 'Restored' : session.running ? session.status : 'Exited'}</small>
                </span>
                {#if session.private}<Icon name="lock" size={13}/>{/if}
              </button>
            {/each}
          {/if}
        {/each}
        {#if !connecting && !snapshot.sessions.length}
          <div class="empty">
            <Icon name="shell" size={23}/>
            {#if snapshot.error}
              <p>{snapshot.offline ? 'No local daemon running.' : snapshot.error}</p>
              {#if snapshot.offline}
                <button onclick={() => invoke('start_daemon').catch(e => { sessionError = String(e); })}>Start daemon</button>
                {#if sessionError}<p class="error">{sessionError}</p>{/if}
              {/if}
            {:else}
              <p>No terminal sessions yet.</p>
              <button disabled={!folder} onclick={() => openForm('create')}>Create session</button>
            {/if}
          </div>
        {/if}
      </div>
      <div class="connection"><span class={['dot', { online: !connecting && !snapshot.error }]}></span>
        {connecting ? 'Connecting…' : snapshot.error ? 'Reconnecting…' : 'Daemon connected'}
      </div>
    </aside>
  {/if}
  <main>
    <header>
      <button class="icon" aria-label="Toggle sidebar" onclick={() => { sidebar = !sidebar; }}><Icon name="panel" size={18}/></button>
      {#if selected}<span>Sessions</span>{:else}<button class="breadcrumb" title={folder || 'Open project'} onclick={() => picker.show()}><span>{folder.split('/').pop() || folder || 'Projects'}</span></button>{/if}
      {#if !selected && folder}<span class="slash">/</span><span title={task.title}>{task.title}</span>{/if}
      <span class="slash">/</span><strong>{selected || `${agent} chat`}</strong>
      {#if !selected}
        <button class="new" onclick={newChat} disabled={task.done || busy || modelBusy || !!question || !chat.entries.length}><Icon name="plus"/> New chat</button>
        <button class="git" aria-pressed={showChanges} disabled={!folder} onclick={() => { changes = !changes; }}><Icon name="branch"/> Changes</button>
      {:else}
        {#if attached}
          <button class="new" onclick={() => viewSession(selected)}>Detach</button>
        {:else}
          <button class="new" onclick={() => activate(currentId)}><Icon name="chat"/> Back to {agent}</button>
        {/if}
      {/if}
      <Notifications {projects} activate={revealChat}/>
    </header>
    {#if snapshot.warning}<div class="warning">{snapshot.warning}</div>{/if}
    {#if attached}
      {#await import('./Terminal.svelte')}
        <div class="welcome">Loading terminal…</div>
      {:then view}
        <view.default name={attached.name} pid={attached.pid} detach={() => viewSession(selected)}/>
      {:catch error}
        <div class="welcome error">{String(error)}</div>
      {/await}
    {:else if selected}
      <div class="inspector">
        {#if active}
          <div class="detail-title"><Icon name="shell" size={24}/><h2>{active.name}</h2><button onclick={() => openForm('rename')}><Icon name="edit"/> Rename</button></div>
          <dl>
            <dt>State</dt><dd>{active.restored ? 'Restored' : active.running ? active.status : `Exited · ${active.exitCode ?? '—'}`}</dd>
            <dt>Agent</dt><dd>{active.agent ?? 'None'} · {active.source}</dd>
            <dt>Process</dt><dd>{active.running ? active.pid : '—'}</dd>
            <dt>Terminal</dt><dd>{active.cols} × {active.rows}</dd>
            <dt>Parent</dt><dd>{active.parent ?? 'None'}</dd>
            <dt>Privacy</dt><dd>{active.private ? 'Private · excluded from Namvan snapshots' : 'Standard'}</dd>
          </dl>
          {#if active.running || (active.restored && active.agent)}
            {#if active.running}
              <button class="primary launch" onclick={() => { if (active) attached = { name: active.name, pid: active.pid }; }}><Icon name="shell"/> Open terminal</button>
            {/if}
            <p>{active.running ? 'Or attach from the CLI' : 'Resume in a terminal'}</p>
            <code>namvan {active.running ? 'attach' : 'resume'} {active.name}</code>
          {:else if !active.restored}
            {#key `${active.pid}:${active.name}`}<FinalScreen name={active.name} pid={active.pid}/>{/key}
          {/if}
        {:else}
          <p>{snapshot.error ? 'Waiting for the daemon…' : 'Session unavailable. Select a session in the sidebar.'}</p>
        {/if}
      </div>
    {:else if !folder}
      <div class="welcome"><button class="primary" onclick={() => picker.show()}><Icon name="folder"/> Open project</button></div>
    {:else}
      <div class="transcript" bind:this={transcript}>
        {#if !chat.entries.length}
          <div class="welcome">
            <div class="emblem"><Icon name="mark" size={29}/></div>
            <h1>What are we working on?</h1>
            <p>Start a scratch conversation with {agent} in this folder.</p>
            {#if agent === 'Claude'}<p>Claude uses your CLI permissions and may act without asking.</p>{/if}
            <div class="suggestions">
              {#each examples as example}
                <button disabled={chat.preparing} onclick={() => { chat.draft = example.text; editor?.focus(); }}><Icon name={example.icon}/>{example.title}</button>
              {/each}
            </div>
          </div>
        {:else}
          <div class="column messages">
            {#each chat.entries as entry, index}
              {#if entry.type === 'tool'}
                <div class="tool"><Icon name="shell"/> {entry.name}<small class={{ error: entry.state === 'failed' }}>{entry.state}</small></div>
              {:else if entry.text || entry.files?.length}
                <div class="entry {entry.type}">{#if entry.type === 'assistant'}<b>{agent}{#if index !== chat.partial}<button class="icon" onclick={() => delegate.show(entry.text)}>Delegate…</button>{/if}</b>{/if}{entry.text}{#each entry.files ?? [] as file}<small class="submitted-file"><Icon name="clip" size={12}/> {file}</small>{/each}</div>
              {/if}
            {/each}
            {#if busy && !question}<div class="activity"><span class="dot working"></span> {agent} is working…</div>{/if}
          </div>
        {/if}
      </div>
      <div class="column compose-area">
        {#if question}
          {#key question}<Question projectId={project.id} {task} bind:question={chat.questions[0]}/>{/key}
        {:else if task.done}
          <button class="reopen" onclick={() => { task.done = false; }}><Icon name="check"/> Task completed · Reopen</button>
        {:else}
          {#if chat.modelError && chat.open}<p class="error">{chat.modelError}</p>{/if}
          <div class="composer">
            {#if chat.followUps.length}
              <section class="follow-ups" aria-label="Codex questions">
                <div class="reply-hint">
                  <small>{chat.followUps.some(q => q.options.length) ? 'Choose an option or type a reply below' : 'Type a reply below'}</small>
                  <button class="icon" aria-label="Dismiss questions" title="Dismiss without sending" disabled={busy}
                    onclick={() => { chat.followUps = []; }}><Icon name="close"/></button>
                </div>
                {#each chat.followUps as prompt}
                  <fieldset>
                    <legend>{prompt.title}</legend>
                    {#each prompt.options as option}
                      <button aria-pressed={prompt.selected === option} disabled={busy}
                        onclick={() => { prompt.selected = prompt.selected === option ? undefined : option; }}>{option}</button>
                    {/each}
                  </fieldset>
                {/each}
              </section>
            {/if}
            {#key chat}
              <input type="file" hidden multiple bind:this={filePicker} onchange={event => {
                const input = event.currentTarget;
                chat.files.push(...Array.from(input.files ?? [])); input.value = '';
              }}/>
            {/key}
            {#if chat.skill || chat.files.length}
              <div class="attachments">
                {#if chat.skill}<button disabled={chat.preparing} aria-label="Remove skill {chat.skill}" onclick={() => { chat.skill = ''; }}><span>${chat.skill}</span><Icon name="close" size={12}/></button>{/if}
                {#each chat.files as file, index}
                  <button disabled={chat.preparing} title={file.name} aria-label="Remove {file.name}" onclick={() => chat.files.splice(index, 1)}><span>{file.name}</span><Icon name="close" size={12}/></button>
                {/each}
              </div>
            {/if}
            <textarea aria-label="Message {agent}" placeholder="Ask {agent} anything…" rows="3" readonly={chat.preparing} bind:this={editor} bind:value={chat.draft}
              onpaste={event => {
                const files = event.clipboardData?.files;
                if (files?.length && !chat.preparing) { event.preventDefault(); chat.files.push(...Array.from(files)); }
              }}
              onkeydown={event => {
                if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
                  event.preventDefault(); void send();
                }
              }}></textarea>
            <div class="toolbar">
              <button class="icon attach" disabled={chat.preparing} aria-label="Attach files" title="Attach text files or images" onclick={() => filePicker?.click()}><Icon name="clip" size={18}/></button>
              {#if agent !== 'Claude'}
                <button class="icon" aria-label="Skills and tools" title={agent === 'Pi' ? 'Pi skills' : 'Skills and MCP tools'} disabled={busy || modelBusy} onclick={() => resources.show()}><Icon name="library" size={18}/></button>
              {/if}
              <button class="icon agent" aria-label="Choose {agent} model" title={chat.model?.id ?? 'Choose model'} disabled={busy || modelBusy} onclick={() => models.show()}>
                <Icon name="spark"/><span>{modelBusy ? 'Loading…' : chat.model?.name ?? `${agent} · Default`}</span>
              </button>
              <span class="folder" title={task.folder}><Icon name={task.folder === folder ? 'folder' : 'branch'}/>{task.folder}</span>
              {#if busy}
                <button aria-label="Stop {agent}" disabled={!chat.open || chat.preparing} onclick={stop}>Stop</button>
              {:else}
                <button class="primary send" aria-label="Send message" disabled={modelBusy || (!outgoing.trim() && !chat.files.length) || !folder} onclick={send}><Icon name="arrow" size={19}/></button>
              {/if}
            </div>
          </div>
        {/if}
        <div class="footnote">
          <Icon name="clock" size={13}/> Temporary · Cleared on quit
          {#if chat.permissionMode}<span>Permissions: {chat.permissionMode}</span>{/if}
          <Usage {agent} {chat}/>
        </div>
      </div>
    {/if}
  </main>
  {#if showChanges}
    {#key task}<Diff bind:this={diff} projectId={currentId} {task} {draft} close={() => { changes = false; }}/>{/key}
  {/if}
</div>

<Projects bind:this={picker} bind:projects current={project} {activate}/>
<Models bind:this={models} {agent} {chat} refresh={loadModels} choose={chooseModel}/>
<Resources bind:this={resources} {agent} {chat} load={loadCatalog}/>
<Delegate bind:this={delegate} tasks={project.tasks} source={task} {draft}/>

<dialog bind:this={modal} aria-labelledby="session-title">
  <form onsubmit={save}>
    <div class="detail-title">
      <h2 id="session-title">{action === 'create' ? 'New terminal session' : 'Rename session'}</h2>
      <button type="button" class="icon" aria-label="Cancel" onclick={() => modal.close()}><Icon name="close"/></button>
    </div>
    {#if action === 'create'}
      <label>Program<select bind:value={program}>
        <option value="shell">Shell</option><option value="pi">Pi CLI</option><option value="codex">Codex CLI</option>
        <option value="claude">Claude Code</option><option value="kiro-cli">Kiro CLI</option><option value="agy">Antigravity CLI</option>
      </select></label>
      <p class="path">{task.folder}</p>
    {/if}
    <label>Name<input bind:value={name} placeholder="Automatic" required={action === 'rename'} /></label>
    {#if action === 'create'}
      <label class="toggle"><input type="checkbox" bind:checked={privateSession}/> Private session</label>
      <p>Private sessions stay out of Namvan snapshots. Programs may still save their own history.</p>
    {/if}
    {#if sessionError}<p class="error">{sessionError}</p>{/if}
    <div class="actions"><button type="button" onclick={() => modal.close()}>Cancel</button><button class="primary" disabled={saving}>{action === 'create' ? 'Create session' : 'Rename'}</button></div>
  </form>
</dialog>
