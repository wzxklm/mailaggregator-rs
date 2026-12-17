<script lang="ts">
  import Paperclip from '@lucide/svelte/icons/paperclip'
  import X from '@lucide/svelte/icons/x'
  import { onDestroy, onMount, untrack } from 'svelte'
  import { api, type Attachment, type PickedFile } from './api'
  import { app, type ComposeSeed } from './app.svelte'
  import FailureText from './FailureText.svelte'
  import { fileSize } from './format'
  import { currentLocale, failure, t, type Failure } from './locale.svelte'
  import Modal from './Modal.svelte'

  let { seed }: { seed: ComposeSeed } = $props()

  const initial = untrack(() => $state.snapshot(seed))
  let accountId = $state(initial.accountId)
  let to = $state(initial.to)
  let cc = $state(initial.cc)
  let bcc = $state(initial.bcc)
  let subject = $state(initial.subject)
  let text = $state(initial.text)
  let quoted = $state(initial.quote !== null)
  let forwarded: Attachment[] = $state(initial.attachments)
  let files: PickedFile[] = $state([])
  let showCc = $state(initial.cc !== '' || initial.bcc !== '')
  let sending = $state(false)
  let error: Failure | undefined = $state()

  const changed = $derived(
    text !== initial.text ||
      to !== initial.to ||
      cc !== initial.cc ||
      bcc !== initial.bcc ||
      subject !== initial.subject ||
      files.length > 0,
  )

  let recipients: HTMLInputElement
  let body: HTMLTextAreaElement

  onMount(() => (initial.to ? body : recipients).focus())

  onDestroy(() => {
    for (const file of files) void api.dropFile(file.id)
  })

  async function close() {
    if (sending) return
    if (changed && !(await app.ask(t('compose.discard'), t('compose.discard.ok')))) return
    app.dialog = undefined
  }

  async function attach() {
    await app.act(async () => {
      files.push(...(await api.pickFiles()))
    })
  }

  function detach(file: PickedFile) {
    files = files.filter((other) => other.id !== file.id)
    void api.dropFile(file.id)
  }

  async function send(event: Event) {
    event.preventDefault()
    if (sending) return
    if (!subject.trim() && !(await app.ask(t('compose.noSubject'), t('compose.send'), false))) return
    sending = true
    error = undefined
    try {
      const copy = await api.send(
        {
          accountId,
          to,
          cc,
          bcc,
          subject,
          text,
          quote: quoted ? initial.quote : null,
          language: currentLocale(),
          forwarded: forwarded.map((file) => file.id),
        },
        files.map((file) => file.id),
      )
      app.notify(copy === 'saved' ? t('compose.sent') : t('compose.sentNoCopy'))
      app.dialog = undefined
    } catch (reason) {
      error = failure(reason)
    }
    sending = false
  }
</script>

<Modal title={t('compose.title')} wide onclose={close}>
  <form id="compose" class="stack" onsubmit={send}>
    <fieldset class="stack" disabled={sending}>
      {#if app.accounts.length > 1}
        <label class="field">
          <span>{t('compose.from')}</span>
          <select bind:value={accountId} disabled={initial.quote !== null}>
            {#each app.accounts as account (account.id)}
              <option value={account.id}>{account.email}</option>
            {/each}
          </select>
        </label>
      {/if}
      <div class="field">
        <span class="row">
          <label class="grow" for="compose-to">{t('compose.to')}</label>
          {#if !showCc}
            <button type="button" class="link" onclick={() => (showCc = true)}>{t('compose.addCc')}</button>
          {/if}
        </span>
        <input bind:this={recipients} id="compose-to" bind:value={to} placeholder={t('compose.recipients')} autocomplete="off" autocapitalize="off" spellcheck="false" />
      </div>
      {#if showCc}
        <label class="field">
          <span>{t('compose.cc')}</span>
          <input bind:value={cc} autocomplete="off" autocapitalize="off" spellcheck="false" />
        </label>
        <label class="field">
          <span>{t('compose.bcc')}</span>
          <input bind:value={bcc} autocomplete="off" autocapitalize="off" spellcheck="false" />
        </label>
      {/if}
      <label class="field">
        <span>{t('compose.subject')}</span>
        <input bind:value={subject} autocomplete="off" />
      </label>
      <label class="field">
        <span>{t('compose.body')}</span>
        <textarea bind:this={body} rows="11" bind:value={text}></textarea>
      </label>
      {#if initial.quote}
        <label class="check">
          <input type="checkbox" bind:checked={quoted} />
          <span>{t('compose.quote')}</span>
        </label>
      {/if}
      {#if forwarded.length + files.length > 0}
        <ul>
          {#each forwarded as file (file.id)}
            <li>
              <span class="ellipsis">{file.fileName}</span>
              <span class="small muted">{fileSize(file.size)}</span>
              <button type="button" class="icon" aria-label={t('compose.remove', { name: file.fileName })} onclick={() => (forwarded = forwarded.filter((f) => f.id !== file.id))}>
                <X size={14} />
              </button>
            </li>
          {/each}
          {#each files as file (file.id)}
            <li>
              <span class="ellipsis">{file.name}</span>
              <span class="small muted">{fileSize(file.size)}</span>
              <button type="button" class="icon" aria-label={t('compose.remove', { name: file.name })} onclick={() => detach(file)}>
                <X size={14} />
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </fieldset>
    {#if error}<FailureText value={error} />{/if}
  </form>
  {#snippet footer()}
    <button type="button" disabled={sending} onclick={attach}>
      <Paperclip size={16} />{t('compose.attach')}
    </button>
    <span class="grow"></span>
    <button type="submit" form="compose" class="primary" disabled={sending}>
      {sending ? t('compose.sending') : t('compose.send')}
    </button>
  {/snippet}
</Modal>

<style>
  textarea {
    resize: vertical;
  }

  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    padding-left: 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
</style>
