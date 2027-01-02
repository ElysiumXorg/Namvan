<!-- Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
     SPDX-License-Identifier: GPL-3.0-only
     Additional terms under GPL section 7 apply: see NOTICE.md. -->
<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { dismiss, type Task, type Dialog } from './chat';

  let { projectId, task, question = $bindable() }: {
    projectId: number; task: Task; question: Dialog;
  } = $props();
  let sending = $state(false);
  let error = $state('');

  async function respond(response: string | string[] | boolean | null) {
    if (sending) return;
    sending = true;
    try {
      const { id: taskId, agent, chats } = task;
      const chat = chats[agent];
      const id = question.id;
      await invoke(agent === 'Pi' ? 'answer' : `${agent.toLowerCase()}_answer`, { projectId, taskId, id, value: response });
      dismiss(chat, id);
    } catch (e) {
      error = String(e);
      sending = false;
    }
  }
</script>

<section class="question" aria-label="{task.agent} question">
  <strong>{question.title}</strong>
  {#if question.message}<p>{question.message}</p>{/if}
  {#if question.method === 'input' || question.method === 'editor'}
    <textarea aria-label="Your answer" rows={question.method === 'input' ? 2 : 6} placeholder={question.placeholder ?? ''} bind:value={question.reply}></textarea>
  {:else if question.method === 'questions'}
    {#each question.fields ?? [] as field, i}
      <fieldset>
        <legend>{field.header} · {field.question}</legend>
        {#each field.options ?? [] as option}
          <button class={{ chosen: question.answers[i] === option.label }} disabled={sending}
            onclick={() => { question.answers[i] = option.label; }}>{option.label} · {option.description}</button>
        {/each}
        {#if !field.options?.length || field.isOther}
          <input type={field.isSecret ? 'password' : 'text'} aria-label={field.header} autocomplete="off" bind:value={question.answers[i]} />
        {/if}
      </fieldset>
    {/each}
  {/if}
  {#if error}<p class="error">{error}</p>{/if}
  <div class="actions">
    {#if question.method === 'approval'}
      <button disabled={sending} onclick={() => respond(false)}>Decline</button>
      <button class="primary" disabled={sending} onclick={() => respond(true)}>Allow once</button>
    {:else if question.method === 'questions'}
      <button class="primary" disabled={sending || question.answers.some(answer => !answer.trim())} onclick={() => respond(question.answers)}>Submit</button>
    {:else if question.method === 'confirm'}
      <button class="primary" disabled={sending} onclick={() => respond(true)}>Yes</button>
      <button disabled={sending} onclick={() => respond(false)}>No</button>
    {:else if question.method === 'select'}
      {#each question.options ?? [] as option}
        <button disabled={sending} onclick={() => respond(option)}>{option}</button>
      {/each}
    {:else}
      <button class="primary" disabled={sending} onclick={() => respond(question.reply)}>Submit</button>
    {/if}
    <button disabled={sending} onclick={() => respond(null)}>Cancel</button>
  </div>
</section>
