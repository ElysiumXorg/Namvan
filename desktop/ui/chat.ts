// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

import type { Review } from './diff';

export const agents = ['Pi', 'Codex'] as const;
export type Agent = typeof agents[number];
export type Model = { id: string; provider?: string; name: string; images: boolean };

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
    preparing: false, pending: false, running: false, open: false,
  };
}
export type Chat = ReturnType<typeof freshChat>;

export type Task = {
  id: number; title: string; done: boolean; agent: Agent; chats: Record<Agent, Chat>;
  terminals: number[]; folder: string; reviews: Review[]; selection?: Review;
};
export type Project = { id: number; folder: string; tasks: Task[]; activeId: number };

export function freshTask(id: number, title: string, folder: string): Task {
  return { id, title, folder, done: false, agent: 'Pi', chats: { Pi: freshChat(), Codex: freshChat() }, terminals: [], reviews: [] };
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
  if (chat.preparing || chat.pending || chat.running || chat.loadingModels || chat.switchingModel) return 'Working';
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
  return agents.some(agent => {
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
      if (!chat.running) chat.turns.push({ patch: '' });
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
      finish(chat);
      if (event.aborted || event.error) chat.followUps = [];
      if (event.aborted) entries.push({ type: 'notice', text: 'Stopped' });
      if (event.error) entries.push({ type: 'error', text: event.error });
      break;
    case 'rejected':
      if (['models', 'get_available_models', 'set_model', 'get_state'].includes(event.command)) {
        if (event.command !== 'get_state') chat.loadingModels = chat.switchingModel = false;
        chat.modelError = event.text;
        break;
      }
      if (event.command !== 'abort') chat.pending = false;
      entries.push({ type: 'error', text: event.text });
      break;
    case 'closed':
      finish(chat);
      chat.followUps = [];
      chat.open = chat.loadingModels = chat.switchingModel = false;
      chat.tokens = null;
      chat.quota = [];
      chat.model = null;
      chat.models = [];
      chat.modelError = event.message;
      entries.push({ type: 'error', text: event.message });
      break;
    case 'reset':
      if (!event.cancelled) Object.assign(chat, freshChat(), { open: true, model: chat.model });
      chat.pending = false;
      break;
  }
}
