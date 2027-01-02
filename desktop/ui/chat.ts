// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import type { Review } from './diff';

export const agents = ['Pi', 'Codex', 'Claude'] as const;
export type Agent = typeof agents[number];
export type Model = { id: string; provider?: string; name: string; images: boolean };
export type Catalog = 'skills' | 'mcp';
export type Resource = { name: string; description?: string; server?: string };

export type Question = {
  type: 'dialog'; id: string; method: 'confirm' | 'input' | 'editor' | 'select' | 'approval' | 'questions';
  title: string; message?: string; options?: string[]; placeholder?: string;
  prefill?: string; timeout?: number;
  fields?: { header: string; question: string; isOther: boolean; isSecret: boolean;
    options: { label: string; description: string }[] | null }[];
};
export type Dialog = Question & { reply: string; answers: string[] };
type FollowUp = { title: string; options: string[]; selected?: string };
type Tool = { type: 'tool'; id: string; name: string; state: 'running' | 'done' | 'failed'; patch?: string };
type Quota = { used: number; minutes: number | null; reset: number | null };
export type Turn = { patch: string };
export type Update = Question | Tool
  | { type: 'started' | 'handled' }
  | { type: 'tokens'; total: number }
  | { type: 'usage'; tokens: number }
  | { type: 'permissions'; mode: string }
  | { type: 'catalog'; kind: Catalog; items: Resource[] }
  | { type: 'quota'; windows: Quota[] }
  | { type: 'patch'; patch: string }
  | { type: 'models'; models: Model[] }
  | { type: 'model'; model: Model | null }
  | { type: 'settled'; aborted: boolean; error?: string }
  | { type: 'dismiss'; id: string }
  | { type: 'reset'; cancelled: boolean }
  | { type: 'delta' | 'notice'; text: string }
  | { type: 'final'; text: string; error?: string; followUps?: FollowUp[]; tokens?: number }
  | { type: 'closed'; message: string }
  | { type: 'rejected'; command: string; text: string };

type Entry = Tool | { type: 'user' | 'assistant' | 'notice' | 'error'; text: string; files?: string[] };

export function freshChat() {
  return {
    draft: '', files: [] as File[], entries: [] as Entry[], questions: [] as Dialog[], partial: -1,
    followUps: [] as FollowUp[], turns: [] as Turn[], tokens: null as number | null, quota: [] as Quota[],
    model: null as Model | null, models: [] as Model[], loadingModels: false, switchingModel: false, modelError: '',
    preparing: false, pending: false, running: false, open: false, permissionMode: '',
    lastReplyFailed: false, unseen: null as 'Turn ended' | 'Error' | null,
    skills: null as Resource[] | null, mcp: null as Resource[] | null, skill: '', loadingCatalog: false, catalogError: '',
  };
}
export type Chat = ReturnType<typeof freshChat>;

export type Task = {
  id: number; title: string; done: boolean; agent: Agent; chats: Record<Agent, Chat>;
  terminals: number[]; folder: string; reviews: Review[]; selection?: Review;
  preview: string;
  automation: { script: string; after: Agent | ''; starting: boolean; error: string; last?: { name: string; pid: number } };
};
export type Project = { id: number; folder: string; tasks: Task[]; activeId: number };

export function freshTask(id: number, title: string, folder: string): Task {
  return {
    id, title, folder, done: false, agent: 'Pi', chats: { Pi: freshChat(), Codex: freshChat(), Claude: freshChat() },
    terminals: [], reviews: [], preview: '', automation: { script: '', after: '', starting: false, error: '' },
  };
}

export function freshProject(id: number, folder: string): Project {
  return { id, folder, tasks: [freshTask(1, 'General', folder)], activeId: 1 };
}

export function activeTask(project: Project) {
  return project.tasks.find(t => t.id === project.activeId) ?? project.tasks[0];
}

export function openProject(projects: Project[], info: Pick<Project, 'id' | 'folder'>) {
  if (!projects.some(p => p.id === info.id)) projects.push(freshProject(info.id, info.folder));
}

export function status(chat: Chat) {
  if (chat.questions.length) return 'Waiting';
  if (chat.preparing || chat.pending || chat.running || chat.loadingModels || chat.switchingModel || chat.loadingCatalog) return 'Working';
  if (chat.followUps.length) return 'Question';
  return chat.open ? 'Idle' : 'Ready';
}

export function taskStatus(task: Task) {
  const states = agents.map(agent => status(task.chats[agent]));
  if (states.includes('Waiting')) return 'Waiting';
  if (!task.done && states.includes('Question')) return 'Question';
  if (states.includes('Working')) return 'Working';
  return task.done ? 'Done' : 'Open';
}

// An async question deserves attention but doesn't hold a process open.
export function taskBusy(task: Task) {
  return task.automation.starting || agents.some(agent => {
    const state = status(task.chats[agent]);
    return state === 'Working' || state === 'Waiting';
  });
}

export function waiting(project: Project) {
  return project.tasks.some(task => taskStatus(task) === 'Waiting');
}

export function hasQuestion(project: Project) {
  return project.tasks.some(task => taskStatus(task) === 'Question');
}

export function inUse(project: Project) {
  return project.tasks.some(taskBusy);
}

export type ChatNotice = {
  projectId: number; taskId: number; title: string; folder: string; agent: Agent;
  kind: 'Waiting' | 'Question' | NonNullable<Chat['unseen']>;
};

function noticeKind(task: Task, agent: Agent) {
  const chat = task.chats[agent];
  if (chat.questions.length) return 'Waiting';
  if (task.done) return null;
  // Preparing a reply or looking up models doesn't resolve a follow-up.
  return !chat.running && chat.followUps.length ? 'Question' : chat.unseen;
}

// One live row per chat. Do not copy messages, requests or tool output into a log.
export function notifications(projects: Project[]) {
  const rows: ChatNotice[] = [];
  for (const project of projects) for (const task of project.tasks) for (const agent of agents) {
    const kind = noticeKind(task, agent);
    if (kind) rows.push({ projectId: project.id, taskId: task.id, title: task.title, folder: project.folder, agent, kind });
  }
  const order = ['Waiting', 'Question', 'Error', 'Turn ended'];
  return rows.sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind));
}

export function selectNotification(projects: Project[], notice: ChatNotice) {
  const project = projects.find(p => p.id === notice.projectId);
  const task = project?.tasks.find(t => t.id === notice.taskId);
  if (!project || !task || noticeKind(task, notice.agent) !== notice.kind) return false;
  project.activeId = task.id;
  task.agent = notice.agent;
  return true;
}

export function replyText(chat: Chat) {
  const answers = chat.followUps.filter(q => q.selected).map(q =>
    chat.followUps.length === 1 ? q.selected : `${q.title}\n${q.selected}`);
  if (!answers.length) return chat.draft;
  return answers.join('\n\n') + (chat.draft.trim() ? `\n\n${chat.draft}` : '');
}

export function canDraft(task: Task, agent: Agent) {
  const chat = task.chats[agent];
  return !task.done && !chat.preparing && !chat.pending && !chat.questions.length;
}

// Routing is explicit. Never copy history, files, or a pending approval.
export function addDraft(task: Task, agent: Agent, text: string) {
  if (!canDraft(task, agent)) return false;
  const chat = task.chats[agent];
  chat.draft = chat.draft ? `${chat.draft}\n\n${text}` : text;
  task.agent = agent;
  return true;
}

// Catalog selection edits the draft only. Never put a server description or
// configuration in the prompt, or invoke a tool on the user's behalf.
export function addResource(chat: Chat, agent: Agent, kind: Catalog, item: Resource) {
  if (!item.name || !chat[kind]?.includes(item) || chat.loadingCatalog || chat.preparing || chat.running || chat.pending) return;
  if (kind === 'mcp' && item.server && agent === 'Codex') {
    const tool = JSON.stringify({ server: item.server, tool: item.name });
    chat.draft += `${chat.draft ? '\n\n' : ''}Use this MCP tool: ${tool}\n`;
  } else if (kind === 'skills' && agent === 'Codex') chat.skill = item.name;
  else if (kind === 'skills' && agent === 'Pi') chat.draft = `/skill:${item.name} ${chat.draft}`;
}

// A terminal status, model lookup, retry or unaccepted prompt is not a turn.
// Check the owning chat before applying the event that clears its running flag.
export function shouldRun(task: Task, agent: Agent, chat: Chat, event: Update) {
  return event.type === 'settled' && event.aborted === false && event.error == null && !task.done &&
    task.chats[agent] === chat && task.automation.after === agent && !!task.automation.script.trim() &&
    chat.running && !chat.lastReplyFailed && !chat.questions.length && !chat.followUps.length;
}

export function dismiss(chat: Chat, id: string) {
  chat.questions = chat.questions.filter(q => q.id !== id);
}

function finish(chat: Chat) {
  chat.pending = chat.running = false;
  chat.questions = [];
  chat.partial = -1;
  for (const item of chat.entries) {
    if (item.type === 'tool' && item.state === 'running') item.state = 'failed';
  }
}

export function update(chat: Chat, event: Update) {
  const entries = chat.entries;
  switch (event.type) {
    case 'catalog':
      chat[event.kind] = event.items;
      chat.loadingCatalog = false;
      chat.catalogError = '';
      break;
    case 'permissions':
      chat.permissionMode = event.mode;
      break;
    case 'usage':
      chat.tokens = (chat.tokens ?? 0) + event.tokens;
      break;
    case 'models':
      chat.models = event.models;
      chat.loadingModels = false;
      break;
    case 'model':
      chat.model = event.model;
      chat.switchingModel = false;
      break;
    case 'started':
      // Wait for turn acceptance: a rejected send must keep the choices.
      chat.followUps = [];
      chat.pending = false;
      if (!chat.running) {
        chat.unseen = null;
        chat.lastReplyFailed = false;
        chat.turns.push({ patch: '' });
      }
      chat.running = true;
      break;
    case 'tokens':
      // Codex reports a cumulative thread total, not a delta.
      chat.tokens = event.total;
      break;
    case 'quota':
      chat.quota = event.windows;
      break;
    case 'patch': {
      // Each Codex update replaces the aggregate for this turn.
      const turn = chat.turns.at(-1);
      if (chat.running && turn) turn.patch = event.patch;
      break;
    }
    case 'handled':
      // An extension can handle the prompt and start its own run.
      chat.pending = false;
      break;
    case 'delta': {
      if (chat.partial < 0) chat.partial = entries.push({ type: 'assistant', text: '' }) - 1;
      const item = entries[chat.partial];
      if (item.type === 'assistant') item.text += event.text;
      break;
    }
    case 'final': {
      // Pi reports one usage record per assistant message, including tool calls.
      if (event.tokens != null) chat.tokens = (chat.tokens ?? 0) + event.tokens;
      // Pi can retry after a message error. Only the last reply counts at settlement.
      chat.lastReplyFailed = !!event.error;
      if (event.followUps?.length) chat.followUps.push(...event.followUps);
      const text = event.text || event.followUps?.map(q => q.title).join('\n') || '';
      const message = { type: 'assistant' as const, text };
      if (chat.partial >= 0) entries[chat.partial] = message;
      else if (message.text) entries.push(message);
      chat.partial = -1;
      if (event.error) entries.push({ type: 'error', text: event.error });
      break;
    }
    case 'tool': {
      const item = entries.findLast(e => e.type === 'tool' && e.id === event.id);
      const turn = chat.turns.at(-1);
      if (chat.running && turn && event.patch && event.state === 'done' &&
          (item?.type !== 'tool' || item.state === 'running')) {
        turn.patch += (turn.patch && !turn.patch.endsWith('\n') ? '\n' : '') + event.patch;
      }
      if (item?.type === 'tool') item.state = event.state;
      else entries.push(event);
      break;
    }
    case 'dialog':
      chat.questions.push({ ...event, reply: event.prefill ?? '', answers: event.fields?.map(() => '') ?? [] });
      break;
    case 'dismiss':
      dismiss(chat, event.id);
      break;
    case 'notice':
      entries.push({ type: 'notice', text: event.text });
      break;
    case 'settled':
      if (event.aborted || event.error) chat.followUps = [];
      if (chat.running && !event.aborted && !chat.followUps.length) {
        chat.unseen = event.error || chat.lastReplyFailed ? 'Error' : 'Turn ended';
      }
      finish(chat);
      if (event.aborted) entries.push({ type: 'notice', text: 'Stopped' });
      if (event.error) entries.push({ type: 'error', text: event.error });
      break;
    case 'rejected':
      if (event.command === 'catalog' || event.command === 'get_commands') {
        chat.loadingCatalog = false;
        chat.catalogError = event.text;
        break;
      }
      if (['models', 'get_available_models', 'set_model', 'get_state'].includes(event.command)) {
        if (event.command !== 'get_state') chat.loadingModels = chat.switchingModel = false;
        chat.modelError = event.text;
        break;
      }
      if (event.command === 'prompt') chat.unseen = 'Error';
      if (event.command !== 'abort') chat.pending = false;
      entries.push({ type: 'error', text: event.text });
      break;
    case 'closed':
      if (chat.running || chat.pending || chat.questions.length || chat.followUps.length) chat.unseen = 'Error';
      finish(chat);
      chat.followUps = [];
      chat.open = chat.loadingModels = chat.switchingModel = false;
      chat.tokens = null;
      chat.quota = [];
      chat.model = null;
      chat.models = [];
      chat.permissionMode = '';
      chat.modelError = event.message;
      chat.catalogError = event.message;
      chat.loadingCatalog = false;
      chat.skills = chat.mcp = null;
      entries.push({ type: 'error', text: event.message });
      break;
    case 'reset':
      if (!event.cancelled) Object.assign(chat, freshChat(), { open: true, model: chat.model });
      chat.pending = false;
      break;
  }
}
